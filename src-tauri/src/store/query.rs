//! Read-only queries behind the device link methods. The result types are the
//! link's wire shapes; callers validate and cap params.

use std::collections::HashMap;

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use super::chunk::{self, IndexProgress};
use super::StoreError;
use crate::chatdb::handle;
use crate::chatdb::time::iso_from_unix_ms;

const PREVIEW_CHARS: usize = 200;
const CANDIDATE_CHARS: usize = 2000;
/// The trigram index cannot match anything shorter.
const TRIGRAM_MIN_CHARS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uti: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Participant {
    pub handle: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Chat {
    pub chat_guid: String,
    pub handle: String,
    pub is_group: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_group_id: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub participants: Vec<Participant>,
    /// Everyone but the user.
    pub participant_count: usize,
    /// Set in feed items only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hidden_from_ai: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contact_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_message_at: Option<String>,
    pub message_count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_from_me: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_preview: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub last_attachments: Vec<Attachment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    /// `message.guid`
    pub id: String,
    pub chat_guid: String,
    pub is_from_me: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender_handle: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    pub delivered_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub chats: i64,
    pub messages: i64,
    pub chunks: i64,
    pub embedded: i64,
}

/// The query as the indexer's model embedded it, L2-normalized.
#[derive(Debug, Clone, Copy)]
pub struct QueryVector<'a> {
    pub model: &'a str,
    pub values: &'a [f32],
}

#[derive(Debug, Clone, Copy)]
pub struct RetrieveQuery<'a> {
    pub query: &'a str,
    pub vector: Option<QueryVector<'a>>,
    pub chat_guids: Option<&'a [String]>,
    pub range: TimeRange,
    /// Per leg.
    pub limit: u32,
}

/// A chunk one or both legs ranked. Ranks start at 1; fusing them is the server's job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub id: String,
    pub chat_guid: String,
    pub span_start_at: String,
    pub span_end_at: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keyword_rank: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vector_rank: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Retrieved {
    pub candidates: Vec<Candidate>,
    pub chats: Vec<Chat>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DirectoryPage {
    pub chats: Vec<Chat>,
    pub total: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GrepResult {
    pub matches: Vec<Message>,
    pub chats: Vec<Chat>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DirectoryQuery<'a> {
    pub query: Option<&'a str>,
    pub chat_guids: Option<&'a [String]>,
    /// Only group chats, or only direct ones.
    pub is_group: Option<bool>,
    pub limit: u32,
    pub offset: u32,
}

/// Inclusive bounds in Unix milliseconds.
#[derive(Debug, Clone, Copy, Default)]
pub struct TimeRange {
    pub after: Option<i64>,
    pub before: Option<i64>,
}

impl TimeRange {
    fn bounds(self) -> (i64, i64) {
        (
            self.after.unwrap_or(i64::MIN),
            self.before.unwrap_or(i64::MAX),
        )
    }
}

#[derive(Debug, Clone, Copy)]
pub struct GrepQuery<'a> {
    pub query: &'a str,
    pub chat_guids: Option<&'a [String]>,
    pub range: TimeRange,
    pub limit: u32,
}

/// Whether a chat carries the text of its newest message. `stats` must not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Detail {
    WithPreview,
    MetadataOnly,
}

pub fn counts(conn: &Connection) -> Result<Counts, StoreError> {
    let IndexProgress { chunks, embedded } = chunk::progress(conn)?;
    Ok(Counts {
        chats: conn.query_row("SELECT COUNT(*) FROM chat", [], |r| r.get(0))?,
        messages: conn.query_row("SELECT COUNT(*) FROM message", [], |r| r.get(0))?,
        chunks,
        embedded,
    })
}

const CHAT_COLUMNS: &str = "c.guid, c.handle, c.is_group, c.display_name, c.group_id, \
     c.original_group_id, c.contact_name, c.participants, c.message_count, c.last_message_at";
const NEWEST_FIRST: &str = "ORDER BY c.last_message_at DESC, c.id DESC";

