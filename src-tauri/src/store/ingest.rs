//! Messages -> store. Edits, unsends and single deletions of stored messages are not picked up.

use std::collections::HashMap;

use diesel::prelude::*;
use diesel::sqlite::SqliteConnection;
use diesel::upsert::excluded;
use rusqlite::OptionalExtension as _;
use serde_json::{Map, Value};

use super::chunk;
use super::schema::{
    contact_name, conversation, conversation_message, conversation_participant, source_account,
    source_stream,
};
use super::StoreError;
use crate::addressbook::Names;
use crate::sources::imessage::{self, Cursor};
use crate::sources::{SourceConversationRecord, SourceMessageRecord};

const MESSAGE_BATCH: u32 = 2000;

/// Where a conversation's title is in its `metadata`.
pub(super) const NAME: &str = "name";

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
    store: &mut SqliteConnection,
    chat_db: &rusqlite::Connection,
    names: &Names,
) -> Result<IngestOutcome, StoreError> {
    let stream = imessage_stream(store)?;
    let rebuilt =
        message_sequence(chat_db).is_some_and(|sequence| sequence < stream.cursor.message_row_id);
    if rebuilt {
        store.immediate_transaction(|tx| {
            forget_messages(tx, stream.account_id)?;
            save_cursor(tx, stream.id, Cursor::default())
        })?;
    }

    let (mut messages_added, mut chats_changed) = drain_messages(store, chat_db, names)?;
    refresh_contact_names(store, names)?;
    let applied = sync_conversations(store, &stream, chat_db, names)?;
    chats_changed += applied.changed;
    if applied.rewound {
        let (messages, chats) = drain_messages(store, chat_db, names)?;
        messages_added += messages;
        chats_changed += chats;
    }
    // After names and conversations, so windows carry sender names and group titles.
    chunk::rebuild_dirty(store)?;

    Ok(IngestOutcome {
        messages_added,
        chats_changed,
        rebuilt,
    })
}

/// The ROWID high-water mark. Unlike `MAX(ROWID)` it never drops when the newest message is deleted.
fn message_sequence(chat_db: &rusqlite::Connection) -> Option<i64> {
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

pub(super) struct Stream {
    pub id: i64,
    pub account_id: i64,
    pub cursor: Cursor,
}

pub(super) fn imessage_stream(store: &mut SqliteConnection) -> Result<Stream, StoreError> {
    let (id, account_id, cursor): (i64, i64, String) = source_stream::table
        .inner_join(source_account::table)
        .filter(source_account::provider.eq(imessage::PROVIDER))
        .filter(source_stream::kind.eq(imessage::STREAM))
        .select((
            source_stream::id,
            source_stream::source_account_id,
            source_stream::cursor,
        ))
        .first(store)?;
    Ok(Stream {
        id,
        account_id,
        cursor: serde_json::from_str(&cursor)?,
    })
}

pub(super) fn save_cursor(
    store: &mut SqliteConnection,
    stream_id: i64,
    cursor: Cursor,
) -> Result<(), StoreError> {
    diesel::update(source_stream::table.find(stream_id))
        .set(source_stream::cursor.eq(serde_json::to_string(&cursor)?))
        .execute(store)?;
    Ok(())
}

fn forget_messages(tx: &mut SqliteConnection, account_id: i64) -> Result<(), StoreError> {
    let conversations = conversation::table
        .filter(conversation::external_account_id.eq(account_id))
        .select(conversation::id);
    chunk::forget(tx, account_id)?;
    diesel::delete(
        conversation_message::table
            .filter(conversation_message::conversation_id.eq_any(conversations)),
    )
    .execute(tx)?;
    Ok(())
}

/// Returns how many messages were added, and how many conversations changed to hold them.
fn drain_messages(
    store: &mut SqliteConnection,
    chat_db: &rusqlite::Connection,
    names: &Names,
) -> Result<(usize, usize), StoreError> {
    let stream = imessage_stream(store)?;
    let mut cursor = stream.cursor;
    let mut ids = conversation_ids(store, stream.account_id)?;
    let (mut added, mut chats_changed) = (0, 0);
    while let Some(page) = imessage::messages_after(chat_db, cursor, MESSAGE_BATCH)? {
        cursor = page.cursor;
        let is_new =
            |message: &SourceMessageRecord| !ids.contains_key(&message.conversation_external_id);
        // Read after the messages, so it has every conversation they are in.
        let conversations = page
            .messages
            .iter()
            .any(is_new)
            .then(|| imessage::conversations(chat_db, names))
            .transpose()?;

        store.immediate_transaction(|tx| {
            if let Some(conversations) = conversations {
                let applied = apply_conversations(tx, &stream, chat_db, &conversations)?;
                chats_changed += applied.changed;
                if applied.rewound {
                    cursor = Cursor::default();
                }
                ids = conversation_ids(tx, stream.account_id)?;
            }
            added += insert_messages(tx, &ids, &page.messages)?;
            save_cursor(tx, stream.id, cursor)
        })?;
    }
    Ok((added, chats_changed))
}

fn conversation_ids(
    store: &mut SqliteConnection,
    account_id: i64,
) -> Result<HashMap<String, i64>, StoreError> {
    Ok(conversation::table
        .filter(conversation::external_account_id.eq(account_id))
        .select((conversation::external_conversation_id, conversation::id))
        .load(store)?
        .into_iter()
        .collect())
}

#[derive(Insertable)]
#[diesel(table_name = conversation_message)]
struct NewMessage<'a> {
    conversation_id: i64,
    external_message_id: &'a str,
    sender_type: &'a str,
    sender_external_id: Option<&'a str>,
    sender_name: Option<&'a str>,
    body: Option<&'a str>,
    delivered_at: i64,
    is_reaction: bool,
    metadata: Option<String>,
}

