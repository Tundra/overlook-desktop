//! The methods the server may call, answered from the local store. Each one
//! validates its params and caps its result, so the server cannot widen a read.
//! `docs/data-flow.md` lists what each method returns.

use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::access::Visible;
use super::limit::TokenBucket;
use super::session::{Handler, ReplyError};
use crate::activity::ActivityEntry;
use crate::chatdb::time::unix_ms_from_iso;
use crate::feeds::{self, FeedHeads};
use crate::rules::Rules;
use crate::store::query::{
    self, Counts, DirectoryQuery, GrepQuery, QueryVector, RetrieveQuery, TimeRange,
};
use crate::store::{chunk, feed};
use crate::store::{Store, StoreError};
use crate::sync::version_lt;

const DIRECTORY_LIMIT: Limit = Limit::new(200, 1000);
const RANGE_LIMIT: Limit = Limit::new(50, 500);
const GREP_LIMIT: Limit = Limit::new(20, 50);
const RETRIEVE_LIMIT: Limit = Limit::new(20, 50);
const FEED_LIMIT: Limit = Limit::new(200, 500);
const RANGE_MAX_CHATS: usize = 50;
const MAX_CHAT_GUIDS: usize = 2000;
const MAX_QUERY_CHARS: usize = 256;
const REQUESTS_PER_MINUTE: u32 = 60;
// Background sync has its own budget, so catching up on a feed cannot starve searches.
const SYNC_PER_MINUTE: u32 = 120;
/// Handshake and keepalive frames; `ping` is answered before it reaches the handler.
const UNLIMITED: &[&str] = &["hello", "ping", "server.info"];

/// Turns a search query into a vector with the model the indexer used.
pub trait QueryEmbedder: Send + Sync {
    fn model(&self) -> &str;
    /// L2-normalized. The error is logged on this Mac and never sent to the server.
    fn embed_query(&self, query: &str) -> Result<Vec<f32>, String>;
}

pub struct StoreHandler {
    store: Arc<Store>,
    app_version: String,
    on_update_required: Box<dyn Fn(bool) + Send + Sync>,
    embedder: Option<Arc<dyn QueryEmbedder>>,
    rules: Box<dyn Fn() -> Rules + Send + Sync>,
    on_access: Box<dyn Fn(ActivityEntry) + Send + Sync>,
    limiter: TokenBucket,
    sync_limiter: TokenBucket,
    cloud_storage: Box<dyn Fn() -> Option<bool> + Send + Sync>,
    on_tracked_hash: Box<dyn Fn(String) + Send + Sync>,
    on_tombstoned: Box<dyn Fn(Vec<String>) + Send + Sync>,
}

impl StoreHandler {
    /// `on_update_required` hears whether the server's required version is newer than this app.
    pub fn new(
        store: Arc<Store>,
        app_version: impl Into<String>,
        on_update_required: impl Fn(bool) + Send + Sync + 'static,
    ) -> Self {
        Self {
            store,
            app_version: app_version.into(),
            on_update_required: Box::new(on_update_required),
            embedder: None,
            rules: Box::new(Rules::default),
            on_access: Box::new(|_| {}),
            limiter: TokenBucket::per_minute(REQUESTS_PER_MINUTE),
            sync_limiter: TokenBucket::per_minute(SYNC_PER_MINUTE),
            cloud_storage: Box::new(|| None),
            on_tracked_hash: Box::new(|_| {}),
            on_tombstoned: Box::new(|_| {}),
        }
    }

    /// Read before every request, so a settings change applies to the next one.
    #[must_use]
    pub fn with_rules(mut self, rules: impl Fn() -> Rules + Send + Sync + 'static) -> Self {
        self.rules = Box::new(rules);
        self
    }

    /// Hears each answered data request.
    #[must_use]
    pub fn with_activity(
        mut self,
        on_access: impl Fn(ActivityEntry) + Send + Sync + 'static,
    ) -> Self {
        self.on_access = Box::new(on_access);
        self
    }

