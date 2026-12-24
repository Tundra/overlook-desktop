//! The actual reads.
//!
//! Schema notes (see `submodules/mac_messages_mcp/mac_messages_mcp/messages.py`):
//!   `message`            — one row per message; `handle_id` -> `handle.ROWID`
//!   `handle`             — `id` is the phone number / email string
//!   `chat`               — conversations; `display_name` set for named groups
//!   `chat_message_join`  — chat <-> message
//!   `chat_handle_join`   — chat <-> participants

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension};

use crate::addressbook::Names;

use super::models::{Conversation, DbStatus, Message};
use super::time::{apple_ms_to_unix_ms, SQL_NORMALIZED_JOIN_DATE};
use super::typedstream::resolve_body;
use super::{handle, ChatDbError};

const APP_MESSAGE_PREFIX: &str = "com.apple.messages.MSMessageExtensionBalloonPlugin";

/// Cheap health check. Never fails hard — the UI renders the error.
pub fn status(path: &std::path::Path) -> DbStatus {
    let path_str = path.display().to_string();

    match super::open(path) {
        Err(err) => DbStatus {
            path: path_str,
            accessible: false,
            message_count: 0,
            chat_count: 0,
            error: Some(err.to_string()),
        },
        Ok(conn) => {
            let counts = (|| -> Result<(i64, i64), rusqlite::Error> {
                let messages = conn.query_row("SELECT COUNT(*) FROM message", [], |r| r.get(0))?;
                let chats = conn.query_row("SELECT COUNT(*) FROM chat", [], |r| r.get(0))?;
                Ok((messages, chats))
            })();

            match counts {
                Ok((message_count, chat_count)) => DbStatus {
                    path: path_str,
                    accessible: true,
                    message_count,
                    chat_count,
                    error: None,
                },
                Err(err) => DbStatus {
                    path: path_str,
                    accessible: false,
                    message_count: 0,
                    chat_count: 0,
                    error: Some(err.to_string()),
                },
            }
        }
    }
}

struct ConversationRow {
    chat_id: i64,
    guid: String,
    chat_identifier: String,
    display_name: Option<String>,
    style: Option<i64>,
    message_count: i64,
    /// Already normalized to Apple milliseconds by the query.
    last_date_apple_ms: i64,
}