/// Skips a message that is stored, or whose conversation is gone from the source.
fn insert_messages(
    tx: &mut SqliteConnection,
    ids: &HashMap<String, i64>,
    messages: &[SourceMessageRecord],
) -> Result<usize, StoreError> {
    let mut added = 0;
    let mut dirty: HashMap<i64, i64> = HashMap::new();
    for message in messages {
        let Some(&conversation_id) = ids.get(&message.conversation_external_id) else {
            continue;
        };
        let inserted = diesel::insert_into(conversation_message::table)
            .values(NewMessage {
                conversation_id,
                external_message_id: &message.external_id,
                sender_type: message.sender_type.as_str(),
                sender_external_id: message.sender_external_id.as_deref(),
                sender_name: message.sender_name.as_deref(),
                body: message.body.as_deref(),
                delivered_at: message.delivered_at,
                is_reaction: message.is_reaction,
                metadata: (!message.metadata.is_empty())
                    .then(|| serde_json::to_string(&message.metadata))
                    .transpose()?,
            })
            .on_conflict_do_nothing()
            .execute(tx)?;
        if inserted > 0 && message.body.is_some() && !message.is_reaction {
            dirty
                .entry(conversation_id)
                .and_modify(|since| *since = message.delivered_at.min(*since))
                .or_insert(message.delivered_at);
        }
        added += inserted;
    }
    for (conversation_id, since) in dirty {
        chunk::mark_dirty(tx, conversation_id, since)?;
    }
    Ok(added)
}

fn refresh_contact_names(store: &mut SqliteConnection, names: &Names) -> Result<(), StoreError> {
    let stored = contact_names(store)?;
    if stored == *names {
        return Ok(());
    }
    store.immediate_transaction(|tx| {
        for (value_norm, name) in names {
            if stored.get(value_norm) != Some(name) {
                diesel::insert_into(contact_name::table)
                    .values((
                        contact_name::value_norm.eq(value_norm),
                        contact_name::name.eq(name),
                    ))
                    .on_conflict(contact_name::value_norm)
                    .do_update()
                    .set(contact_name::name.eq(excluded(contact_name::name)))
                    .execute(tx)?;
            }
        }
        for value_norm in stored.keys().filter(|value| !names.contains_key(*value)) {
            diesel::delete(contact_name::table.find(value_norm)).execute(tx)?;
        }
        Ok(())
    })
}

pub(super) fn contact_names(store: &mut SqliteConnection) -> Result<Names, StoreError> {
    Ok(contact_name::table
        .select((contact_name::value_norm, contact_name::name))
        .load(store)?
        .into_iter()
        .collect())
}

#[derive(Debug, PartialEq, Queryable, Selectable, Insertable, AsChangeset)]
#[diesel(table_name = conversation)]
struct ConversationRow {
    channel: String,
    external_conversation_id: String,
    is_group: bool,
    message_count: i64,
    participant_count: i64,
    last_activity_at: i64,
    search_text: String,
}

#[derive(Debug, PartialEq, Queryable, Selectable, Insertable)]
#[diesel(table_name = conversation_participant)]
struct ParticipantRow {
    position: i32,
    kind: String,
    value: String,
    value_norm: String,
    name: Option<String>,
}

#[derive(Debug, PartialEq)]
struct StoredConversation {
    row: ConversationRow,
    metadata: Map<String, Value>,
    participants: Vec<ParticipantRow>,
}

#[derive(Default)]
struct Applied {
    changed: usize,
    /// The stream starts over, because messages of a removed conversation are now in another one.
    rewound: bool,
}

/// Makes the stored conversations the ones in Messages.
fn sync_conversations(
    store: &mut SqliteConnection,
    stream: &Stream,
    chat_db: &rusqlite::Connection,
    names: &Names,
) -> Result<Applied, StoreError> {
    let records = imessage::conversations(chat_db, names)?;
    // Compared before taking the write lock, which the indexer may hold.
    let stored = stored_conversations(store, stream.account_id)?;
    let is_stored = |record: &SourceConversationRecord| {
        stored.get(&record.external_id).map(|(_, stored)| stored)
            == Some(&wanted_conversation(record))
    };
    if stored.len() == records.len() && records.iter().all(is_stored) {
        return Ok(Applied::default());
    }
    store.immediate_transaction(|tx| apply_conversations(tx, stream, chat_db, &records))
}

