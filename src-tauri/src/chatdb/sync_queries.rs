//! Reads that feed the sync: chat summaries (direct and group) for the
//! directory fingerprint diff, and ROWID-cursored message pages for drain and
//! backfill.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension};

use super::queries::load_participants;
use super::time::{apple_ms_to_unix_ms, SQL_NORMALIZED_DATE, SQL_NORMALIZED_JOIN_DATE};
use super::typedstream::resolve_body;
use super::ChatDbError;

/// `associated_message_type` of a tapback being added (2000s) or removed (3000s).
const REACTION_TYPES: std::ops::Range<i64> = 2000..4000;

const APP_MESSAGE_PREFIX: &str = "com.apple.messages.MSMessageExtensionBalloonPlugin";

/// `chat.style` value marking a group chat in chat.db (45 = one-to-one).
pub(crate) const CHAT_STYLE_GROUP: i64 = 43;

#[derive(Debug, Clone)]
pub struct ChatSummary {
    pub chat_id: i64,
    pub guid: String,
    pub handle: String,
    pub display_name: Option<String>,
    /// Current epoch id; regenerated when the group mutates in place.
    pub group_id: Option<String>,
    /// Parent pointer: equals the predecessor segment's `group_id`.
    pub original_group_id: Option<String>,
    pub participants: Vec<String>,
    pub is_group: bool,
    pub max_row_id: i64,
    pub message_count: i64,
    pub last_message_at_unix_ms: i64,
}

