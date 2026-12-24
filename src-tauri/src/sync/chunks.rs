//! The cloud copy's search index: per chat, the server gets the key list, answers which keys it
//! needs, and gets those chunks. See `docs/data-flow.md`.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use super::api::{
    ChunkChatResult, ChunkManifestDto, ChunkManifestRequest, ChunkSyncError, ChunkSyncResponse,
    ChunkUploadRequest, CrmClient, UploadedChunkDto,
};
use super::{upload_set, version_lt};
use crate::chatdb::time::iso_from_unix_ms;
use crate::embed::{DIMENSIONS, MODEL_ID};
use crate::rules::ChatFacts;
use crate::state::{forget_chunk_acks, StateStore};
use crate::store::chunk::{self, KeyedChunk, ManifestEntry};
use crate::store::Store;
use crate::sync::pairing::APP_VERSION;

/// These stay below the limits the server enforces on one request.
const MANIFEST_KEYS: usize = 20_000;
const MANIFEST_CHATS: usize = 100;
const UPLOAD_CHUNKS: usize = 50;
const UPLOAD_BYTES: usize = 1_000_000;
/// A vector as JSON is at most this many bytes per number.
const VECTOR_VALUE_BYTES: usize = 16;
/// A chat the server refused waits this long unless its chunks change.
const REFUSED_RETRY: Duration = Duration::from_secs(5 * 60);

pub trait ChunkServer {
    fn manifest(&self, request: &ChunkManifestRequest)
        -> Result<ChunkSyncResponse, ChunkSyncError>;
    fn upload(&self, request: &ChunkUploadRequest) -> Result<ChunkSyncResponse, ChunkSyncError>;
}

/// [`CrmClient`] with the device token it sends.
pub struct Client<'a> {
    pub client: &'a CrmClient,
    pub token: &'a str,
}

impl ChunkServer for Client<'_> {
    fn manifest(
        &self,
        request: &ChunkManifestRequest,
    ) -> Result<ChunkSyncResponse, ChunkSyncError> {
        self.client.chunk_manifest(self.token, request)
    }

    fn upload(&self, request: &ChunkUploadRequest) -> Result<ChunkSyncResponse, ChunkSyncError> {
        self.client.chunk_upload(self.token, request)
    }
}

