//! Apple's Messages database as source records.

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{SenderType, SourceConversationRecord, SourceMessageRecord, SourceParticipant};
use crate::addressbook::Names;
use crate::chatdb::sync_queries::{
    list_chat_summaries, list_messages_after, AttachmentMeta, ChatSummary, SyncMessage,
};
use crate::chatdb::time::iso_from_unix_ms;
use crate::chatdb::{handle, ChatDbError};

pub const PROVIDER: &str = "imessage";
pub const CHANNEL: &str = "imessage";
pub const STREAM: &str = "chat";

pub const CHAT_IDENTIFIER: &str = "chatIdentifier";
pub const GROUP_ID: &str = "groupId";
pub const ORIGINAL_GROUP_ID: &str = "originalGroupId";
pub const ATTACHMENTS: &str = "attachments";

/// How far Messages has been read: a row number there, which means nothing for another database.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Cursor {
    pub message_row_id: i64,
}

pub struct MessagePage {
    pub messages: Vec<SourceMessageRecord>,
    pub cursor: Cursor,
}

/// Every chat with a message in it, oldest chat first.
pub fn conversations(
    chat_db: &Connection,
    names: &Names,
) -> Result<Vec<SourceConversationRecord>, ChatDbError> {
    let mut summaries = list_chat_summaries(chat_db)?;
    summaries.sort_unstable_by_key(|summary| summary.chat_id);
    Ok(summaries
        .into_iter()
        .map(|summary| conversation(summary, names))
        .collect())
}

fn conversation(summary: ChatSummary, names: &Names) -> SourceConversationRecord {
    let person = |value: &String| {
        SourceParticipant::from_handle(value, names.get(&handle::normalize(value)).cloned())
    };
    let participants = if summary.is_group {
        summary.participants.iter().map(person).collect()
    } else {
        vec![person(&summary.handle)]
    };

    let mut metadata = Map::new();
    metadata.insert(CHAT_IDENTIFIER.into(), summary.handle.into());
    for (key, id) in [
        (GROUP_ID, summary.group_id),
        (ORIGINAL_GROUP_ID, summary.original_group_id),
    ] {
        if let Some(id) = id.filter(|id| summary.is_group && !id.trim().is_empty()) {
            metadata.insert(key.into(), id.into());
        }
    }
    SourceConversationRecord {
        external_id: summary.guid,
        channel: CHANNEL.into(),
        title: summary.display_name,
        is_group: summary.is_group,
        participants,
        message_count: summary.message_count,
        last_activity_at: summary.last_message_at_unix_ms,
        metadata,
    }
}

/// `None` when nothing is newer than `after`.
pub fn messages_after(
    chat_db: &Connection,
    after: Cursor,
    limit: u32,
) -> Result<Option<MessagePage>, ChatDbError> {
    let mut page = list_messages_after(chat_db, after.message_row_id, limit)?;
    let Some(last) = page.last() else {
        return Ok(None);
    };
    let cursor = Cursor {
        message_row_id: last.row_id,
    };
    // A message in two chats comes once for each; it belongs to the first.
    page.dedup_by_key(|message| message.row_id);
    Ok(Some(MessagePage {
        messages: page.into_iter().filter(is_storable).map(message).collect(),
        cursor,
    }))
}

/// Whether [`messages_after`] would find any of these messages in some chat.
pub fn has_any(chat_db: &Connection, external_ids: &[String]) -> Result<bool, ChatDbError> {
    let mut lookup = chat_db.prepare(
        "SELECT 1 FROM message
           JOIN chat_message_join ON message_id = message.ROWID
           JOIN chat ON chat.ROWID = chat_id
          WHERE message.guid = ?1
            AND COALESCE(chat.guid, '') <> '' AND COALESCE(chat_identifier, '') <> ''",
    )?;
    for id in external_ids {
        if lookup.exists([id])? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn is_storable(message: &SyncMessage) -> bool {
    (message.body.is_some() || !message.attachments.is_empty())
        && iso_from_unix_ms(message.delivered_at_unix_ms).is_some()
}

fn message(message: SyncMessage) -> SourceMessageRecord {
    let mut metadata = Map::new();
    if !message.attachments.is_empty() {
        metadata.insert(
            ATTACHMENTS.into(),
            message.attachments.into_iter().map(attachment).collect(),
        );
    }
    SourceMessageRecord {
        conversation_external_id: message.chat_guid,
        external_id: message.guid,
        sender_type: if message.is_from_me {
            SenderType::Me
        } else {
            SenderType::Contact
        },
        // Looked up when read, so a contact renamed later shows its new name.
        sender_name: None,
        sender_external_id: message.sender_handle,
        body: message.body,
        delivered_at: message.delivered_at_unix_ms,
        is_reaction: message.is_reaction,
        metadata,
    }
}

fn attachment(meta: AttachmentMeta) -> Value {
    [
        ("mimeType", meta.mime_type),
        ("uti", meta.uti),
        ("name", meta.name),
    ]
    .into_iter()
    .filter_map(|(key, value)| Some((key.to_owned(), Value::from(value?))))
    .collect::<Map<_, _>>()
    .into()
}
