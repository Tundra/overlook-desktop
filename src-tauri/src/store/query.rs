//! Read-only queries behind the device link methods. The result types are the
//! link's wire shapes; callers validate and cap params.

use std::collections::{BTreeSet, HashMap};

use diesel::prelude::*;
use diesel::sql_types::{BigInt, Nullable, Text};
use diesel::sqlite::{Sqlite, SqliteConnection};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::chunk::{self, IndexProgress};
use super::ingest::NAME;
use super::schema::{
    contact_name, conversation, conversation_message, conversation_participant, embedding_chunk,
};
use super::sql::{instr, is_in};
use super::StoreError;
use crate::addressbook::Names;
use crate::chatdb::handle;
use crate::chatdb::time::iso_from_unix_ms;
use crate::sources::imessage::{
    ATTACHMENTS, CHANNEL, CHAT_IDENTIFIER, GROUP_ID, ORIGINAL_GROUP_ID,
};
use crate::sources::SenderType;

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

/// A chunk one or both legs ranked. Ranks start at 1.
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

pub fn counts(conn: &mut SqliteConnection) -> Result<Counts, StoreError> {
    let IndexProgress { chunks, embedded } = chunk::progress(conn)?;
    let conversations = conversation::table.filter(conversation::channel.eq(CHANNEL));
    Ok(Counts {
        chats: conversations.count().get_result(conn)?,
        messages: conversation_message::table
            .filter(
                conversation_message::conversation_id
                    .eq_any(conversations.select(conversation::id)),
            )
            .count()
            .get_result(conn)?,
        chunks,
        embedded,
    })
}

/// From every source.
pub fn message_count(conn: &mut SqliteConnection) -> Result<i64, StoreError> {
    Ok(conversation_message::table.count().get_result(conn)?)
}

type Chats<'a> = conversation::BoxedQuery<'a, Sqlite>;

/// The link and the feeds speak of iMessage chats only.
fn imessage_chats<'a>() -> Chats<'a> {
    conversation::table
        .filter(conversation::channel.eq(CHANNEL))
        .into_boxed()
}

fn with_guids<'a>(guids: &[impl Serialize]) -> Result<Chats<'a>, StoreError> {
    Ok(imessage_chats().filter(is_in("conversation.external_conversation_id", guids)?))
}

fn newest_first(chats: Chats<'_>) -> Chats<'_> {
    chats.order((
        conversation::last_activity_at.desc(),
        conversation::id.desc(),
    ))
}

pub fn directory_list(
    conn: &mut SqliteConnection,
    query: &DirectoryQuery<'_>,
) -> Result<DirectoryPage, StoreError> {
    let needle = query.query.filter(|q| !q.is_empty()).map(str::to_lowercase);
    let matching = || -> Result<Chats<'_>, StoreError> {
        let mut chats = match query.chat_guids {
            Some(guids) => with_guids(guids)?,
            None => imessage_chats(),
        };
        if let Some(needle) = &needle {
            chats = chats.filter(instr(conversation::search_text, needle).gt(0));
        }
        if let Some(is_group) = query.is_group {
            chats = chats.filter(conversation::is_group.eq(is_group));
        }
        Ok(chats)
    };

    let total = matching()?.count().get_result(conn)?;
    let page = newest_first(matching()?)
        .limit(query.limit.into())
        .offset(query.offset.into());
    let mut chats = load_chats(conn, page)?;
    attach_newest_message(conn, &mut chats, Detail::WithPreview)?;
    Ok(DirectoryPage { chats, total })
}

/// Every chat, without its newest message.
pub fn all_chats(conn: &mut SqliteConnection) -> Result<Vec<Chat>, StoreError> {
    load_chats(conn, imessage_chats().order(conversation::id))
}

/// The stored chats among `chat_guids`, without their newest message. Unknown guids are skipped.
pub fn chats_by_guid(
    conn: &mut SqliteConnection,
    chat_guids: &[String],
) -> Result<Vec<Chat>, StoreError> {
    load_chats(conn, with_guids(chat_guids)?.order(conversation::id))
}