    #[must_use]
    pub fn with_rate_limit(mut self, limiter: TokenBucket) -> Self {
        self.limiter = limiter;
        self
    }

    #[must_use]
    pub fn with_sync_rate_limit(mut self, limiter: TokenBucket) -> Self {
        self.sync_limiter = limiter;
        self
    }

    /// Hears the server's tracked-set hash from `server.info`. Must return promptly.
    #[must_use]
    pub fn with_tracked_hash(mut self, on_hash: impl Fn(String) + Send + Sync + 'static) -> Self {
        self.on_tracked_hash = Box::new(on_hash);
        self
    }

    /// Hears the stats keys a feed reconcile turned into tombstones.
    #[must_use]
    pub fn with_tombstoned(
        mut self,
        on_tombstoned: impl Fn(Vec<String>) + Send + Sync + 'static,
    ) -> Self {
        self.on_tombstoned = Box::new(on_tombstoned);
        self
    }

    /// Read at each `hello`, so the server knows whether to keep a cloud copy.
    #[must_use]
    pub fn with_cloud_storage(
        mut self,
        enabled: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Self {
        self.cloud_storage = Box::new(move || Some(enabled()));
        self
    }

    /// Without one, `retrieve` answers from the keyword leg alone.
    #[must_use]
    pub fn with_embedder(mut self, embedder: Arc<dyn QueryEmbedder>) -> Self {
        self.embedder = Some(embedder);
        self
    }

    fn server_info(&self, params: Value) -> Result<Value, ReplyError> {
        let params: ServerInfoParams = parse(params)?;
        (self.on_update_required)(version_lt(&self.app_version, &params.required_version));
        if let Some(hash) = params.tracked_hash {
            (self.on_tracked_hash)(hash);
        }
        Ok(json!({}))
    }

    fn directory_list(&self, params: Value) -> Result<Value, ReplyError> {
        let params: DirectoryListParams = parse(params)?;
        check_query(params.query.as_deref())?;
        check_len("chatGuids", params.chat_guids.as_deref(), MAX_CHAT_GUIDS)?;
        let limit = DIRECTORY_LIMIT.resolve(params.limit)?;
        self.read_visible(|conn, visible| {
            let chat_guids = visible.narrow(params.chat_guids.as_deref());
            let query = DirectoryQuery {
                query: params.query.as_deref(),
                chat_guids: chat_guids.as_deref(),
                is_group: None,
                limit,
                offset: params.offset.unwrap_or(0),
            };
            query::directory_list(conn, &query)
        })
    }

    fn messages_range(&self, params: Value) -> Result<Value, ReplyError> {
        let params: MessagesRangeParams = parse(params)?;
        if params.chat_guids.is_empty() || params.chat_guids.len() > RANGE_MAX_CHATS {
            return Err(ReplyError::invalid_params(format!(
                "chatGuids must have 1 to {RANGE_MAX_CHATS} entries"
            )));
        }
        let range = time_range(params.after.as_deref(), params.before.as_deref())?;
        let limit = RANGE_LIMIT.resolve(params.limit)?;
        self.read_visible(|conn, visible| {
            let chat_guids = visible.retain(&params.chat_guids);
            let messages = query::messages_range(conn, &chat_guids, range, limit)?;
            Ok(json!({ "messages": messages }))
        })
    }

    fn grep(&self, params: Value) -> Result<Value, ReplyError> {
        let params: GrepParams = parse(params)?;
        if params.query.trim().is_empty() {
            return Err(ReplyError::invalid_params("query must not be empty"));
        }
        check_query(Some(&params.query))?;
        check_len("chatGuids", params.chat_guids.as_deref(), MAX_CHAT_GUIDS)?;
        let range = time_range(params.after.as_deref(), params.before.as_deref())?;
        let limit = GREP_LIMIT.resolve(params.limit)?;
        self.read_visible(|conn, visible| {
            let chat_guids = visible.narrow(params.chat_guids.as_deref());
            let query = GrepQuery {
                query: &params.query,
                chat_guids: chat_guids.as_deref(),
                range,
                limit,
            };
            query::grep(conn, &query)
        })
    }

    fn retrieve(&self, params: Value) -> Result<Value, ReplyError> {
        let params: RetrieveParams = parse(params)?;
        if params.query.trim().is_empty() {
            return Err(ReplyError::invalid_params("query must not be empty"));
        }
        check_query(Some(&params.query))?;
        check_len("chatGuids", params.chat_guids.as_deref(), MAX_CHAT_GUIDS)?;
        let range = time_range(params.after.as_deref(), params.before.as_deref())?;
        let limit = RETRIEVE_LIMIT.resolve(params.limit)?;

        let embedded = self.embedder.as_deref().and_then(|embedder| {
            match embedder.embed_query(&params.query) {
                Ok(values) => Some((embedder.model(), values)),
                Err(error) => {
                    eprintln!("device link: query embedding failed: {error}");
                    None
                }
            }
        });
        self.read_visible(|conn, visible| {
            let chat_guids = visible.narrow(params.chat_guids.as_deref());
            let query = RetrieveQuery {
                query: &params.query,
                vector: embedded
                    .as_ref()
                    .map(|(model, values)| QueryVector { model, values }),
                chat_guids: chat_guids.as_deref(),
                range,
                limit,
            };
            let retrieved = query::retrieve(conn, &query)?;
            let progress = chunk::progress(conn)?;
            let vector = if embedded.is_none() {
                "unavailable"
            } else if progress.embedded < progress.chunks {
                "indexing"
            } else {
                "ok"
            };
            Ok(json!({
                "candidates": retrieved.candidates,
                "chats": retrieved.chats,
                "vector": vector,
            }))
        })
    }

    fn feed_changes(&self, params: Value) -> Result<Value, ReplyError> {
        let params: FeedChangesParams = parse(params)?;
        if !feeds::is_known(&params.feed) {
            return Err(ReplyError::invalid_params(format!(
                "unknown feed {}",
                params.feed
            )));
        }
        if params.since < 0 {
            return Err(ReplyError::invalid_params("since must not be negative"));
        }
        let limit = FEED_LIMIT.resolve(params.limit)?;
        self.read(|conn| feed::changes(conn, &params.feed, params.since, limit))
    }

    fn read_visible<T: Serialize>(
        &self,
        query: impl FnOnce(&rusqlite::Connection, &Visible) -> Result<T, StoreError>,
    ) -> Result<Value, ReplyError> {
        let rules = (self.rules)();
        self.read(|conn| query(conn, &rules.visible(conn)?))
    }

    fn read<T: Serialize>(
        &self,
        query: impl FnOnce(&rusqlite::Connection) -> Result<T, StoreError>,
    ) -> Result<Value, ReplyError> {
        self.store
            .read(query)
            .and_then(|result| Ok(serde_json::to_value(result)?))
            .map_err(|error| {
                // The detail stays on this Mac; it could quote stored text.
                eprintln!("device link: {error}");
                ReplyError::internal("the local store could not answer")
            })
    }
}

impl Handler for StoreHandler {
    fn index(&self) -> Option<Counts> {
        self.store.read(query::counts).ok()
    }