const DIRECTORY_FILTER: &str = "(?1 IS NULL OR instr(c.search_text, ?1) > 0)
    AND (?2 IS NULL OR c.guid IN (SELECT value FROM json_each(?2)))
    AND (?3 IS NULL OR c.is_group = ?3)";

pub fn directory_list(
    conn: &Connection,
    query: &DirectoryQuery<'_>,
) -> Result<DirectoryPage, StoreError> {
    let needle = query.query.filter(|q| !q.is_empty()).map(str::to_lowercase);
    let guids = query.chat_guids.map(serde_json::to_string).transpose()?;

    let total = conn.query_row(
        &format!("SELECT COUNT(*) FROM chat c WHERE {DIRECTORY_FILTER}"),
        params![needle, guids, query.is_group],
        |r| r.get(0),
    )?;
    let mut chats = select_chats(
        conn,
        &format!(
            "SELECT {CHAT_COLUMNS} FROM chat c WHERE {DIRECTORY_FILTER}
             {NEWEST_FIRST} LIMIT ?4 OFFSET ?5"
        ),
        params![needle, guids, query.is_group, query.limit, query.offset],
    )?;
    attach_newest_message(conn, &mut chats, Detail::WithPreview)?;
    Ok(DirectoryPage { chats, total })
}

/// Every chat, without its newest message.
pub fn all_chats(conn: &Connection) -> Result<Vec<Chat>, StoreError> {
    select_chats(conn, &format!("SELECT {CHAT_COLUMNS} FROM chat c"), &[])
}

/// The stored chats among `chat_guids`, without their newest message. Unknown guids are skipped.
pub fn chats_by_guid(conn: &Connection, chat_guids: &[String]) -> Result<Vec<Chat>, StoreError> {
    select_chats(
        conn,
        &format!(
            "SELECT {CHAT_COLUMNS} FROM chat c WHERE c.guid IN (SELECT value FROM json_each(?1))"
        ),
        params![serde_json::to_string(chat_guids)?],
    )
}

/// Chronological. With `after` the oldest matches, otherwise the newest.
pub fn messages_range(
    conn: &Connection,
    chat_guids: &[String],
    range: TimeRange,
    limit: u32,
) -> Result<Vec<Message>, StoreError> {
    let oldest_first = range.after.is_some();
    let order = if oldest_first { "ASC" } else { "DESC" };
    let (after, before) = range.bounds();

    // One indexed, already-ordered read per chat; a single IN query would sort each chat's whole history.
    let mut stmt = conn.prepare(&format!(
        "SELECT {MESSAGE_COLUMNS} FROM message m
          WHERE m.chat_guid = ?1 AND m.delivered_at >= ?2 AND m.delivered_at <= ?3
          ORDER BY m.delivered_at {order}, m.id {order} LIMIT ?4"
    ))?;
    let mut rows = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for guid in chat_guids.iter().filter(|guid| seen.insert(guid.as_str())) {
        let page = stmt.query_map(params![guid, after, before, limit], stored_message)?;
        for row in page {
            rows.push(row?);
        }
    }

    rows.sort_unstable_by_key(|row| (row.delivered_at, row.id));
    if !oldest_first {
        rows.reverse();
    }
    rows.truncate(limit as usize);
    if !oldest_first {
        rows.reverse();
    }
    to_messages(conn, rows)
}