/// Chronological. With `after` the oldest matches, otherwise the newest.
pub fn messages_range(
    conn: &mut SqliteConnection,
    chat_guids: &[String],
    range: TimeRange,
    limit: u32,
) -> Result<Vec<Message>, StoreError> {
    let oldest_first = range.after.is_some();
    let (after, before) = range.bounds();
    let ids: Vec<i64> = with_guids(chat_guids)?
        .select(conversation::id)
        .load(conn)?;

    // One indexed, already-ordered read per chat; a single IN query would sort each chat's whole history.
    let mut rows: Vec<StoredMessage> = Vec::new();
    for id in ids {
        let messages = conversation_message::table
            .inner_join(conversation::table)
            .filter(conversation_message::conversation_id.eq(id))
            .filter(conversation_message::delivered_at.ge(after))
            .filter(conversation_message::delivered_at.le(before))
            .select(StoredMessage::as_select())
            .limit(limit.into());
        let page = if oldest_first {
            messages
                .order((conversation_message::delivered_at, conversation_message::id))
                .load(conn)?
        } else {
            messages
                .order((
                    conversation_message::delivered_at.desc(),
                    conversation_message::id.desc(),
                ))
                .load(conn)?
        };
        rows.extend(page);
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

/// Binds the chat filter as `?2`. The `+` keeps SQLite from starting at the chats and sorting.
fn in_chats(conversation_id: &str) -> String {
    format!(
        "+{conversation_id} IN (
            SELECT id FROM conversation
             WHERE channel = '{CHANNEL}'
               AND (?2 IS NULL OR external_conversation_id IN (SELECT value FROM json_each(?2))))"
    )
}

/// Case-insensitive substring over message bodies, newest first.
pub fn grep(conn: &mut SqliteConnection, query: &GrepQuery<'_>) -> Result<GrepResult, StoreError> {
    let guids = query.chat_guids.map(serde_json::to_string).transpose()?;
    let (after, before) = query.range.bounds();

    let (source, pattern) = if query.query.chars().count() >= TRIGRAM_MIN_CHARS {
        (
            // CROSS JOIN pins the index as the outer loop.
            "conversation_message_trigram f
               CROSS JOIN conversation_message ON conversation_message.id = f.rowid
               JOIN conversation ON conversation.id = conversation_message.conversation_id
              WHERE f.body MATCH ?1",
            fts_phrase(query.query),
        )
    } else {
        (
            "conversation_message
               CROSS JOIN conversation ON conversation.id = conversation_message.conversation_id
              WHERE conversation_message.body LIKE ?1 ESCAPE '\\'",
            like_contains(query.query),
        )
    };
    let rows: Vec<StoredMessage> = diesel::sql_query(format!(
        "SELECT conversation_message.id, external_conversation_id, external_message_id,
                sender_type, sender_external_id, conversation_message.body,
                conversation_message.metadata, delivered_at
           FROM {source}
            AND {}
            AND delivered_at >= ?3 AND delivered_at <= ?4
          ORDER BY delivered_at DESC, conversation_message.id DESC LIMIT ?5",
        in_chats("conversation_message.conversation_id")
    ))
    .bind::<Text, _>(pattern)
    .bind::<Nullable<Text>, _>(guids)
    .bind::<BigInt, _>(after)
    .bind::<BigInt, _>(before)
    .bind::<BigInt, _>(i64::from(query.limit))
    .load(conn)?;

    let chats = matched_chats(
        conn,
        rows.iter().map(|row| row.external_conversation_id.as_str()),
    )?;
    Ok(GrepResult {
        matches: to_messages(conn, rows)?,
        chats,
    })
}

/// The chats of some search results, newest first, without any message text.
fn matched_chats<'a>(
    conn: &mut SqliteConnection,
    guids: impl Iterator<Item = &'a str>,
) -> Result<Vec<Chat>, StoreError> {
    let mut guids: Vec<&str> = guids.collect();
    guids.sort_unstable();
    guids.dedup();
    let mut chats = load_chats(conn, newest_first(with_guids(&guids)?))?;
    attach_newest_message(conn, &mut chats, Detail::MetadataOnly)?;
    Ok(chats)
}

#[derive(QueryableByName)]
struct RankedChunk {
    #[diesel(sql_type = BigInt)]
    id: i64,
}

