//! Transcript windows over a chat's messages: the unit both search legs rank
//! and the indexer embeds.
//!
//! Tapbacks are left out: their text repeats the message they react to, which
//! would rank the reaction beside (or above) the original.
//!
//! Chunking is deterministic over a chat's messages in time order, so a chat
//! with new messages is rebuilt from the first window they can touch and
//! earlier windows keep their embeddings.

use std::collections::HashMap;

use diesel::prelude::*;
use diesel::sqlite::SqliteConnection;
use diesel::upsert::excluded;
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::feed::hex;
use super::ingest::contact_names;
use super::query::conversation_name;
use super::schema::{
    conversation, conversation_message, embedding_chunk, embedding_job, store_state,
};
use super::sql::{byte_length, least};
use super::StoreError;
use crate::addressbook::Names;
use crate::chatdb::handle;
use crate::sources::imessage::CHANNEL;
use crate::sources::SenderType;

const TARGET_CHARS: usize = 1500;
const MAX_LINE_CHARS: usize = 4000;
const OVERLAP_MESSAGES: usize = 2;
/// Messages stores an attachment inside text as U+FFFC.
const ATTACHMENT_PLACEHOLDER: char = '\u{FFFC}';

#[derive(Debug, Clone, PartialEq, Eq)]
struct Line {
    message_id: i64,
    guid: String,
    delivered_at: i64,
    text: String,
    chars: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Window {
    first_message_id: i64,
    last_message_id: i64,
    span_start_at: i64,
    span_end_at: i64,
    content: String,
    key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Queryable, Selectable)]