/// Case-insensitive substring over message bodies, newest first.
pub fn grep(conn: &Connection, query: &GrepQuery<'_>) -> Result<GrepResult, StoreError> {
    const FILTER: &str = "(?2 IS NULL OR m.chat_guid IN (SELECT value FROM json_each(?2)))
        AND m.delivered_at >= ?3 AND m.delivered_at <= ?4
        ORDER BY m.delivered_at DESC, m.id DESC LIMIT ?5";
    let guids = query.chat_guids.map(serde_json::to_string).transpose()?;
    let (after, before) = query.range.bounds();

    let (sql, pattern) = if query.query.chars().count() >= TRIGRAM_MIN_CHARS {
        (
            // CROSS JOIN pins the index as the outer loop.
            format!(
                "SELECT {MESSAGE_COLUMNS} FROM message_trigram f
                  CROSS JOIN message m ON m.id = f.rowid
                  WHERE f.body MATCH ?1 AND {FILTER}"
            ),
            fts_phrase(query.query),
        )
    } else {
        (
            format!(
                "SELECT {MESSAGE_COLUMNS} FROM message m
                  WHERE m.body LIKE ?1 ESCAPE '\\' AND {FILTER}"
            ),
            like_contains(query.query),
        )
    };

    let rows = conn
        .prepare(&sql)?
        .query_map(
            params![pattern, guids, after, before, query.limit],
            stored_message,
        )?
        .collect::<Result<Vec<_>, _>>()?;

    let mut matched_guids: Vec<&str> = rows.iter().map(|row| row.chat_guid.as_str()).collect();
    matched_guids.sort_unstable();
    matched_guids.dedup();
    let mut chats = select_chats(
        conn,
        &format!(
            "SELECT {CHAT_COLUMNS} FROM chat c
              WHERE c.guid IN (SELECT value FROM json_each(?1)) {NEWEST_FIRST}"
        ),
        params![serde_json::to_string(&matched_guids)?],
    )?;
    attach_newest_message(conn, &mut chats, Detail::MetadataOnly)?;

    Ok(GrepResult {
        matches: to_messages(conn, rows)?,
        chats,
    })
}

