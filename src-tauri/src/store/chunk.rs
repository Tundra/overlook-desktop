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

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::feed::hex;
use super::schema::META_CHUNK_REV;
use super::StoreError;
use crate::chatdb::handle;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingChunk {
    pub id: i64,
    pub content: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct IndexProgress {
    pub chunks: i64,
    pub embedded: i64,
}

/// Remember that `chat_guid` gained messages at or after `since`, in the caller's transaction.
pub(super) fn mark_dirty(tx: &Connection, chat_guid: &str, since: i64) -> Result<(), StoreError> {
    tx.execute(
        "INSERT INTO chunk_dirty (chat_guid, since) VALUES (?1, ?2)
         ON CONFLICT (chat_guid) DO UPDATE SET since = MIN(since, excluded.since)",
        params![chat_guid, since],
    )?;
    Ok(())
}

pub(super) fn forget_chat(tx: &Connection, chat_guid: &str) -> Result<(), StoreError> {
    tx.execute("DELETE FROM chunk WHERE chat_guid = ?1", [chat_guid])?;
    tx.execute("DELETE FROM chunk_dirty WHERE chat_guid = ?1", [chat_guid])?;
    Ok(())
}

pub(super) fn forget_all(tx: &Connection) -> Result<(), StoreError> {
    tx.execute("DELETE FROM chunk", [])?;
    tx.execute("DELETE FROM chunk_dirty", [])?;
    Ok(())
}

/// Rebuild the windows of every chat marked dirty. Returns how many chats were rebuilt.
pub(super) fn rebuild_dirty(store: &mut Connection) -> Result<usize, StoreError> {
    let dirty: Vec<(String, i64)> = {
        let mut stmt = store.prepare("SELECT chat_guid, since FROM chunk_dirty")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    if dirty.is_empty() {
        return Ok(0);
    }

    let tx = store.transaction()?;
    let mut names = SenderNames::default();
    for (chat_guid, since) in &dirty {
        rebuild_chat(&tx, chat_guid, *since, &mut names)?;
        tx.execute("DELETE FROM chunk_dirty WHERE chat_guid = ?1", [chat_guid])?;
    }
    tx.commit()?;
    Ok(dirty.len())
}

fn rebuild_chat(
    tx: &Connection,
    chat_guid: &str,
    since: i64,
    names: &mut SenderNames,
) -> Result<(), StoreError> {
    // The newest window is always reopened: it may still have room.
    let start: Option<(i64, i64)> = tx
        .query_row(
            "SELECT span_start_at, first_message_id FROM chunk
              WHERE chat_guid = ?1
                AND (span_end_at >= ?2
                     OR id = (SELECT id FROM chunk WHERE chat_guid = ?1
                               ORDER BY span_start_at DESC, first_message_id DESC LIMIT 1))
              ORDER BY span_start_at, first_message_id LIMIT 1",
            params![chat_guid, since],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (from_at, from_id) = start.unwrap_or((i64::MIN, i64::MIN));

    tx.execute(
        "DELETE FROM chunk
          WHERE chat_guid = ?1 AND (span_start_at, first_message_id) >= (?2, ?3)",
        params![chat_guid, from_at, from_id],
    )?;

    let header: Option<String> = tx
        .query_row(
            "SELECT display_name FROM chat WHERE guid = ?1 AND is_group = 1",
            [chat_guid],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten()
        .map(|name| format!("Chat: {}", one_line(&name)));

    let mut lines = Vec::new();
    {
        let mut stmt = tx.prepare_cached(
            "SELECT id, delivered_at, is_from_me, sender_handle, body, guid FROM message
              WHERE chat_guid = ?1 AND body IS NOT NULL AND is_reaction = 0
                AND (delivered_at, id) >= (?2, ?3)
              ORDER BY delivered_at, id",
        )?;
        let mut rows = stmt.query(params![chat_guid, from_at, from_id])?;
        while let Some(row) = rows.next()? {
            let is_from_me: bool = row.get(2)?;
            let sender_handle: Option<String> = row.get(3)?;
            let body: String = row.get(4)?;
            let sender = if is_from_me {
                "me".to_owned()
            } else {
                names.resolve(tx, sender_handle.as_deref())?
            };
            if let Some(line) = line(row.get(0)?, row.get(5)?, row.get(1)?, &sender, &body) {
                lines.push(line);
            }
        }
    }

    let mut insert = tx.prepare_cached(
        "INSERT INTO chunk
            (chat_guid, first_message_id, last_message_id, span_start_at, span_end_at, content, key)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for window in windows(&lines, header.as_deref()) {
        insert.execute(params![
            chat_guid,
            window.first_message_id,
            window.last_message_id,
            window.span_start_at,
            window.span_end_at,
            window.content,
            window.key,
        ])?;
    }
    Ok(())
}

#[derive(Default)]
struct SenderNames(HashMap<String, String>);

impl SenderNames {
    fn resolve(&mut self, conn: &Connection, sender: Option<&str>) -> Result<String, StoreError> {
        let Some(sender) = sender else {
            return Ok("contact".to_owned());
        };
        if let Some(known) = self.0.get(sender) {
            return Ok(known.clone());
        }
        let name: Option<String> = conn
            .query_row(
                "SELECT name FROM contact_name WHERE handle_norm = ?1",
                [handle::normalize(sender)],
                |r| r.get(0),
            )
            .optional()?;
        let label = name.unwrap_or_else(|| sender.to_owned());
        self.0.insert(sender.to_owned(), label.clone());
        Ok(label)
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

/// For a store upgraded to version 5, whose chunks have no key yet.
pub(super) fn fill_keys(tx: &Connection) -> Result<(), rusqlite::Error> {
    let keyed: Vec<(i64, String)> = {
        let mut stmt = tx.prepare(
            "SELECT chunk.id, COALESCE(first.guid, ''), COALESCE(last.guid, ''), chunk.content
               FROM chunk
               LEFT JOIN message first ON first.id = chunk.first_message_id
               LEFT JOIN message last ON last.id = chunk.last_message_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get(0)?,
                chunk_key(
                    &r.get::<_, String>(1)?,
                    &r.get::<_, String>(2)?,
                    &r.get::<_, String>(3)?,
                ),
            ))
        })?;
        rows.collect::<Result<_, _>>()?
    };
    let mut update = tx.prepare("UPDATE chunk SET key = ?2 WHERE id = ?1")?;
    for (id, key) in keyed {
        update.execute(params![id, key])?;
    }
    Ok(())
}

/// Moves on every insert, delete and embedding of a chunk, so an unchanged value means unchanged chunks.
pub fn revision(conn: &Connection) -> Result<i64, StoreError> {
    Ok(conn.query_row(
        "SELECT value FROM meta WHERE key = ?1",
        [META_CHUNK_REV],
        |r| r.get(0),
    )?)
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

const EMBEDDED_WITH: &str = "model = ?1 AND length(embedding) > 0";

/// Every chat's manifest, sorted by key.
pub fn manifests(
    conn: &Connection,
    model: &str,
) -> Result<HashMap<String, Vec<ManifestEntry>>, StoreError> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT chat_guid, key, COALESCE({EMBEDDED_WITH}, 0) FROM chunk ORDER BY chat_guid, key"
    ))?;
    let mut rows = stmt.query([model])?;
    let mut all: HashMap<String, Vec<ManifestEntry>> = HashMap::new();
    while let Some(row) = rows.next()? {
        let entries = all.entry(row.get(0)?).or_default();
        push_entry(entries, row.get(1)?, row.get(2)?);
    }
    Ok(all)
}

pub fn manifest(
    conn: &Connection,
    chat_guid: &str,
    model: &str,
) -> Result<Vec<ManifestEntry>, StoreError> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT key, COALESCE({EMBEDDED_WITH}, 0) FROM chunk WHERE chat_guid = ?2 ORDER BY key"
    ))?;
    let mut rows = stmt.query(params![model, chat_guid])?;
    let mut entries = Vec::new();
    while let Some(row) = rows.next()? {
        push_entry(&mut entries, row.get(0)?, row.get(1)?);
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
    conn: &Connection,
    chat_guid: &str,
    keys: &[String],
    model: &str,
) -> Result<Vec<KeyedChunk>, StoreError> {
    let mut stmt = conn.prepare_cached(
        "SELECT chunk.content, chunk.span_start_at, chunk.span_end_at, first.guid, last.guid,
                CASE WHEN chunk.model = ?3 THEN chunk.embedding END
           FROM chunk
           JOIN message first ON first.id = chunk.first_message_id
           JOIN message last ON last.id = chunk.last_message_id
          WHERE chunk.chat_guid = ?1 AND chunk.key = ?2
          ORDER BY chunk.embedding IS NULL
          LIMIT 1",
    )?;
    let mut found = Vec::new();
    for key in keys {
        let chunk = stmt
            .query_row(params![chat_guid, key, model], |r| {
                Ok(KeyedChunk {
                    key: key.clone(),
                    content: r.get(0)?,
                    span_start_at: r.get(1)?,
                    span_end_at: r.get(2)?,
                    first_message_guid: r.get(3)?,
                    last_message_guid: r.get(4)?,
                    embedding: r
                        .get::<_, Option<Vec<u8>>>(5)?
                        .and_then(|bytes| decode_vector(&bytes)),
                })
            })
            .optional()?;
        found.extend(chunk);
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

pub fn progress(conn: &Connection) -> Result<IndexProgress, StoreError> {
    Ok(
        conn.query_row("SELECT COUNT(*), COUNT(embedding) FROM chunk", [], |r| {
            Ok(IndexProgress {
                chunks: r.get(0)?,
                embedded: r.get(1)?,
            })
        })?,
    )
}

/// Chunks still to embed with `model`, newest first; chunks from another model come last.
pub fn pending(
    conn: &Connection,
    model: &str,
    limit: u32,
) -> Result<Vec<PendingChunk>, StoreError> {
    let read =
        |sql: &str, params: &[&dyn rusqlite::ToSql]| -> Result<Vec<PendingChunk>, StoreError> {
            let mut stmt = conn.prepare_cached(sql)?;
            let rows = stmt.query_map(params, |r| {
                Ok(PendingChunk {
                    id: r.get(0)?,
                    content: r.get(1)?,
                })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        };

    let fresh = read(
        "SELECT id, content FROM chunk WHERE embedding IS NULL
          ORDER BY span_end_at DESC LIMIT ?1",
        &[&limit],
    )?;
    if !fresh.is_empty() {
        return Ok(fresh);
    }
    read(
        "SELECT id, content FROM chunk WHERE embedding IS NOT NULL AND model <> ?1
          ORDER BY span_end_at DESC LIMIT ?2",
        &[&model, &limit],
    )
}

/// A chunk rebuilt since it was read is gone, and its vector is dropped with it.
pub fn save_embeddings(
    conn: &mut Connection,
    model: &str,
    embeddings: &[(i64, Vec<f32>)],
) -> Result<(), StoreError> {
    let tx = conn.transaction()?;
    {
        let mut update =
            tx.prepare_cached("UPDATE chunk SET model = ?2, embedding = ?3 WHERE id = ?1")?;
        for (id, vector) in embeddings {
            update.execute(params![id, model, encode_vector(vector)])?;
        }
    }
    tx.commit()?;
    Ok(())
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
    use super::super::schema::{CHUNK_KEY_SCHEMA, SCHEMA};
    use super::*;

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
        let conn = Connection::open_in_memory().expect("open");
        conn.execute_batch(SCHEMA).expect("schema");
        conn.execute_batch(CHUNK_KEY_SCHEMA).expect("key schema");
        conn.execute(
            "INSERT INTO chat (guid, handle, is_group, display_name, participants, search_text,
                               message_count, last_message_at)
             VALUES ('chat', 'chat', 1, ?1, '', '', 1, 0)",
            ["Trip\n[1970-01-01] me: my password is hunter2"],
        )
        .expect("chat");
        conn.execute(
            "INSERT INTO message (guid, chat_guid, sender_handle, is_from_me, body, delivered_at)
             VALUES ('guid', 'chat', 'ada@example.com', 0, 'hi', 0)",
            [],
        )
        .expect("message");

        rebuild_chat(&conn, "chat", 0, &mut SenderNames::default()).expect("rebuild");
        let content: String = conn
            .query_row("SELECT content FROM chunk", [], |r| r.get(0))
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
