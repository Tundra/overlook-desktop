//! chat.db -> store. Messages drain by ROWID from the store's own watermark;
//! contact names and the chat directory are diffed against what is stored, so
//! an idle pass writes nothing.
//!
//! Edits, unsends and single-message deletions of already-ingested messages
//! are not picked up.

use std::collections::{HashMap, HashSet};

use rusqlite::{params, Connection, OptionalExtension};

use super::chunk;
use super::query::{Attachment, Participant};
use super::schema::META_WATERMARK;
use super::StoreError;
use crate::addressbook::Names;
use crate::chatdb::handle;
use crate::chatdb::sync_queries::{
    list_chat_summaries, list_messages_after, ChatSummary, SyncMessage,
};
use crate::chatdb::time::iso_from_unix_ms;

const MESSAGE_BATCH: u32 = 2000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IngestOutcome {
    pub messages_added: usize,
    /// Chats inserted, updated or removed.
    pub chats_changed: usize,
    /// chat.db was replaced by an older one, so the stored messages were dropped.
    pub rebuilt: bool,
}

impl IngestOutcome {
    pub fn changed(&self) -> bool {
        self.messages_added > 0 || self.chats_changed > 0 || self.rebuilt
    }
}

pub fn run(
    store: &mut Connection,
    chat_db: &Connection,
    names: &Names,
) -> Result<IngestOutcome, StoreError> {
    let stored_up_to = watermark(store)?;
    let rebuilt = message_sequence(chat_db).is_some_and(|sequence| sequence < stored_up_to);
    if rebuilt {
        let tx = store.transaction()?;
        tx.execute("DELETE FROM message", [])?;
        chunk::forget_all(&tx)?;
        set_watermark(&tx, 0)?;
        tx.commit()?;
    }

    // Messages before chats: every stored message then has its chat in the later summary read.
    let messages_added = drain_messages(store, chat_db)?;
    refresh_contact_names(store, names)?;
    let chats_changed = refresh_chats(store, chat_db, names)?;
    // After names and chats, so windows carry sender names and group titles.
    chunk::rebuild_dirty(store)?;

    Ok(IngestOutcome {
        messages_added,
        chats_changed,
        rebuilt,
    })
}