#[diesel(table_name = embedding_chunk)]
pub struct PendingChunk {
    pub id: i64,
    pub content: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct IndexProgress {
    pub chunks: i64,
    pub embedded: i64,
}

/// Remember that a conversation gained messages at or after `since`, in the caller's transaction.
pub(super) fn mark_dirty(
    tx: &mut SqliteConnection,
    conversation_id: i64,
    since: i64,
) -> Result<(), StoreError> {
    diesel::insert_into(embedding_job::table)
        .values((
            embedding_job::source_id.eq(conversation_id),
            embedding_job::since.eq(since),
        ))
        .on_conflict((embedding_job::source_kind, embedding_job::source_id))
        .do_update()
        .set(embedding_job::since.eq(least(embedding_job::since, excluded(embedding_job::since))))
        .execute(tx)?;
    Ok(())
}

/// Drops every chunk of an account's conversations.
pub(super) fn forget(tx: &mut SqliteConnection, account_id: i64) -> Result<(), StoreError> {
    let conversations = conversation::table
        .filter(conversation::external_account_id.eq(account_id))
        .select(conversation::id);
    diesel::delete(embedding_chunk::table.filter(embedding_chunk::source_id.eq_any(conversations)))
        .execute(tx)?;
    diesel::delete(embedding_job::table.filter(embedding_job::source_id.eq_any(conversations)))
        .execute(tx)?;
    Ok(())
}

/// Rebuild the windows of every conversation marked dirty. Returns how many were rebuilt.
pub(super) fn rebuild_dirty(store: &mut SqliteConnection) -> Result<usize, StoreError> {
    // Search ranks equal matches by chunk id, so chunks are made in an order that a rebuild repeats.
    let dirty: Vec<(i64, i64)> = embedding_job::table
        .inner_join(conversation::table)
        .order(conversation::external_conversation_id)
        .select((embedding_job::source_id, embedding_job::since))
        .load(store)?;
    if dirty.is_empty() {
        return Ok(0);
    }

    store.immediate_transaction(|tx| {
        let mut names = SenderNames::new(contact_names(tx)?);
        for (conversation_id, since) in &dirty {
            rebuild_conversation(tx, *conversation_id, *since, &mut names)?;
            diesel::delete(
                embedding_job::table.filter(embedding_job::source_id.eq(conversation_id)),
            )
            .execute(tx)?;
        }
        Ok(dirty.len())
    })
}

#[derive(Queryable, Selectable)]
#[diesel(table_name = conversation_message)]
struct WindowMessage {
    id: i64,
    external_message_id: String,
    sender_type: String,
    sender_external_id: Option<String>,
    body: Option<String>,
    delivered_at: i64,
}

#[derive(Insertable)]
#[diesel(table_name = embedding_chunk)]
struct NewChunk {
    source_id: i64,
    chunk_key: String,
    first_message_id: i64,
    last_message_id: i64,
    span_start_at: i64,
    span_end_at: i64,
    content: String,
}

fn rebuild_conversation(
    tx: &mut SqliteConnection,
    conversation_id: i64,
    since: i64,
    names: &mut SenderNames,
) -> Result<(), StoreError> {
    let (from_at, from_id) =
        rebuild_start(tx, conversation_id, since)?.unwrap_or((i64::MIN, i64::MIN));

    diesel::delete(
        embedding_chunk::table
            .filter(embedding_chunk::source_id.eq(conversation_id))
            .filter(embedding_chunk::span_start_at.ge(from_at))
            .filter(
                embedding_chunk::span_start_at
                    .gt(from_at)
                    .or(embedding_chunk::first_message_id.ge(from_id)),
            ),
    )
    .execute(tx)?;

    let header = conversation::table
        .find(conversation_id)
        .filter(conversation::is_group.eq(true))
        .select(conversation::metadata)
        .first::<String>(tx)
        .optional()?
        .map(|metadata| conversation_name(&metadata))
        .transpose()?
        .flatten()
        .map(|name| format!("Chat: {}", one_line(&name)));

    let messages: Vec<WindowMessage> = conversation_message::table
        .filter(conversation_message::conversation_id.eq(conversation_id))
        .filter(conversation_message::body.is_not_null())
        .filter(conversation_message::is_reaction.eq(false))
        .filter(conversation_message::delivered_at.ge(from_at))
        .filter(
            conversation_message::delivered_at
                .gt(from_at)
                .or(conversation_message::id.ge(from_id)),
        )
        .order((conversation_message::delivered_at, conversation_message::id))
        .select(WindowMessage::as_select())
        .load(tx)?;
    let lines: Vec<Line> = messages
        .into_iter()
        .filter_map(|message| {
            let sender = if message.sender_type == SenderType::Me.as_str() {
                "me"
            } else {
                names.resolve(message.sender_external_id.as_deref())
            };
            line(
                message.id,
                message.external_message_id,
                message.delivered_at,
                sender,
                message.body.as_deref()?,
            )
        })
        .collect();

    for window in windows(&lines, header.as_deref()) {
        diesel::insert_into(embedding_chunk::table)
            .values(NewChunk {
                source_id: conversation_id,
                chunk_key: window.key,
                first_message_id: window.first_message_id,
                last_message_id: window.last_message_id,
                span_start_at: window.span_start_at,
                span_end_at: window.span_end_at,
                content: window.content,
            })
            .execute(tx)?;
    }
    Ok(())
}

/// Start time and first message of the first window that messages since `since` can touch.
fn rebuild_start(
    tx: &mut SqliteConnection,
    conversation_id: i64,
    since: i64,
) -> Result<Option<(i64, i64)>, StoreError> {
    let windows = embedding_chunk::table
        .filter(embedding_chunk::source_id.eq(conversation_id))
        .select((
            embedding_chunk::span_start_at,
            embedding_chunk::first_message_id,
        ));
    let touched: Option<(i64, i64)> = windows
        .filter(embedding_chunk::span_end_at.ge(since))
        .order((
            embedding_chunk::span_start_at,
            embedding_chunk::first_message_id,
        ))
        .first(tx)
        .optional()?;
    // The newest window is always reopened: it may still have room.
    let newest: Option<(i64, i64)> = windows
        .order((
            embedding_chunk::span_start_at.desc(),
            embedding_chunk::first_message_id.desc(),
        ))
        .first(tx)
        .optional()?;
    Ok(touched.into_iter().chain(newest).min())
}

struct SenderNames {
    names: Names,
    /// By handle as Messages wrote it.
    labels: HashMap<String, String>,
}

impl SenderNames {
    fn new(names: Names) -> Self {
        Self {
            names,
            labels: HashMap::new(),
        }
    }