/// Primitive retrieval for hybrid search: the BM25 leg, and the vector leg when a query vector
/// is given. Each leg returns its own top `limit`.
pub fn retrieve(
    conn: &mut SqliteConnection,
    query: &RetrieveQuery<'_>,
) -> Result<Retrieved, StoreError> {
    let keyword_ids = match fts_words(query.query) {
        Some(expression) => keyword_leg(conn, query, expression)?,
        None => Vec::new(),
    };
    let vector_ids = match query.vector {
        Some(vector) => vector_leg(conn, query, vector)?,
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

    let mut candidates = Vec::with_capacity(ranks.len());
    for (id, keyword_rank, vector_rank) in ranks {
        let row: Option<(String, i64, i64, String)> = embedding_chunk::table
            .inner_join(conversation::table)
            .filter(embedding_chunk::id.eq(id))
            .select((
                conversation::external_conversation_id,
                embedding_chunk::span_start_at,
                embedding_chunk::span_end_at,
                embedding_chunk::content,
            ))
            .first(conn)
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

    let chats = matched_chats(conn, candidates.iter().map(|c| c.chat_guid.as_str()))?;
    Ok(Retrieved { candidates, chats })
}

fn keyword_leg(
    conn: &mut SqliteConnection,
    query: &RetrieveQuery<'_>,
    expression: String,
) -> Result<Vec<i64>, StoreError> {
    let guids = query.chat_guids.map(serde_json::to_string).transpose()?;
    let (after, before) = query.range.bounds();
    let ranked: Vec<RankedChunk> = diesel::sql_query(format!(
        "SELECT c.id FROM embedding_chunk_words f CROSS JOIN embedding_chunk c ON c.id = f.rowid
          WHERE f.content MATCH ?1
            AND {}
            AND c.span_end_at >= ?3 AND c.span_end_at <= ?4
          ORDER BY f.rank LIMIT ?5",
        in_chats("c.source_id")
    ))
    .bind::<Text, _>(expression)
    .bind::<Nullable<Text>, _>(guids)
    .bind::<BigInt, _>(after)
    .bind::<BigInt, _>(before)
    .bind::<BigInt, _>(i64::from(query.limit))
    .load(conn)?;
    Ok(ranked.into_iter().map(|chunk| chunk.id).collect())
}

fn vector_leg(
    conn: &mut SqliteConnection,
    query: &RetrieveQuery<'_>,
    vector: QueryVector<'_>,
) -> Result<Vec<i64>, StoreError> {
    let (after, before) = query.range.bounds();
    let chats = match query.chat_guids {
        Some(guids) => with_guids(guids)?,
        None => imessage_chats(),
    };
    let chunks = embedding_chunk::table
        .filter(embedding_chunk::embedding.is_not_null())
        .filter(embedding_chunk::model.eq(vector.model))
        .filter(embedding_chunk::source_id.eq_any(chats.select(conversation::id)))
        .filter(embedding_chunk::span_end_at.ge(after))
        .filter(embedding_chunk::span_end_at.le(before))
        .select((
            embedding_chunk::id,
            embedding_chunk::embedding.assume_not_null(),
        ));
    let mut scored: Vec<(f32, i64)> = Vec::new();
    for row in chunks.load_iter::<(i64, Vec<u8>), _>(conn)? {
        let (id, embedding) = row?;
        if let Some(score) = chunk::dot(vector.values, &embedding) {
            scored.push((score, id));
        }
    }
    scored.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
    scored.truncate(query.limit as usize);
    Ok(scored.into_iter().map(|(_, id)| id).collect())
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
pub fn stats(conn: &mut SqliteConnection, chat_guids: &[String]) -> Result<Vec<Chat>, StoreError> {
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

#[derive(Queryable, Selectable)]
#[diesel(table_name = conversation)]
struct StoredChat {
    id: i64,
    external_conversation_id: String,
    is_group: bool,
    message_count: i64,
    participant_count: i64,
    last_activity_at: i64,
    metadata: String,
}

fn load_chats(conn: &mut SqliteConnection, chats: Chats<'_>) -> Result<Vec<Chat>, StoreError> {
    let rows: Vec<StoredChat> = chats.select(StoredChat::as_select()).load(conn)?;
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let mut participants: HashMap<i64, Vec<Participant>> = HashMap::new();
    let people: Vec<(i64, String, Option<String>)> = conversation_participant::table
        .filter(is_in("conversation_participant.conversation_id", &ids)?)
        .order((
            conversation_participant::conversation_id,
            conversation_participant::position,
        ))
        .select((
            conversation_participant::conversation_id,
            conversation_participant::value,
            conversation_participant::name,
        ))
        .load(conn)?;
    for (id, handle, contact_name) in people {
        participants.entry(id).or_default().push(Participant {
            handle,
            contact_name,
        });
    }
    rows.into_iter()
        .map(|row| {
            let people = participants.remove(&row.id).unwrap_or_default();
            to_chat(row, people)
        })
        .collect()
}

fn to_chat(row: StoredChat, mut people: Vec<Participant>) -> Result<Chat, StoreError> {
    let mut metadata: Map<String, Value> = serde_json::from_str(&row.metadata)?;
    let mut text = |key: &str| match metadata.remove(key) {
        Some(Value::String(text)) => Some(text),
        _ => None,
    };
    let contact_name = if row.is_group {
        None
    } else {
        std::mem::take(&mut people)
            .into_iter()
            .next()
            .and_then(|person| person.contact_name)
    };
    Ok(Chat {
        chat_guid: row.external_conversation_id,
        handle: text(CHAT_IDENTIFIER).unwrap_or_default(),
        is_group: row.is_group,
        display_name: text(NAME),
        group_id: text(GROUP_ID),
        original_group_id: text(ORIGINAL_GROUP_ID),
        participants: people,
        participant_count: usize::try_from(row.participant_count).unwrap_or_default(),
        hidden_from_ai: None,
        contact_name,
        last_message_at: iso_from_unix_ms(row.last_activity_at),
        message_count: row.message_count,
        last_from_me: None,
        last_preview: None,
        last_attachments: Vec::new(),
    })
}

/// The name in a conversation's `metadata`.
pub(super) fn conversation_name(metadata: &str) -> Result<Option<String>, StoreError> {
    let mut metadata: Map<String, Value> = serde_json::from_str(metadata)?;
    Ok(match metadata.remove(NAME) {
        Some(Value::String(name)) => Some(name),
        _ => None,
    })
}

fn attach_newest_message(
    conn: &mut SqliteConnection,
    chats: &mut [Chat],
    detail: Detail,
) -> Result<(), StoreError> {
    type Newest = (String, Option<String>, Option<String>);
    for chat in chats {
        let id = conversation::table
            .filter(conversation::channel.eq(CHANNEL))
            .filter(conversation::external_conversation_id.eq(&chat.chat_guid))
            .select(conversation::id)
            .single_value();
        let newest: Option<Newest> = conversation_message::table
            .filter(conversation_message::conversation_id.nullable().eq(id))
            .order((
                conversation_message::delivered_at.desc(),
                conversation_message::id.desc(),
            ))
            .select((
                conversation_message::sender_type,
                conversation_message::body,
                conversation_message::metadata,
            ))
            .first(conn)
            .optional()?;
        let Some((sender_type, body, metadata)) = newest else {
            continue;
        };
        chat.last_from_me = Some(sender_type == SenderType::Me.as_str());
        if detail == Detail::WithPreview {
            chat.last_preview = body.map(|body| body.chars().take(PREVIEW_CHARS).collect());
            chat.last_attachments = attachments(metadata.as_deref())?;
        }
    }
    Ok(())
}

fn attachments(metadata: Option<&str>) -> Result<Vec<Attachment>, StoreError> {
    let Some(metadata) = metadata else {
        return Ok(Vec::new());
    };
    let mut metadata: Map<String, Value> = serde_json::from_str(metadata)?;
    Ok(metadata
        .remove(ATTACHMENTS)
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default())
}

#[derive(Queryable, Selectable, QueryableByName)]
#[diesel(table_name = conversation_message)]
struct StoredMessage {
    id: i64,
    #[diesel(select_expression = conversation::external_conversation_id)]
    #[diesel(sql_type = Text)]
    external_conversation_id: String,
    external_message_id: String,
    sender_type: String,
    sender_external_id: Option<String>,
    body: Option<String>,
    metadata: Option<String>,
    delivered_at: i64,
}

fn to_messages(
    conn: &mut SqliteConnection,
    rows: Vec<StoredMessage>,
) -> Result<Vec<Message>, StoreError> {
    let senders: BTreeSet<String> = rows
        .iter()
        .filter_map(|row| row.sender_external_id.as_deref())
        .map(handle::normalize)
        .collect();
    let senders: Vec<String> = senders.into_iter().collect();
    let names: Names = contact_name::table
        .filter(is_in("contact_name.value_norm", &senders)?)
        .select((contact_name::value_norm, contact_name::name))
        .load(conn)?
        .into_iter()
        .collect();
    rows.into_iter()
        .map(|row| {
            let is_from_me = row.sender_type == SenderType::Me.as_str();
            let sender_name = row
                .sender_external_id
                .as_deref()
                .filter(|_| !is_from_me)
                .and_then(|sender| names.get(&handle::normalize(sender)).cloned());
            Ok(Message {
                id: row.external_message_id,
                chat_guid: row.external_conversation_id,
                is_from_me,
                sender_handle: row.sender_external_id,
                sender_name,
                body: row.body,
                attachments: attachments(row.metadata.as_deref())?,
                delivered_at: iso_from_unix_ms(row.delivered_at).unwrap_or_default(),
            })
        })
        .collect()
}