/// Primitive retrieval for hybrid search: the BM25 leg, and the vector leg when a query vector
/// is given. Each leg returns its own top `limit`.
pub fn retrieve(conn: &Connection, query: &RetrieveQuery<'_>) -> Result<Retrieved, StoreError> {
    const FILTER: &str = "(?2 IS NULL OR c.chat_guid IN (SELECT value FROM json_each(?2)))
        AND c.span_end_at >= ?3 AND c.span_end_at <= ?4";
    let guids = query.chat_guids.map(serde_json::to_string).transpose()?;
    let (after, before) = query.range.bounds();

    let keyword_ids: Vec<i64> = match fts_words(query.query) {
        Some(expression) => conn
            .prepare(&format!(
                "SELECT c.id FROM chunk_words f CROSS JOIN chunk c ON c.id = f.rowid
                  WHERE f.content MATCH ?1 AND {FILTER}
                  ORDER BY f.rank LIMIT ?5"
            ))?
            .query_map(
                params![expression, guids, after, before, query.limit],
                |r| r.get(0),
            )?
            .collect::<Result<_, _>>()?,
        None => Vec::new(),
    };

    let vector_ids: Vec<i64> = match query.vector {
        Some(vector) => {
            let mut stmt = conn.prepare(&format!(
                "SELECT c.id, c.embedding FROM chunk c
                  WHERE c.embedding IS NOT NULL AND c.model = ?1 AND {FILTER}"
            ))?;
            let mut rows = stmt.query(params![vector.model, guids, after, before])?;
            let mut scored: Vec<(f32, i64)> = Vec::new();
            while let Some(row) = rows.next()? {
                let embedding = row.get_ref(1)?.as_blob().map_err(rusqlite::Error::from)?;
                if let Some(score) = chunk::dot(vector.values, embedding) {
                    scored.push((score, row.get(0)?));
                }
            }
            scored.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
            scored.truncate(query.limit as usize);
            scored.into_iter().map(|(_, id)| id).collect()
        }
        None => Vec::new(),
    };

    let mut ranks: Vec<(i64, Option<u32>, Option<u32>)> = Vec::new();
    for (rank, id) in (1u32..).zip(&keyword_ids) {
        ranks.push((*id, Some(rank), None));
    }
    for (rank, id) in (1u32..).zip(&vector_ids) {
        match ranks.iter_mut().find(|entry| entry.0 == *id) {
            Some(entry) => entry.2 = Some(rank),
            None => ranks.push((*id, None, Some(rank))),
        }
    }

    let mut load = conn.prepare(
        "SELECT chat_guid, span_start_at, span_end_at, content FROM chunk WHERE id = ?1",
    )?;
    let mut candidates = Vec::with_capacity(ranks.len());
    for (id, keyword_rank, vector_rank) in ranks {
        let row = load
            .query_row([id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .optional()?;
        let Some((chat_guid, span_start_at, span_end_at, content)) = row else {
            continue;
        };
        candidates.push(Candidate {
            id: id.to_string(),
            chat_guid,
            span_start_at: iso_from_unix_ms(span_start_at).unwrap_or_default(),
            span_end_at: iso_from_unix_ms(span_end_at).unwrap_or_default(),
            content: content.chars().take(CANDIDATE_CHARS).collect(),
            keyword_rank,
            vector_rank,
        });
    }

    let mut matched_guids: Vec<&str> = candidates.iter().map(|c| c.chat_guid.as_str()).collect();
    matched_guids.sort_unstable();
    matched_guids.dedup();
    let mut chats = select_chats(
        conn,
        &format!(
            "SELECT {CHAT_COLUMNS} FROM chat c
              WHERE c.guid IN (SELECT value FROM json_each(?1)) {NEWEST_FIRST}"
        ),
        params![serde_json::to_string(&matched_guids)?],
    )?;
    attach_newest_message(conn, &mut chats, Detail::MetadataOnly)?;

    Ok(Retrieved { candidates, chats })
}

/// An FTS5 expression from free text: words are OR-ed so BM25 ranks by how many match,
/// `"quoted phrases"` stay phrases, and `-word` excludes. `None` when nothing is searchable.
fn fts_words(query: &str) -> Option<String> {
    let mut wanted: Vec<String> = Vec::new();
    let mut excluded: Vec<String> = Vec::new();

    let mut rest = query;
    while let Some(open) = rest.find('"') {
        collect_words(&rest[..open], &mut wanted, &mut excluded);
        let after = &rest[open + 1..];
        let close = after.find('"').unwrap_or(after.len());
        let phrase: Vec<String> = words(&after[..close]).collect();
        if !phrase.is_empty() {
            wanted.push(format!("\"{}\"", phrase.join(" ")));
        }
        rest = after.get(close + 1..).unwrap_or("");
    }
    collect_words(rest, &mut wanted, &mut excluded);

    if wanted.is_empty() {
        return None;
    }
    let mut expression = format!("({})", wanted.join(" OR "));
    for word in excluded {
        expression.push_str(" NOT ");
        expression.push_str(&word);
    }
    Some(expression)
}

fn collect_words(text: &str, wanted: &mut Vec<String>, excluded: &mut Vec<String>) {
    for token in text.split_whitespace() {
        let (bucket, token) = match token.strip_prefix('-') {
            Some(negated) => (&mut *excluded, negated),
            None => (&mut *wanted, token),
        };
        bucket.extend(words(token).map(|word| format!("\"{word}\"")));
    }
}

/// Lowercased alphanumeric runs of at least two characters; nothing FTS5 could read as syntax.
fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.chars().count() >= 2)
        .map(str::to_lowercase)
}

/// The chats in `chat_guids` with their activity, without any message text.
pub fn stats(conn: &Connection, chat_guids: &[String]) -> Result<Vec<Chat>, StoreError> {
    let mut chats = chats_by_guid(conn, chat_guids)?;
    attach_newest_message(conn, &mut chats, Detail::MetadataOnly)?;
    Ok(chats)
}

/// A quoted FTS5 string: with the trigram tokenizer it matches as a substring.
fn fts_phrase(query: &str) -> String {
    format!("\"{}\"", query.replace('"', "\"\""))
}