    fn cloud_storage(&self) -> Option<bool> {
        (self.cloud_storage)()
    }

    fn reconcile_feeds(&self) {
        match feeds::reconcile(&self.store, &(self.rules)()) {
            Ok(reconciled) => (self.on_tombstoned)(reconciled.tombstoned),
            Err(error) => eprintln!("device feeds: {error}"),
        }
    }

    fn feeds(&self) -> Option<FeedHeads> {
        feeds::heads(&self.store)
            .map_err(|error| eprintln!("device feeds: {error}"))
            .ok()
    }

    fn call(&self, method: &str, params: Value) -> Result<Value, ReplyError> {
        let limiter = if method == "feed.changes" {
            &self.sync_limiter
        } else {
            &self.limiter
        };
        if !UNLIMITED.contains(&method) && !limiter.try_take() {
            return Err(ReplyError::rate_limited());
        }
        let query = params
            .get("query")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let (result, items) = match method {
            "server.info" => return self.server_info(params),
            "directory.list" => (self.directory_list(params)?, "chats"),
            "messages.range" => (self.messages_range(params)?, "messages"),
            "grep" => (self.grep(params)?, "matches"),
            "retrieve" => (self.retrieve(params)?, "candidates"),
            // background sync of metadata for added people, not a read of messages
            "feed.changes" => return self.feed_changes(params),
            _ => return Err(ReplyError::unknown_method(method)),
        };
        let count = result[items].as_array().map_or(0, Vec::len);
        (self.on_access)(ActivityEntry::now(method, query, count));
        Ok(result)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerInfoParams {
    required_version: String,
    tracked_hash: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DirectoryListParams {
    query: Option<String>,
    chat_guids: Option<Vec<String>>,
    limit: Option<u32>,
    offset: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MessagesRangeParams {
    chat_guids: Vec<String>,
    after: Option<String>,
    before: Option<String>,
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GrepParams {
    query: String,
    chat_guids: Option<Vec<String>>,
    after: Option<String>,
    before: Option<String>,
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RetrieveParams {
    query: String,
    chat_guids: Option<Vec<String>>,
    after: Option<String>,
    before: Option<String>,
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FeedChangesParams {
    feed: String,
    since: i64,
    limit: Option<u32>,
}

#[derive(Clone, Copy)]
struct Limit {
    default: u32,
    max: u32,
}

impl Limit {
    const fn new(default: u32, max: u32) -> Self {
        Self { default, max }
    }

    /// Over the max is clamped rather than refused, so an eager caller still gets a page.
    fn resolve(self, requested: Option<u32>) -> Result<u32, ReplyError> {
        match requested {
            Some(0) => Err(ReplyError::invalid_params("limit must be at least 1")),
            Some(limit) => Ok(limit.min(self.max)),
            None => Ok(self.default),
        }
    }
}

fn parse<T: DeserializeOwned>(params: Value) -> Result<T, ReplyError> {
    let params = if params.is_null() { json!({}) } else { params };
    serde_json::from_value(params).map_err(|error| ReplyError::invalid_params(error.to_string()))
}

fn check_len<T>(field: &str, list: Option<&[T]>, max: usize) -> Result<(), ReplyError> {
    match list {
        Some(list) if list.len() > max => Err(ReplyError::invalid_params(format!(
            "{field} must have at most {max} entries"
        ))),
        _ => Ok(()),
    }
}

fn check_query(query: Option<&str>) -> Result<(), ReplyError> {
    let Some(query) = query else {
        return Ok(());
    };
    if query.chars().count() > MAX_QUERY_CHARS {
        return Err(ReplyError::invalid_params(format!(
            "query must be at most {MAX_QUERY_CHARS} characters"
        )));
    }
    if query.contains('\0') {
        return Err(ReplyError::invalid_params("query must not contain NUL"));
    }
    Ok(())
}

fn time_range(after: Option<&str>, before: Option<&str>) -> Result<TimeRange, ReplyError> {
    let parse = |field: &str, value: Option<&str>| {
        value
            .map(|iso| {
                unix_ms_from_iso(iso).ok_or_else(|| {
                    ReplyError::invalid_params(format!("{field} must be an ISO 8601 timestamp"))
                })
            })
            .transpose()
    };
    Ok(TimeRange {
        after: parse("after", after)?,
        before: parse("before", before)?,
    })
}