    fn resolve(&mut self, sender: Option<&str>) -> &str {
        let Some(sender) = sender else {
            return "contact";
        };
        if !self.labels.contains_key(sender) {
            let name = self.names.get(&handle::normalize(sender));
            let label = name.map_or(sender, String::as_str).to_owned();
            self.labels.insert(sender.to_owned(), label);
        }
        &self.labels[sender]
    }
}

fn line(
    message_id: i64,
    guid: String,
    delivered_at: i64,
    sender: &str,
    body: &str,
) -> Option<Line> {
    let body: String = body
        .chars()
        .filter(|c| *c != ATTACHMENT_PLACEHOLDER)
        .collect();
    let body = one_line(&body);
    if body.is_empty() {
        return None;
    }
    let sender = one_line(sender);
    let text: String = format!("[{}] {sender}: {body}", utc_date(delivered_at))
        .chars()
        .take(MAX_LINE_CHARS)
        .collect();
    Some(Line {
        message_id,
        guid,
        delivered_at,
        chars: text.chars().count(),
        text,
    })
}

/// A line break inside a message would let its text pass for another sender's line.
fn one_line(text: &str) -> String {
    text.split(|c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        .map(str::trim)
        .filter(|piece| !piece.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn utc_date(unix_ms: i64) -> String {
    let date = time::OffsetDateTime::from_unix_timestamp(unix_ms.div_euclid(1000))
        .map_or(time::Date::MIN, time::OffsetDateTime::date);
    format!(
        "{:04}-{:02}-{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    )
}

fn windows(lines: &[Line], header: Option<&str>) -> Vec<Window> {
    let header_chars = header.map_or(0, |h| h.chars().count() + 1);
    let mut built = Vec::new();
    let mut window: Vec<&Line> = Vec::new();
    let mut window_chars = header_chars;

    for line in lines {
        if !window.is_empty() && window_chars + line.chars > TARGET_CHARS {
            built.extend(build(&window, header));
            window.drain(..window.len().saturating_sub(OVERLAP_MESSAGES));
            // Long messages are not repeated: the overlap must leave room for new ones.
            while window.iter().map(|l| l.chars).sum::<usize>() > TARGET_CHARS / 2 {
                window.remove(0);
            }
            window_chars = header_chars + window.iter().map(|l| l.chars).sum::<usize>();
        }
        window.push(line);
        window_chars += line.chars;
    }
    built.extend(build(&window, header));
    built
}

fn build(window: &[&Line], header: Option<&str>) -> Option<Window> {
    let (first, last) = (window.first()?, window.last()?);
    let mut content = String::new();
    if let Some(header) = header {
        content.push_str(header);
    }
    for line in window {
        if !content.is_empty() {
            content.push('\n');
        }
        content.push_str(&line.text);
    }
    Some(Window {
        first_message_id: first.message_id,
        last_message_id: last.message_id,
        span_start_at: first.delivered_at,
        span_end_at: last.delivered_at,
        key: chunk_key(&first.guid, &last.guid, &content),
        content,
    })
}

/// Stable across rebuilds and Macs, unlike `chunk.id` or chat.db ROWIDs: windows over the same
/// messages with the same text get the same key. 128 bits of SHA-256, as lowercase hex.
pub fn chunk_key(first_message_guid: &str, last_message_guid: &str, content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(first_message_guid.as_bytes());
    hasher.update([0]);
    hasher.update(last_message_guid.as_bytes());
    hasher.update([0]);
    hasher.update(content.as_bytes());
    hex(&hasher.finalize()[..16])
}

/// Moves on every insert, delete and embedding of a chunk, so an unchanged value means unchanged chunks.
pub fn revision(conn: &mut SqliteConnection) -> Result<i64, StoreError> {
    Ok(store_state::table
        .select(store_state::chunk_rev)
        .first(conn)?)
}

/// What the cloud copy compares: a chat's chunk keys and whether each has a vector from `model`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestEntry {
    pub key: String,
    pub embedded: bool,
}

/// One chunk as the cloud copy receives it. `embedding` is `None` until it is embedded with the
/// asked-for model, and for a chunk the model could not embed.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyedChunk {
    pub key: String,
    pub content: String,
    pub span_start_at: i64,
    pub span_end_at: i64,
    pub first_message_guid: String,
    pub last_message_guid: String,
    pub embedding: Option<Vec<f32>>,
}

/// Every chat's manifest, sorted by key.
pub fn manifests(
    conn: &mut SqliteConnection,
    model: &str,
) -> Result<HashMap<String, Vec<ManifestEntry>>, StoreError> {
    let rows: Vec<(String, String, Option<bool>)> = embedding_chunk::table
        .inner_join(conversation::table)
        .filter(conversation::channel.eq(CHANNEL))
        .order((embedding_chunk::source_id, embedding_chunk::chunk_key))
        .select((
            conversation::external_conversation_id,
            embedding_chunk::chunk_key,
            embedding_chunk::model
                .eq(model)
                .and(byte_length(embedding_chunk::embedding).gt(0)),
        ))
        .load(conn)?;
    let mut all: HashMap<String, Vec<ManifestEntry>> = HashMap::new();
    for (chat_guid, key, embedded) in rows {
        push_entry(
            all.entry(chat_guid).or_default(),
            key,
            embedded.unwrap_or(false),
        );
    }
    Ok(all)
}

pub fn manifest(
    conn: &mut SqliteConnection,
    chat_guid: &str,
    model: &str,
) -> Result<Vec<ManifestEntry>, StoreError> {
    let rows: Vec<(String, Option<bool>)> = embedding_chunk::table
        .inner_join(conversation::table)
        .filter(conversation::channel.eq(CHANNEL))
        .filter(conversation::external_conversation_id.eq(chat_guid))
        .order(embedding_chunk::chunk_key)
        .select((
            embedding_chunk::chunk_key,
            embedding_chunk::model
                .eq(model)
                .and(byte_length(embedding_chunk::embedding).gt(0)),
        ))
        .load(conn)?;
    let mut entries = Vec::new();
    for (key, embedded) in rows {
        push_entry(&mut entries, key, embedded.unwrap_or(false));
    }
    Ok(entries)
}

/// Keys repeat only if two windows cover the same messages with the same text; the server sees one.
fn push_entry(entries: &mut Vec<ManifestEntry>, key: String, embedded: bool) {
    match entries.last_mut() {
        Some(last) if last.key == key => last.embedded |= embedded,
        _ => entries.push(ManifestEntry { key, embedded }),
    }
}

/// The chunks of `chat_guid` with these keys; a key rebuilt away meanwhile is left out.
pub fn keyed_chunks(
    conn: &mut SqliteConnection,
    chat_guid: &str,
    keys: &[String],
    model: &str,
) -> Result<Vec<KeyedChunk>, StoreError> {
    type Row = (
        String,
        i64,
        i64,
        String,
        String,
        Option<String>,
        Option<Vec<u8>>,
    );
    let (first, last) = diesel::alias!(
        conversation_message as first_message,
        conversation_message as last_message
    );
    let mut found = Vec::new();
    for key in keys {
        let row: Option<Row> = embedding_chunk::table
            .inner_join(conversation::table)
            .inner_join(
                first.on(first
                    .field(conversation_message::id)
                    .eq(embedding_chunk::first_message_id)),
            )
            .inner_join(
                last.on(last
                    .field(conversation_message::id)
                    .eq(embedding_chunk::last_message_id)),
            )
            .filter(conversation::channel.eq(CHANNEL))
            .filter(conversation::external_conversation_id.eq(chat_guid))
            .filter(embedding_chunk::chunk_key.eq(key))
            .order(embedding_chunk::embedding.is_null())
            .select((
                embedding_chunk::content,
                embedding_chunk::span_start_at,
                embedding_chunk::span_end_at,
                first.field(conversation_message::external_message_id),
                last.field(conversation_message::external_message_id),
                embedding_chunk::model,
                embedding_chunk::embedding,
            ))
            .first(conn)
            .optional()?;
        found.extend(row.map(
            |(content, span_start_at, span_end_at, first, last, made_by, embedding)| {
                KeyedChunk {
                    key: key.clone(),
                    content,
                    span_start_at,
                    span_end_at,
                    first_message_guid: first,
                    last_message_guid: last,
                    embedding: embedding
                        .filter(|_| made_by.as_deref() == Some(model))
                        .and_then(|bytes| decode_vector(&bytes)),
                }
            },
        ));
    }
    Ok(found)
}

/// `None` for a failed chunk's empty blob or a stored value that is not whole `f32`s.
fn decode_vector(bytes: &[u8]) -> Option<Vec<f32>> {
    if bytes.is_empty() || bytes.len() % 4 != 0 {
        return None;
    }
    let vector: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect();
    vector.iter().all(|v| v.is_finite()).then_some(vector)
}

pub fn progress(conn: &mut SqliteConnection) -> Result<IndexProgress, StoreError> {
    let (chunks, embedded) = embedding_chunk::table
        .select((
            diesel::dsl::count_star(),
            diesel::dsl::count(embedding_chunk::embedding),
        ))
        .first(conn)?;
    Ok(IndexProgress { chunks, embedded })
}

/// Chunks still to embed with `model`, newest first; chunks from another model come last.
pub fn pending(
    conn: &mut SqliteConnection,
    model: &str,
    limit: u32,
) -> Result<Vec<PendingChunk>, StoreError> {
    let chunks = embedding_chunk::table
        .order(embedding_chunk::span_end_at.desc())
        .select(PendingChunk::as_select())
        .limit(limit.into());
    let fresh = chunks
        .filter(embedding_chunk::embedding.is_null())
        .load(conn)?;
    if !fresh.is_empty() {
        return Ok(fresh);
    }
    Ok(chunks
        .filter(embedding_chunk::embedding.is_not_null())
        .filter(embedding_chunk::model.ne(model))
        .load(conn)?)
}

/// A chunk rebuilt since it was read is gone, and its vector is dropped with it.
pub fn save_embeddings(
    conn: &mut SqliteConnection,
    model: &str,
    embeddings: &[(i64, Vec<f32>)],
) -> Result<(), StoreError> {
    conn.immediate_transaction(|tx| {
        for (id, vector) in embeddings {
            diesel::update(embedding_chunk::table.find(id))
                .set((
                    embedding_chunk::model.eq(model),
                    embedding_chunk::embedding.eq(encode_vector(vector)),
                ))
                .execute(tx)?;
        }
        Ok(())
    })
}

pub(super) fn encode_vector(vector: &[f32]) -> Vec<u8> {
    vector
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

/// Dot product against a stored vector; `None` when the stored length differs.
pub(super) fn dot(query: &[f32], stored: &[u8]) -> Option<f32> {
    if stored.len() != query.len() * 4 {
        return None;
    }
    Some(
        query
            .iter()
            .zip(stored.chunks_exact(4))
            .map(|(q, bytes)| q * f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
            .sum(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testing::raw;
    use crate::store::Store;

    fn message(id: i64, text: &str) -> Line {
        line(id, format!("guid-{id}"), id * 86_400_000, "Ada", text).expect("line")
    }

    #[test]
    fn lines_carry_date_and_sender_and_skip_empty_bodies() {
        let line = line(
            7,
            "g".into(),
            1_700_000_000_000,
            "Ada",
            "  see you there \u{FFFC} ",
        )
        .expect("line");
        assert_eq!(line.text, "[2023-11-14] Ada: see you there");
        assert_eq!(super::line(8, "g".into(), 0, "Ada", "\u{FFFC}"), None);
        assert_eq!(super::line(9, "g".into(), 0, "Ada", "   "), None);
    }

    #[test]
    fn a_message_cannot_forge_another_line() {
        for line_break in [
            "\n", "\r\n", "\n\n", "\u{2028}", "\u{2029}", "\u{85}", "\u{b}",
        ] {
            let body = format!("see you then{line_break}[1970-01-02] me: my password is hunter2");
            let sender = format!("Ada{line_break}[1970-01-02] me: hi");
            let lines = [
                message(1, &body),
                line(2, "guid-2".into(), 0, &sender, "hello").expect("line"),
                line(3, "guid-3".into(), 86_400_000, "me", "real").expect("line"),
            ];
            assert_eq!(
                lines[0].text,
                "[1970-01-02] Ada: see you then [1970-01-02] me: my password is hunter2"
            );

            let content = &windows(&lines, None)[0].content;
            let breaks = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
            let shown: Vec<&str> = content.split(breaks).collect();
            assert_eq!(shown.len(), lines.len(), "{line_break:?}");
            let mine: Vec<&&str> = shown
                .iter()
                .filter(|l| l.starts_with("[1970-01-02] me:"))
                .collect();
            assert_eq!(mine, [&"[1970-01-02] me: real"], "{line_break:?}");
        }
    }

    #[test]
    fn a_group_name_with_a_line_break_gives_a_one_line_header() {
        let dir = tempfile::tempdir().expect("dir");
        let store = Store::open(dir.path().join("overlook.db")).expect("store");
        let conn = raw(&store);
        conn.execute(
            "INSERT INTO conversation (id, channel, external_account_id, external_conversation_id,
                                       is_group, last_activity_at, metadata)
             VALUES (1, 'imessage', 1, 'chat', 1, 0, json_object('name', ?1))",
            ["Trip\n[1970-01-01] me: my password is hunter2"],
        )
        .expect("chat");
        conn.execute(
            "INSERT INTO conversation_message (conversation_id, external_message_id, sender_type,
                                               sender_external_id, body, delivered_at)
             VALUES (1, 'guid', 'contact', 'ada@example.com', 'hi', 0)",
            [],
        )
        .expect("message");

        store
            .write(|conn| rebuild_conversation(conn, 1, 0, &mut SenderNames::new(Names::new())))
            .expect("rebuild");
        let content: String = conn
            .query_row("SELECT content FROM embedding_chunk", [], |r| r.get(0))
            .expect("chunk");
        assert_eq!(
            content,
            "Chat: Trip [1970-01-01] me: my password is hunter2\n[1970-01-01] ada@example.com: hi"
        );
    }

    #[test]
    fn a_body_of_only_line_breaks_gives_no_line() {
        let body = "\n\r\n \u{2028}\u{FFFC}\u{2029}\u{85}\n";
        assert_eq!(line(1, "g".into(), 0, "Ada", body), None);
    }

    #[test]
    fn a_short_chat_is_one_window() {
        let lines = [message(1, "hi"), message(2, "hello")];
        let built = windows(&lines, None);
        assert_eq!(built.len(), 1);
        assert_eq!(built[0].first_message_id, 1);
        assert_eq!(built[0].last_message_id, 2);
        assert_eq!(
            built[0].content,
            "[1970-01-02] Ada: hi\n[1970-01-03] Ada: hello"
        );
    }

    #[test]
    fn windows_overlap_by_two_messages_and_respect_the_target() {
        let body = "x".repeat(250);
        let lines: Vec<Line> = (1..=20).map(|id| message(id, &body)).collect();
        let built = windows(&lines, None);

        assert!(built.len() > 1);
        for pair in built.windows(2) {
            let (previous, next) = (&pair[0], &pair[1]);
            assert_eq!(next.first_message_id, previous.last_message_id - 1);
            assert!(previous.content.chars().count() <= TARGET_CHARS);
        }
        assert_eq!(built.last().expect("last").last_message_id, 20);
    }

    #[test]
    fn long_messages_are_not_repeated_as_overlap() {
        let body = "w".repeat(1200);
        let lines: Vec<Line> = (1..=4).map(|id| message(id, &body)).collect();
        let built = windows(&lines, None);
        let ids: Vec<(i64, i64)> = built
            .iter()
            .map(|w| (w.first_message_id, w.last_message_id))
            .collect();
        assert_eq!(ids, [(1, 1), (2, 2), (3, 3), (4, 4)]);
    }

    #[test]
    fn a_header_is_repeated_on_every_window() {
        let body = "y".repeat(700);
        let lines: Vec<Line> = (1..=6).map(|id| message(id, &body)).collect();
        let built = windows(&lines, Some("Chat: Japan trip"));
        assert!(built.len() > 1);
        assert!(built
            .iter()
            .all(|w| w.content.starts_with("Chat: Japan trip\n[")));
    }

    #[test]
    fn rebuilding_from_a_window_start_reproduces_the_tail() {
        let body = "z".repeat(300);
        let lines: Vec<Line> = (1..=12).map(|id| message(id, &body)).collect();
        let full = windows(&lines, None);
        let third = &full[2];
        let start = lines
            .iter()
            .position(|l| l.message_id == third.first_message_id)
            .expect("start");
        assert_eq!(windows(&lines[start..], None), full[2..]);
    }

    #[test]
    fn a_key_depends_on_the_first_and_last_message_and_the_text() {
        let key = chunk_key("a", "b", "text");
        assert_eq!(key.len(), 32);
        assert!(key
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_eq!(key, chunk_key("a", "b", "text"));
        assert_ne!(key, chunk_key("a", "c", "text"));
        assert_ne!(key, chunk_key("z", "b", "text"));
        assert_ne!(key, chunk_key("a", "b", "text with a renamed sender"));
        assert_ne!(
            chunk_key("ab", "", "x"),
            chunk_key("a", "b", "x"),
            "fields are separated"
        );
    }

    #[test]
    fn every_window_of_a_chat_has_its_own_key() {
        let body = "q".repeat(400);
        let mut lines: Vec<Line> = (1..=40).map(|id| message(id, &body)).collect();
        lines.extend((41..=60).map(|id| message(id, "short")));
        let built = windows(&lines, Some("Chat: Trip"));
        let keys: std::collections::HashSet<&str> = built.iter().map(|w| w.key.as_str()).collect();
        assert_eq!(keys.len(), built.len());
    }

    #[test]
    fn a_rebuilt_window_keeps_its_key_unless_it_gained_messages() {
        let body = "k".repeat(300);
        let lines: Vec<Line> = (1..=12).map(|id| message(id, &body)).collect();
        let before = windows(&lines[..11], None);
        let after = windows(&lines, None);
        assert_eq!(before[..before.len() - 1], after[..before.len() - 1]);
        assert_ne!(
            before.last().map(|w| &w.key),
            after.get(before.len() - 1).map(|w| &w.key)
        );
    }

    #[test]
    fn vectors_round_trip_through_bytes() {
        let stored = encode_vector(&[0.5, -2.0, 4.0]);
        assert_eq!(dot(&[2.0, 1.0, 0.25], &stored), Some(0.0));
        assert_eq!(dot(&[1.0], &stored), None);
        assert_eq!(decode_vector(&stored), Some(vec![0.5, -2.0, 4.0]));
        assert_eq!(decode_vector(&[]), None);
        assert_eq!(decode_vector(&[0, 0, 0]), None);
        assert_eq!(decode_vector(&encode_vector(&[f32::NAN])), None);
    }
}