fn like_contains(query: &str) -> String {
    let mut pattern = String::with_capacity(query.len() + 2);
    pattern.push('%');
    for c in query.chars() {
        if matches!(c, '\\' | '%' | '_') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push('%');
    pattern
}

fn select_chats(
    conn: &Connection,
    sql: &str,
    params: &[&dyn rusqlite::ToSql],
) -> Result<Vec<Chat>, StoreError> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(params, |r| {
        Ok((
            Chat {
                chat_guid: r.get(0)?,
                handle: r.get(1)?,
                is_group: r.get(2)?,
                display_name: r.get(3)?,
                group_id: r.get(4)?,
                original_group_id: r.get(5)?,
                contact_name: r.get(6)?,
                participants: Vec::new(),
                participant_count: 1,
                hidden_from_ai: None,
                message_count: r.get(8)?,
                last_message_at: iso_from_unix_ms(r.get(9)?),
                last_from_me: None,
                last_preview: None,
                last_attachments: Vec::new(),
            },
            r.get::<_, String>(7)?,
        ))
    })?;

    let mut chats = Vec::new();
    for row in rows {
        let (mut chat, participants) = row?;
        chat.participants = serde_json::from_str(&participants)?;
        if chat.is_group {
            chat.participant_count = chat.participants.len();
        }
        chats.push(chat);
    }
    Ok(chats)
}

fn attach_newest_message(
    conn: &Connection,
    chats: &mut [Chat],
    detail: Detail,
) -> Result<(), StoreError> {
    let mut stmt = conn.prepare(
        "SELECT is_from_me, body, attachments FROM message
          WHERE chat_guid = ?1 ORDER BY delivered_at DESC, id DESC LIMIT 1",
    )?;
    for chat in chats {
        let newest: Option<(bool, Option<String>, Option<String>)> = stmt
            .query_row([&chat.chat_guid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        let Some((is_from_me, body, attachments)) = newest else {
            continue;
        };
        chat.last_from_me = Some(is_from_me);
        if detail == Detail::WithPreview {
            chat.last_preview = body.map(|body| body.chars().take(PREVIEW_CHARS).collect());
            chat.last_attachments = parse_attachments(attachments.as_deref())?;
        }
    }
    Ok(())
}

fn parse_attachments(json: Option<&str>) -> Result<Vec<Attachment>, StoreError> {
    Ok(json
        .map(serde_json::from_str)
        .transpose()?
        .unwrap_or_default())
}

const MESSAGE_COLUMNS: &str = "m.id, m.guid, m.chat_guid, m.sender_handle, m.is_from_me, m.body, \
     m.attachments, m.delivered_at";

struct StoredMessage {
    id: i64,
    guid: String,
    chat_guid: String,
    sender_handle: Option<String>,
    is_from_me: bool,
    body: Option<String>,
    attachments: Option<String>,
    delivered_at: i64,
}

fn stored_message(r: &Row<'_>) -> rusqlite::Result<StoredMessage> {
    Ok(StoredMessage {
        id: r.get(0)?,
        guid: r.get(1)?,
        chat_guid: r.get(2)?,
        sender_handle: r.get(3)?,
        is_from_me: r.get(4)?,
        body: r.get(5)?,
        attachments: r.get(6)?,
        delivered_at: r.get(7)?,
    })
}

fn to_messages(conn: &Connection, rows: Vec<StoredMessage>) -> Result<Vec<Message>, StoreError> {
    let mut lookup = conn.prepare("SELECT name FROM contact_name WHERE handle_norm = ?1")?;
    let mut names: HashMap<String, Option<String>> = HashMap::new();

    let mut messages = Vec::with_capacity(rows.len());
    for row in rows {
        let sender_name = match row.sender_handle.as_deref().filter(|_| !row.is_from_me) {
            Some(sender) => {
                if let Some(known) = names.get(sender) {
                    known.clone()
                } else {
                    let name: Option<String> = lookup
                        .query_row([handle::normalize(sender)], |r| r.get(0))
                        .optional()?;
                    names.insert(sender.to_owned(), name.clone());
                    name
                }
            }
            None => None,
        };
        messages.push(Message {
            id: row.guid,
            chat_guid: row.chat_guid,
            is_from_me: row.is_from_me,
            sender_handle: row.sender_handle,
            sender_name,
            body: row.body,
            attachments: parse_attachments(row.attachments.as_deref())?,
            delivered_at: iso_from_unix_ms(row.delivered_at).unwrap_or_default(),
        });
    }
    Ok(messages)
}