/// Conversations ordered by most recent activity.
pub fn list_conversations(
    conn: &Connection,
    limit: u32,
    names: &Names,
) -> Result<Vec<Conversation>, ChatDbError> {
    let participants = load_participants(conn)?;

    // Aggregate per chat. Chats with no messages are excluded by the join.
    //
    // Order by the *normalized* date: raw dates mix second- and
    // nanosecond-encoded values, so ordering on them puts every nanosecond row
    // first. Since this ordering feeds LIMIT, getting it wrong would return the
    // wrong conversations, not merely the wrong order.
    let mut stmt = conn.prepare(&format!(
        "SELECT c.ROWID,
                c.guid,
                c.chat_identifier,
                c.display_name,
                c.style,
                COUNT(cmj.message_id),
                MAX({SQL_NORMALIZED_JOIN_DATE})
           FROM chat c
           JOIN chat_message_join cmj ON cmj.chat_id = c.ROWID
          GROUP BY c.ROWID
          ORDER BY MAX({SQL_NORMALIZED_JOIN_DATE}) DESC
          LIMIT ?1"
    ))?;

    let rows = stmt
        .query_map([limit], |r| {
            Ok(ConversationRow {
                chat_id: r.get(0)?,
                guid: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                chat_identifier: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                display_name: r.get(3)?,
                style: r.get(4)?,
                message_count: r.get(5)?,
                last_date_apple_ms: r.get::<_, Option<i64>>(6)?.unwrap_or(0),
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;

    // One indexed seek per conversation for the preview. Simpler than a window
    // function over the whole message table and, for a bounded list, faster.
    let mut preview_stmt = conn.prepare(&format!(
        "SELECT m.text, m.attributedBody, m.is_from_me
           FROM chat_message_join cmj
           JOIN message m ON m.ROWID = cmj.message_id
          WHERE cmj.chat_id = ?1
          ORDER BY {SQL_NORMALIZED_JOIN_DATE} DESC
          LIMIT 1"
    ))?;

    let mut conversations = Vec::with_capacity(rows.len());
    for row in rows {
        let preview: Option<(Option<String>, Option<Vec<u8>>, i64)> = preview_stmt
            .query_row([row.chat_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;

        let (last_message_preview, last_message_from_me) = match preview {
            Some((text, blob, from_me)) => (resolve_body(text, blob.as_deref()), from_me == 1),
            None => (None, false),
        };

        let members = participants.get(&row.chat_id).cloned().unwrap_or_default();
        let is_group =
            row.style == Some(super::sync_queries::CHAT_STYLE_GROUP) || members.len() > 1;

        conversations.push(Conversation {
            display_name: conversation_label(
                row.display_name.as_deref(),
                &members,
                &row.chat_identifier,
                names,
            ),
            handle_label: handle_label(&members, &row.chat_identifier),
            chat_id: row.chat_id,
            guid: row.guid,
            chat_identifier: row.chat_identifier,
            is_group,
            participants: members,
            message_count: row.message_count,
            last_message_at: apple_ms_to_unix_ms(row.last_date_apple_ms),
            last_message_preview,
            last_message_from_me,
        });
    }

    Ok(conversations)
}

/// Messages for one conversation, oldest-first.
///
/// Paging walks *backwards* from the newest message (`offset` pages further
/// into history), which is how the thread view loads earlier messages.
pub fn list_messages(
    conn: &Connection,
    chat_id: i64,
    limit: u32,
    offset: u32,
    names: &Names,
) -> Result<Vec<Message>, ChatDbError> {
    // Ordered by normalized date for the same reason as `list_conversations`.
    let mut stmt = conn.prepare(&format!(
        "SELECT m.ROWID,
                m.guid,
                {SQL_NORMALIZED_JOIN_DATE},
                m.text,
                m.attributedBody,
                m.is_from_me,
                m.service,
                m.cache_has_attachments,
                m.balloon_bundle_id,
                h.id
           FROM chat_message_join cmj
           JOIN message m ON m.ROWID = cmj.message_id
           LEFT JOIN handle h ON h.ROWID = m.handle_id
          WHERE cmj.chat_id = ?1
          ORDER BY {SQL_NORMALIZED_JOIN_DATE} DESC
          LIMIT ?2 OFFSET ?3"
    ))?;

    let mut messages = stmt
        .query_map(rusqlite::params![chat_id, limit, offset], |r| {
            let row_id: i64 = r.get(0)?;
            let guid: Option<String> = r.get(1)?;
            let date_apple_ms: i64 = r.get(2)?;
            let text: Option<String> = r.get(3)?;
            let attributed: Option<Vec<u8>> = r.get(4)?;
            let is_from_me: i64 = r.get(5)?;
            let service: Option<String> = r.get(6)?;
            let has_attachments: Option<i64> = r.get(7)?;
            let balloon: Option<String> = r.get(8)?;
            let sender_handle: Option<String> = r.get(9)?;

            let is_from_me = is_from_me == 1;
            let sender = if is_from_me {
                "You".to_string()
            } else {
                sender_handle
                    .as_deref()
                    .map_or_else(|| "Unknown".to_string(), |h| contact_label(h, names))
            };

            Ok(Message {
                row_id,
                guid: guid.unwrap_or_else(|| row_id.to_string()),
                text: resolve_body(text, attributed.as_deref()),
                is_from_me,
                sender,
                sender_handle,
                delivered_at: apple_ms_to_unix_ms(date_apple_ms),
                service,
                has_attachments: has_attachments.unwrap_or(0) == 1,
                is_app_message: balloon
                    .as_deref()
                    .is_some_and(|b| b.starts_with(APP_MESSAGE_PREFIX)),
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;

    // Query was newest-first for the LIMIT; the thread renders oldest-first.
    messages.reverse();
    Ok(messages)
}

/// chat_id -> participant handles.
pub(crate) fn load_participants(
    conn: &Connection,
) -> Result<HashMap<i64, Vec<String>>, ChatDbError> {
    let mut stmt = conn.prepare(
        "SELECT chj.chat_id, h.id
           FROM chat_handle_join chj
           JOIN handle h ON h.ROWID = chj.handle_id",
    )?;

    let mut map: HashMap<i64, Vec<String>> = HashMap::new();
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;

    for row in rows {
        let (chat_id, handle_id) = row?;
        let entry = map.entry(chat_id).or_default();
        if !entry.contains(&handle_id) {
            entry.push(handle_id);
        }
    }
    Ok(map)
}

/// AddressBook name for a handle, falling back to its formatted form.
fn contact_label(handle_value: &str, names: &Names) -> String {
    names
        .get(&handle::normalize(handle_value))
        .cloned()
        .unwrap_or_else(|| handle::display(handle_value))
}

/// Group name if set, else the participants' contact names, else the raw
/// identifier.
fn conversation_label(
    display_name: Option<&str>,
    participants: &[String],
    chat_identifier: &str,
    names: &Names,
) -> String {
    if let Some(name) = display_name {
        if !name.trim().is_empty() {
            return name.trim().to_string();
        }
    }

    if participants.is_empty() {
        return contact_label(chat_identifier, names);
    }

    participants
        .iter()
        .map(|p| contact_label(p, names))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The handles themselves, so the UI can show which numbers/emails a named
/// conversation actually covers.
fn handle_label(participants: &[String], chat_identifier: &str) -> String {
    if participants.is_empty() {
        return handle::display(chat_identifier);
    }

    participants
        .iter()
        .map(|p| handle::display(p))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_names() -> Names {
        Names::new()
    }

    fn ada() -> Names {
        Names::from([("+15551234567".to_string(), "Ada Lovelace".to_string())])
    }

    #[test]
    fn prefers_group_display_name() {
        let members = vec!["+15551234567".into(), "+15559876543".into()];
        assert_eq!(
            conversation_label(Some("Weekend Plans"), &members, "chat123", &ada()),
            "Weekend Plans"
        );
    }

    #[test]
    fn falls_back_to_participants_when_unnamed() {
        let members = vec!["+15551234567".into(), "+15559876543".into()];
        assert_eq!(
            conversation_label(None, &members, "chat123", &no_names()),
            "(555) 123-4567, (555) 987-6543"
        );
        // Blank names are as good as absent.
        assert_eq!(
            conversation_label(Some("   "), &members, "chat123", &no_names()),
            "(555) 123-4567, (555) 987-6543"
        );
    }

    #[test]
    fn falls_back_to_chat_identifier_without_participants() {
        assert_eq!(
            conversation_label(None, &[], "+15551234567", &no_names()),
            "(555) 123-4567"
        );
    }

    #[test]
    fn prefers_addressbook_names_over_handles() {
        let members = vec!["+15551234567".into(), "+15559876543".into()];
        assert_eq!(
            conversation_label(None, &members, "chat123", &ada()),
            "Ada Lovelace, (555) 987-6543"
        );
        assert_eq!(
            conversation_label(None, &[], "+1 (555) 123-4567", &ada()),
            "Ada Lovelace"
        );
    }

    #[test]
    fn handle_label_ignores_names() {
        let members = vec!["+15551234567".into()];
        assert_eq!(handle_label(&members, "chat123"), "(555) 123-4567");
        assert_eq!(handle_label(&[], "+15559876543"), "(555) 987-6543");
    }
}