/// The ROWID high-water mark. Unlike `MAX(ROWID)` it never drops when the newest message is deleted.
pub(super) fn message_sequence(chat_db: &Connection) -> Option<i64> {
    chat_db
        .query_row(
            "SELECT seq FROM sqlite_sequence WHERE name = 'message'",
            [],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten()
}

fn watermark(store: &Connection) -> Result<i64, StoreError> {
    Ok(store.query_row(
        "SELECT value FROM meta WHERE key = ?1",
        [META_WATERMARK],
        |r| r.get(0),
    )?)
}

fn set_watermark(store: &Connection, row_id: i64) -> Result<(), StoreError> {
    store.execute(
        "UPDATE meta SET value = ?2 WHERE key = ?1",
        params![META_WATERMARK, row_id],
    )?;
    Ok(())
}

fn drain_messages(store: &mut Connection, chat_db: &Connection) -> Result<usize, StoreError> {
    let mut added = 0;
    let mut after = watermark(store)?;
    loop {
        let page = list_messages_after(chat_db, after, MESSAGE_BATCH)?;
        let Some(last) = page.last() else {
            return Ok(added);
        };
        after = last.row_id;

        let tx = store.transaction()?;
        {
            let mut insert = tx.prepare_cached(
                "INSERT OR IGNORE INTO message
                    (id, guid, chat_guid, sender_handle, is_from_me, body, attachments,
                     delivered_at, is_reaction)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )?;
            for message in page.iter().filter(|m| is_storable(m)) {
                let inserted = insert.execute(params![
                    message.row_id,
                    message.guid,
                    message.chat_guid,
                    message.sender_handle,
                    message.is_from_me,
                    message.body,
                    attachments_json(message)?,
                    message.delivered_at_unix_ms,
                    message.is_reaction,
                ])?;
                if inserted > 0 && message.body.is_some() && !message.is_reaction {
                    chunk::mark_dirty(&tx, &message.chat_guid, message.delivered_at_unix_ms)?;
                }
                added += inserted;
            }
        }
        set_watermark(&tx, after)?;
        tx.commit()?;
    }
}

fn is_storable(message: &SyncMessage) -> bool {
    (message.body.is_some() || !message.attachments.is_empty())
        && iso_from_unix_ms(message.delivered_at_unix_ms).is_some()
}

fn attachments_json(message: &SyncMessage) -> Result<Option<String>, StoreError> {
    if message.attachments.is_empty() {
        return Ok(None);
    }
    let attachments: Vec<Attachment> = message
        .attachments
        .iter()
        .map(|a| Attachment {
            mime_type: a.mime_type.clone(),
            uti: a.uti.clone(),
            name: a.name.clone(),
        })
        .collect();
    Ok(Some(serde_json::to_string(&attachments)?))
}

fn refresh_contact_names(store: &mut Connection, names: &Names) -> Result<(), StoreError> {
    let stored: Names = {
        let mut stmt = store.prepare("SELECT handle_norm, name FROM contact_name")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    if stored == *names {
        return Ok(());
    }

    let tx = store.transaction()?;
    {
        let mut upsert = tx.prepare(
            "INSERT INTO contact_name (handle_norm, name) VALUES (?1, ?2)
             ON CONFLICT (handle_norm) DO UPDATE SET name = excluded.name",
        )?;
        for (handle_norm, name) in names {
            if stored.get(handle_norm) != Some(name) {
                upsert.execute(params![handle_norm, name])?;
            }
        }
        let mut delete = tx.prepare("DELETE FROM contact_name WHERE handle_norm = ?1")?;
        for handle_norm in stored.keys().filter(|h| !names.contains_key(*h)) {
            delete.execute([handle_norm])?;
        }
    }
    tx.commit()?;
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
struct ChatRow {
    id: i64,
    guid: String,
    handle: String,
    handle_norm: Option<String>,
    is_group: bool,
    display_name: Option<String>,
    group_id: Option<String>,
    original_group_id: Option<String>,
    contact_name: Option<String>,
    participants: String,
    search_text: String,
    message_count: i64,
    last_message_at: i64,
}

const CHAT_ROW_COLUMNS: &str = "id, guid, handle, handle_norm, is_group, display_name, group_id, \
     original_group_id, contact_name, participants, search_text, message_count, last_message_at";

fn refresh_chats(
    store: &mut Connection,
    chat_db: &Connection,
    names: &Names,
) -> Result<usize, StoreError> {
    let wanted = list_chat_summaries(chat_db)?
        .iter()
        .map(|summary| chat_row(summary, names))
        .collect::<Result<Vec<_>, _>>()?;
    let stored = stored_chats(store)?;

    let wanted_ids: HashSet<i64> = wanted.iter().map(|row| row.id).collect();
    let wanted_guids: HashSet<&str> = wanted.iter().map(|row| row.guid.as_str()).collect();
    let removed: Vec<&ChatRow> = stored
        .values()
        .filter(|row| !wanted_ids.contains(&row.id))
        .collect();
    let upserts: Vec<&ChatRow> = wanted
        .iter()
        .filter(|row| stored.get(&row.id) != Some(*row))
        .collect();
    if removed.is_empty() && upserts.is_empty() {
        return Ok(0);
    }

    let tx = store.transaction()?;
    {
        // All deletes before any insert, so a guid can move to another ROWID.
        let mut delete = tx.prepare("DELETE FROM chat WHERE id = ?1")?;
        for row in removed.iter().chain(&upserts) {
            delete.execute([row.id])?;
        }
        let mut insert = tx.prepare(&format!(
            "INSERT INTO chat ({CHAT_ROW_COLUMNS})
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)"
        ))?;
        for row in &upserts {
            insert.execute(params![
                row.id,
                row.guid,
                row.handle,
                row.handle_norm,
                row.is_group,
                row.display_name,
                row.group_id,
                row.original_group_id,
                row.contact_name,
                row.participants,
                row.search_text,
                row.message_count,
                row.last_message_at,
            ])?;
        }
        let mut forget = tx.prepare("DELETE FROM message WHERE chat_guid = ?1")?;
        for row in &removed {
            if !wanted_guids.contains(row.guid.as_str()) {
                forget.execute([&row.guid])?;
                chunk::forget_chat(&tx, &row.guid)?;
            }
        }
    }
    tx.commit()?;
    Ok(removed.len() + upserts.len())
}

fn stored_chats(store: &Connection) -> Result<HashMap<i64, ChatRow>, StoreError> {
    let mut stmt = store.prepare(&format!("SELECT {CHAT_ROW_COLUMNS} FROM chat"))?;
    let rows = stmt.query_map([], |r| {
        Ok(ChatRow {
            id: r.get(0)?,
            guid: r.get(1)?,
            handle: r.get(2)?,
            handle_norm: r.get(3)?,
            is_group: r.get(4)?,
            display_name: r.get(5)?,
            group_id: r.get(6)?,
            original_group_id: r.get(7)?,
            contact_name: r.get(8)?,
            participants: r.get(9)?,
            search_text: r.get(10)?,
            message_count: r.get(11)?,
            last_message_at: r.get(12)?,
        })
    })?;
    let mut chats = HashMap::new();
    for row in rows {
        let row = row?;
        chats.insert(row.id, row);
    }
    Ok(chats)
}

fn chat_row(summary: &ChatSummary, names: &Names) -> Result<ChatRow, StoreError> {
    let name_of = |value: &str| names.get(&handle::normalize(value)).cloned();
    let group_key = |id: &Option<String>| {
        id.clone()
            .filter(|id| summary.is_group && !id.trim().is_empty())
    };

    let (handle_norm, contact_name, participants) = if summary.is_group {
        let participants = summary
            .participants
            .iter()
            .map(|participant| Participant {
                handle: participant.clone(),
                contact_name: name_of(participant),
            })
            .collect();
        (None, None, participants)
    } else {
        (
            Some(handle::normalize(&summary.handle)),
            name_of(&summary.handle),
            Vec::new(),
        )
    };

    let mut searchable: Vec<&str> = Vec::new();
    searchable.extend(summary.display_name.as_deref());
    searchable.extend(contact_name.as_deref());
    if !summary.is_group {
        searchable.push(&summary.handle);
    }
    for participant in &participants {
        searchable.push(&participant.handle);
        searchable.extend(participant.contact_name.as_deref());
    }

    Ok(ChatRow {
        id: summary.chat_id,
        guid: summary.guid.clone(),
        handle: summary.handle.clone(),
        handle_norm,
        is_group: summary.is_group,
        display_name: summary.display_name.clone(),
        group_id: group_key(&summary.group_id),
        original_group_id: group_key(&summary.original_group_id),
        search_text: searchable.join("\n").to_lowercase(),
        participants: serde_json::to_string(&participants)?,
        contact_name,
        message_count: summary.message_count,
        last_message_at: summary.last_message_at_unix_ms,
    })
}