fn apply_conversations(
    tx: &mut SqliteConnection,
    stream: &Stream,
    chat_db: &rusqlite::Connection,
    records: &[SourceConversationRecord],
) -> Result<Applied, StoreError> {
    let mut stored = stored_conversations(tx, stream.account_id)?;
    let mut changed = 0;
    for record in records {
        let wanted = wanted_conversation(record);
        let current = stored.remove(&record.external_id);
        if current.as_ref().map(|(_, current)| current) == Some(&wanted) {
            continue;
        }
        changed += 1;
        let StoredConversation {
            row,
            metadata,
            participants,
        } = &wanted;
        let metadata = serde_json::to_string(metadata)?;
        let id: i64 = diesel::insert_into(conversation::table)
            .values((
                row,
                conversation::external_account_id.eq(stream.account_id),
                conversation::metadata.eq(&metadata),
            ))
            .on_conflict((
                conversation::channel,
                conversation::external_conversation_id,
            ))
            .do_update()
            .set((row, conversation::metadata.eq(&metadata)))
            .returning(conversation::id)
            .get_result(tx)?;
        if current.is_some_and(|(_, current)| current.participants == *participants) {
            continue;
        }
        diesel::delete(
            conversation_participant::table
                .filter(conversation_participant::conversation_id.eq(id)),
        )
        .execute(tx)?;
        for participant in participants {
            diesel::insert_into(conversation_participant::table)
                .values((
                    conversation_participant::conversation_id.eq(id),
                    participant,
                ))
                .execute(tx)?;
        }
    }
    let mut rewound = false;
    for (id, _) in stored.values() {
        if !rewound {
            let messages: Vec<String> = conversation_message::table
                .filter(conversation_message::conversation_id.eq(id))
                .select(conversation_message::external_message_id)
                .load(tx)?;
            rewound = imessage::has_any(chat_db, &messages)?;
        }
        // Takes its participants, messages and chunks with it.
        diesel::delete(conversation::table.find(id)).execute(tx)?;
    }
    if rewound {
        save_cursor(tx, stream.id, Cursor::default())?;
    }
    Ok(Applied {
        changed: changed + stored.len(),
        rewound,
    })
}

fn stored_conversations(
    tx: &mut SqliteConnection,
    account_id: i64,
) -> Result<HashMap<String, (i64, StoredConversation)>, StoreError> {
    let mut participants: HashMap<i64, Vec<ParticipantRow>> = HashMap::new();
    let people: Vec<(i64, ParticipantRow)> = conversation_participant::table
        .inner_join(conversation::table)
        .filter(conversation::external_account_id.eq(account_id))
        .order((
            conversation_participant::conversation_id,
            conversation_participant::position,
        ))
        .select((
            conversation_participant::conversation_id,
            ParticipantRow::as_select(),
        ))
        .load(tx)?;
    for (id, person) in people {
        participants.entry(id).or_default().push(person);
    }

    let rows: Vec<(i64, String, ConversationRow)> = conversation::table
        .filter(conversation::external_account_id.eq(account_id))
        .select((
            conversation::id,
            conversation::metadata,
            ConversationRow::as_select(),
        ))
        .load(tx)?;
    rows.into_iter()
        .map(|(id, metadata, row)| {
            let stored = StoredConversation {
                metadata: serde_json::from_str(&metadata)?,
                participants: participants.remove(&id).unwrap_or_default(),
                row,
            };
            Ok((stored.row.external_conversation_id.clone(), (id, stored)))
        })
        .collect()
}

fn wanted_conversation(record: &SourceConversationRecord) -> StoredConversation {
    let participants: Vec<ParticipantRow> = (0..)
        .zip(&record.participants)
        .map(|(position, participant)| ParticipantRow {
            position,
            kind: participant.kind().as_str().to_owned(),
            value: participant.value().to_owned(),
            value_norm: participant.value_norm(),
            name: participant.name.clone(),
        })
        .collect();

    let mut searchable: Vec<&str> = record.title.as_deref().into_iter().collect();
    for person in &participants {
        let (value, name) = (Some(person.value.as_str()), person.name.as_deref());
        // The order older versions stored: another one would rewrite every chat after an update.
        let order = if record.is_group {
            [value, name]
        } else {
            [name, value]
        };
        searchable.extend(order.into_iter().flatten());
    }

    let mut metadata = record.metadata.clone();
    if let Some(title) = &record.title {
        metadata.insert(NAME.into(), title.clone().into());
    }
    StoredConversation {
        row: ConversationRow {
            channel: record.channel.clone(),
            external_conversation_id: record.external_id.clone(),
            is_group: record.is_group,
            message_count: record.message_count,
            participant_count: i64::try_from(participants.len()).unwrap_or(i64::MAX),
            last_activity_at: record.last_activity_at,
            search_text: searchable.join("\n").to_lowercase(),
        },
        metadata,
        participants,
    }
}