#[derive(Debug, Clone)]
pub struct AttachmentMeta {
    pub mime_type: Option<String>,
    pub uti: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SyncMessage {
    pub row_id: i64,
    pub guid: String,
    pub chat_guid: String,
    pub handle: String,
    pub sender_handle: Option<String>,
    pub is_from_me: bool,
    pub body: Option<String>,
    pub attachments: Vec<AttachmentMeta>,
    pub delivered_at_unix_ms: i64,
    /// A tapback: its text only quotes the message it reacts to.
    pub is_reaction: bool,
}

/// Every chat with at least one message, with the aggregates that make up its
/// directory fingerprint.
pub fn list_chat_summaries(conn: &Connection) -> Result<Vec<ChatSummary>, ChatDbError> {
    let participants = load_participants(conn)?;

    let mut stmt = conn.prepare(&format!(
        "SELECT c.ROWID,
                c.guid,
                c.chat_identifier,
                c.display_name,
                c.style,
                c.group_id,
                c.original_group_id,
                MAX(cmj.message_id),
                COUNT(cmj.message_id),
                MAX({SQL_NORMALIZED_JOIN_DATE})
           FROM chat c
           JOIN chat_message_join cmj ON cmj.chat_id = c.ROWID
          GROUP BY c.ROWID"
    ))?;

    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, i64>(7)?,
                r.get::<_, i64>(8)?,
                r.get::<_, Option<i64>>(9)?.unwrap_or(0),
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;

    Ok(rows
        .into_iter()
        .filter(|(_, guid, handle, ..)| !guid.is_empty() && !handle.is_empty())
        .map(
            |(
                chat_id,
                guid,
                handle,
                display_name,
                style,
                group_id,
                original_group_id,
                max_row_id,
                message_count,
                last_apple_ms,
            )| {
                let members = participants.get(&chat_id).cloned().unwrap_or_default();
                ChatSummary {
                    chat_id,
                    guid,
                    handle,
                    display_name: display_name.filter(|n| !n.trim().is_empty()),
                    group_id,
                    original_group_id,
                    // style is authoritative; the member count catches rows with a null style
                    is_group: style == Some(CHAT_STYLE_GROUP) || members.len() > 1,
                    participants: members,
                    max_row_id,
                    message_count,
                    last_message_at_unix_ms: apple_ms_to_unix_ms(last_apple_ms),
                }
            },
        )
        .collect())
}

#[derive(Debug, Clone, Default)]
pub struct LastMessage {
    pub body: Option<String>,
    pub attachments: Vec<AttachmentMeta>,
}

/// `ROWID`, `text`, `attributedBody`, `cache_has_attachments`.
type PreviewRow = (i64, Option<String>, Option<Vec<u8>>, Option<i64>);

/// Decoded body and attachment metadata of the newest message in a chat, for
/// directory previews (attachment-only messages would otherwise preview blank).
pub fn last_message_preview(conn: &Connection, chat_id: i64) -> Result<LastMessage, ChatDbError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT m.ROWID, m.text, m.attributedBody, m.cache_has_attachments
           FROM chat_message_join cmj
           JOIN message m ON m.ROWID = cmj.message_id
          WHERE cmj.chat_id = ?1
          ORDER BY {SQL_NORMALIZED_JOIN_DATE} DESC
          LIMIT 1"
    ))?;

    let row: Option<PreviewRow> = stmt
        .query_row([chat_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .optional()?;

    let Some((row_id, text, blob, has_attachments)) = row else {
        return Ok(LastMessage::default());
    };

    let attachments = if has_attachments.unwrap_or(0) == 1 {
        load_attachments(conn, &[row_id])?
            .remove(&row_id)
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    Ok(LastMessage {
        body: resolve_body(text, blob.as_deref()),
        attachments,
    })
}

/// The highest message ROWID, for initializing the watermark at pairing time.
pub fn max_message_row_id(conn: &Connection) -> Result<i64, ChatDbError> {
    Ok(
        conn.query_row("SELECT COALESCE(MAX(ROWID), 0) FROM message", [], |r| {
            r.get(0)
        })?,
    )
}

/// New messages across all chats, ROWID-ascending. This is the ongoing drain
/// cursor; the server decides which chats' messages to keep.
pub fn list_messages_after(
    conn: &Connection,
    after_row_id: i64,
    limit: u32,
) -> Result<Vec<SyncMessage>, ChatDbError> {
    query_sync_messages(
        conn,
        "m.ROWID > ?1 ORDER BY m.ROWID ASC LIMIT ?2",
        rusqlite::params![after_row_id, limit],
    )
}

/// One chat's messages after a ROWID, for backfill paging.
pub fn list_chat_messages_after(
    conn: &Connection,
    chat_id: i64,
    after_row_id: i64,
    limit: u32,
) -> Result<Vec<SyncMessage>, ChatDbError> {
    query_sync_messages(
        conn,
        "c.ROWID = ?1 AND m.ROWID > ?2 ORDER BY m.ROWID ASC LIMIT ?3",
        rusqlite::params![chat_id, after_row_id, limit],
    )
}

fn query_sync_messages(
    conn: &Connection,
    clause: &str,
    params: &[&dyn rusqlite::ToSql],
) -> Result<Vec<SyncMessage>, ChatDbError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT m.ROWID,
                m.guid,
                {SQL_NORMALIZED_DATE},
                m.text,
                m.attributedBody,
                m.is_from_me,
                m.balloon_bundle_id,
                m.cache_has_attachments,
                h.id,
                c.guid,
                c.chat_identifier,
                m.associated_message_type
           FROM message m
           JOIN chat_message_join cmj ON cmj.message_id = m.ROWID
           JOIN chat c ON c.ROWID = cmj.chat_id
           LEFT JOIN handle h ON h.ROWID = m.handle_id
          WHERE COALESCE(c.guid, '') <> '' AND COALESCE(c.chat_identifier, '') <> '' AND {clause}"
    ))?;

    let rows = stmt
        .query_map(params, |r| {
            let row_id: i64 = r.get(0)?;
            let guid: Option<String> = r.get(1)?;
            let date_apple_ms: i64 = r.get(2)?;
            let text: Option<String> = r.get(3)?;
            let attributed: Option<Vec<u8>> = r.get(4)?;
            let is_from_me: i64 = r.get(5)?;
            let balloon: Option<String> = r.get(6)?;
            let has_attachments: Option<i64> = r.get(7)?;
            let sender_handle: Option<String> = r.get(8)?;
            let chat_guid: Option<String> = r.get(9)?;
            let chat_identifier: Option<String> = r.get(10)?;
            let associated_type: Option<i64> = r.get(11)?;

            let is_app_message = balloon
                .as_deref()
                .is_some_and(|b| b.starts_with(APP_MESSAGE_PREFIX));

            Ok((
                SyncMessage {
                    row_id,
                    guid: guid.unwrap_or_else(|| row_id.to_string()),
                    chat_guid: chat_guid.unwrap_or_default(),
                    handle: chat_identifier.unwrap_or_default(),
                    sender_handle,
                    is_from_me: is_from_me == 1,
                    body: if is_app_message {
                        None
                    } else {
                        resolve_body(text, attributed.as_deref())
                    },
                    attachments: Vec::new(),
                    delivered_at_unix_ms: apple_ms_to_unix_ms(date_apple_ms),
                    is_reaction: associated_type.is_some_and(|t| REACTION_TYPES.contains(&t)),
                },
                has_attachments.unwrap_or(0) == 1,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let flagged: Vec<i64> = rows
        .iter()
        .filter(|(_, has)| *has)
        .map(|(m, _)| m.row_id)
        .collect();
    let mut attachments = load_attachments(conn, &flagged)?;

    Ok(rows
        .into_iter()
        .map(|(mut message, _)| {
            if let Some(list) = attachments.remove(&message.row_id) {
                message.attachments = list;
            }
            message
        })
        .collect())
}

fn load_attachments(
    conn: &Connection,
    row_ids: &[i64],
) -> Result<HashMap<i64, Vec<AttachmentMeta>>, ChatDbError> {
    let mut map: HashMap<i64, Vec<AttachmentMeta>> = HashMap::new();
    if row_ids.is_empty() {
        return Ok(map);
    }

    let placeholders = vec!["?"; row_ids.len()].join(",");
    let mut stmt = conn.prepare(&format!(
        "SELECT maj.message_id, a.mime_type, a.uti, a.transfer_name
           FROM message_attachment_join maj
           JOIN attachment a ON a.ROWID = maj.attachment_id
          WHERE maj.message_id IN ({placeholders})"
    ))?;

    let rows = stmt.query_map(rusqlite::params_from_iter(row_ids.iter()), |r| {
        Ok((
            r.get::<_, i64>(0)?,
            AttachmentMeta {
                mime_type: r.get(1)?,
                uti: r.get(2)?,
                name: r.get(3)?,
            },
        ))
    })?;

    for row in rows {
        let (message_id, meta) = row?;
        map.entry(message_id).or_default().push(meta);
    }
    Ok(map)
}