/// What a pass remembers between ticks, in memory only.
#[derive(Debug, Default)]
pub struct ChunkCache {
    revision: Option<i64>,
    fingerprints: HashMap<String, String>,
    /// chat -> the fingerprint the server refused and when to ask again.
    refused: HashMap<String, (String, Instant)>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChunkPass {
    pub manifests_sent: usize,
    pub chunks_sent: usize,
    /// `Some` once the server answered: whether it wants a newer app.
    pub update_required: Option<bool>,
}

/// Changes with any key or vector of the chat, and with the model the vectors are judged by.
pub fn fingerprint(entries: &[ManifestEntry]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(MODEL_ID.as_bytes());
    for entry in entries {
        hasher.update([0]);
        hasher.update(entry.key.as_bytes());
        hasher.update([u8::from(entry.embedded)]);
    }
    format!("{:x}", hasher.finalize())
}

/// One pass over every chat the cloud copy includes under `facts`. Blocking.
pub fn sync(
    server: &dyn ChunkServer,
    store: &Store,
    state: &StateStore,
    facts: &[ChatFacts],
    cache: &mut ChunkCache,
    now: Instant,
) -> Result<ChunkPass, ChunkSyncError> {
    let start = state.get();
    let mut pass = ChunkPass::default();
    if !start.cloud_storage {
        return Ok(pass);
    }
    let generation = start.chunk_acks_generation;
    let uploads = upload_set(&start, facts);
    if start.chunk_acks.keys().any(|chat| !uploads.contains(chat)) {
        state.update(|s| s.chunk_acks.retain(|chat, _| uploads.contains(chat)));
    }

    refresh_fingerprints(store, cache)?;
    let empty = fingerprint(&[]);
    let mut due: Vec<&String> = uploads
        .iter()
        .filter(|chat| {
            let current = cache.fingerprints.get(*chat).unwrap_or(&empty);
            start.chunk_acks.get(*chat) != Some(current)
                && !cache
                    .refused
                    .get(*chat)
                    .is_some_and(|(refused, until)| refused == current && now < *until)
        })
        .collect();
    if due.is_empty() {
        return Ok(pass);
    }
    due.sort();

    let mut batch: Vec<(ChunkManifestDto, String)> = Vec::new();
    let mut batch_keys = 0;
    for chat in due {
        let entries = local(store.read(|conn| chunk::manifest(conn, chat, MODEL_ID)))?;
        if entries.len() > MANIFEST_KEYS {
            eprintln!("cloud copy: {chat} has too many chunks to send");
            cache
                .refused
                .insert(chat.clone(), (fingerprint(&entries), now + REFUSED_RETRY));
            continue;
        }
        if !batch.is_empty()
            && (batch.len() == MANIFEST_CHATS || batch_keys + entries.len() > MANIFEST_KEYS)
        {
            send_manifests(
                server, store, state, facts, cache, now, generation, &mut pass, &batch,
            )?;
            batch.clear();
            batch_keys = 0;
        }
        batch_keys += entries.len();
        let fingerprint = fingerprint(&entries);
        batch.push((
            ChunkManifestDto {
                chat_guid: chat.clone(),
                entries: entries.into_iter().map(|e| (e.key, e.embedded)).collect(),
            },
            fingerprint,
        ));
    }
    if !batch.is_empty() {
        send_manifests(
            server, store, state, facts, cache, now, generation, &mut pass, &batch,
        )?;
    }
    Ok(pass)
}

fn local<T>(result: Result<T, crate::store::StoreError>) -> Result<T, ChunkSyncError> {
    result.map_err(|e| ChunkSyncError::Failed(e.to_string()))
}

/// The revision is read before the manifests, so a change in between only makes the next pass look again.
fn refresh_fingerprints(store: &Store, cache: &mut ChunkCache) -> Result<(), ChunkSyncError> {
    let revision = local(store.read(chunk::revision))?;
    if cache.revision == Some(revision) {
        return Ok(());
    }
    let manifests = local(store.read(|conn| chunk::manifests(conn, MODEL_ID)))?;
    cache.fingerprints = manifests
        .into_iter()
        .map(|(chat, entries)| {
            let fingerprint = fingerprint(&entries);
            (chat, fingerprint)
        })
        .collect();
    cache.revision = Some(revision);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn send_manifests(
    server: &dyn ChunkServer,
    store: &Store,
    state: &StateStore,
    facts: &[ChatFacts],
    cache: &mut ChunkCache,
    now: Instant,
    generation: u64,
    pass: &mut ChunkPass,
    batch: &[(ChunkManifestDto, String)],
) -> Result<(), ChunkSyncError> {
    let current = state.get();
    if !current.cloud_storage {
        return Ok(());
    }
    // judged per request: the last response may have changed who is added
    let uploads = upload_set(&current, facts);
    let manifests: Vec<ChunkManifestDto> = batch
        .iter()
        .filter(|(manifest, _)| uploads.contains(&manifest.chat_guid))
        .map(|(manifest, _)| manifest.clone())
        .collect();
    if manifests.is_empty() {
        return Ok(());
    }
    let response = call(state, || {
        server.manifest(&ChunkManifestRequest {
            app_version: APP_VERSION.into(),
            model: MODEL_ID.into(),
            manifests: manifests.clone(),
        })
    })?;
    pass.manifests_sent += manifests.len();
    note_version(pass, &response);

    let fingerprints: HashMap<&str, &str> = batch
        .iter()
        .map(|(manifest, fp)| (manifest.chat_guid.as_str(), fp.as_str()))
        .collect();
    for result in &response.chats {
        let Some(fingerprint) = fingerprints.get(result.chat_guid.as_str()) else {
            continue;
        };
        if !result.is_ok() {
            refuse(cache, result, fingerprint, now);
            continue;
        }
        let complete = result.need.is_empty()
            || upload_chunks(
                server,
                store,
                state,
                facts,
                cache,
                now,
                pass,
                result,
                fingerprint,
            )?;
        if complete {
            save_ack(state, facts, generation, &result.chat_guid, fingerprint);
        } else {
            refuse(cache, result, fingerprint, now);
        }
    }
    Ok(())
}

/// Sends what the server asked for. Returns whether it now holds all of it.
#[allow(clippy::too_many_arguments)]
fn upload_chunks(
    server: &dyn ChunkServer,
    store: &Store,
    state: &StateStore,
    facts: &[ChatFacts],
    cache: &mut ChunkCache,
    now: Instant,
    pass: &mut ChunkPass,
    asked: &ChunkChatResult,
    fingerprint: &str,
) -> Result<bool, ChunkSyncError> {
    let chat = &asked.chat_guid;
    let chunks = local(store.read(|conn| chunk::keyed_chunks(conn, chat, &asked.need, MODEL_ID)))?;
    // a chunk rebuilt since the manifest was read is gone; the next pass sends the new manifest
    let mut complete = chunks.len() == asked.need.len();
    let dtos: Vec<UploadedChunkDto> = chunks.into_iter().filter_map(|c| dto(chat, c)).collect();
    let mut stored: HashSet<String> = HashSet::new();

    for page in pages(&dtos) {
        let current = state.get();
        if !current.cloud_storage || !upload_set(&current, facts).contains(chat) {
            return Ok(false);
        }
        let response = call(state, || {
            server.upload(&ChunkUploadRequest {
                app_version: APP_VERSION.into(),
                model: MODEL_ID.into(),
                chunks: page.to_vec(),
            })
        })?;
        pass.chunks_sent += page.len();
        note_version(pass, &response);
        let Some(result) = response.chats.iter().find(|r| &r.chat_guid == chat) else {
            return Ok(false);
        };
        stored.extend(result.stored.iter().cloned());
        if !result.is_ok() {
            refuse(cache, result, fingerprint, now);
            return Ok(false);
        }
    }
    complete &= asked.need.iter().all(|key| stored.contains(key));
    Ok(complete)
}

fn dto(chat: &str, chunk: KeyedChunk) -> Option<UploadedChunkDto> {
    Some(UploadedChunkDto {
        chat_guid: chat.to_owned(),
        key: chunk.key,
        content: chunk.content,
        vector: chunk.embedding.filter(|v| v.len() == DIMENSIONS),
        span_start_at: iso_from_unix_ms(chunk.span_start_at)?,
        span_end_at: iso_from_unix_ms(chunk.span_end_at)?,
        first_message_guid: chunk.first_message_guid,
        last_message_guid: chunk.last_message_guid,
    })
}

/// Pages of at most [`UPLOAD_CHUNKS`] chunks and about [`UPLOAD_BYTES`]; a page holds at least one.
fn pages(chunks: &[UploadedChunkDto]) -> Vec<&[UploadedChunkDto]> {
    let mut pages = Vec::new();
    let mut start = 0;
    let mut bytes = 0;
    for (index, chunk) in chunks.iter().enumerate() {
        let size = chunk.content.len()
            + chunk
                .vector
                .as_ref()
                .map_or(0, |v| v.len() * VECTOR_VALUE_BYTES)
            + 256;
        if index > start && (index - start == UPLOAD_CHUNKS || bytes + size > UPLOAD_BYTES) {
            pages.push(&chunks[start..index]);
            start = index;
            bytes = 0;
        }
        bytes += size;
    }
    if start < chunks.len() {
        pages.push(&chunks[start..]);
    }
    pages
}

/// Not active: the server will keep nothing from this Mac, so nothing it acknowledged stands.
fn call(
    state: &StateStore,
    request: impl FnOnce() -> Result<ChunkSyncResponse, ChunkSyncError>,
) -> Result<ChunkSyncResponse, ChunkSyncError> {
    let result = request();
    if result == Err(ChunkSyncError::NotActiveDevice) {
        state.update(|s| forget_chunk_acks(s, None));
    }
    result
}

fn note_version(pass: &mut ChunkPass, response: &ChunkSyncResponse) {
    if !response.required_version.is_empty() {
        pass.update_required = Some(version_lt(APP_VERSION, &response.required_version));
    }
}

fn refuse(cache: &mut ChunkCache, result: &ChunkChatResult, fingerprint: &str, now: Instant) {
    cache.refused.insert(
        result.chat_guid.clone(),
        (fingerprint.to_owned(), now + REFUSED_RETRY),
    );
}

/// Unless acknowledgements were forgotten since the pass began, or the chat stopped uploading.
fn save_ack(
    state: &StateStore,
    facts: &[ChatFacts],
    generation: u64,
    chat: &str,
    fingerprint: &str,
) {
    state.update(|s| {
        if s.chunk_acks_generation == generation
            && s.cloud_storage
            && upload_set(s, facts).contains(chat)
        {
            s.chunk_acks.insert(chat.to_owned(), fingerprint.to_owned());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(key: &str, embedded: bool) -> ManifestEntry {
        ManifestEntry {
            key: key.into(),
            embedded,
        }
    }

    fn dto_of(size: usize, vector: bool) -> UploadedChunkDto {
        UploadedChunkDto {
            chat_guid: "c".into(),
            key: "k".into(),
            content: "x".repeat(size),
            vector: vector.then(|| vec![0.0; DIMENSIONS]),
            span_start_at: String::new(),
            span_end_at: String::new(),
            first_message_guid: String::new(),
            last_message_guid: String::new(),
        }
    }

    #[test]
    fn a_fingerprint_follows_keys_and_vectors() {
        let base = fingerprint(&[entry("a", false), entry("b", true)]);
        assert_eq!(base, fingerprint(&[entry("a", false), entry("b", true)]));
        assert_ne!(base, fingerprint(&[entry("a", true), entry("b", true)]));
        assert_ne!(base, fingerprint(&[entry("a", false)]));
        assert_ne!(base, fingerprint(&[entry("a", false), entry("c", true)]));
        assert_ne!(fingerprint(&[]), fingerprint(&[entry("", false)]));
    }

    #[test]
    fn pages_respect_the_count_and_the_size() {
        let small: Vec<UploadedChunkDto> = (0..120).map(|_| dto_of(100, true)).collect();
        let sizes: Vec<usize> = pages(&small).iter().map(|p| p.len()).collect();
        assert_eq!(sizes, [50, 50, 20]);

        let large: Vec<UploadedChunkDto> = (0..5).map(|_| dto_of(400_000, false)).collect();
        let sizes: Vec<usize> = pages(&large).iter().map(|p| p.len()).collect();
        assert_eq!(sizes, [2, 2, 1]);

        let huge = [dto_of(2_000_000, false)];
        assert_eq!(
            pages(&huge).len(),
            1,
            "an oversized chunk still goes, alone"
        );
        assert_eq!(pages(&[]).len(), 0);
    }

    #[test]
    fn a_manifest_serializes_entries_as_pairs() {
        let request = ChunkManifestRequest {
            app_version: "0.20.0".into(),
            model: MODEL_ID.into(),
            manifests: vec![ChunkManifestDto {
                chat_guid: "c".into(),
                entries: vec![("k".into(), true)],
            }],
        };
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            serde_json::json!({
                "appVersion": "0.20.0",
                "model": MODEL_ID,
                "manifests": [{ "chatGuid": "c", "entries": [["k", true]] }],
            })
        );
    }
}
