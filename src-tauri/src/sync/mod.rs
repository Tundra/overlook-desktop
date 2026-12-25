//! The background sync loop. While signed in, every pass ingests chat.db into the local store.
//! With cloud storage switched on it then uploads to the server endpoints:
//! heartbeat + message drain + directory fingerprint diff + per-chat backfill.

pub mod access;
pub mod api;
pub mod chunks;
pub mod pairing;

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::Notify;

use crate::addressbook::Names;
use crate::chatdb::sync_queries::{
    last_message_preview, list_chat_messages_after, list_chat_summaries, list_messages_after,
    max_message_row_id, AttachmentMeta, ChatSummary, SyncMessage,
};
use crate::chatdb::time::iso_from_unix_ms;
use crate::chatdb::{self, handle};
use crate::local_data::StoreTurn;
use crate::people::api::Tracked;
use crate::people::replace_tracked;
use crate::rules::{ChatFacts, Rules};
use crate::state::{forget_chunk_acks, AgentState, StateStore, BACKFILL_DONE};
use crate::store::Store;
use crate::sync::access::Pushed;
use crate::sync::api::{
    AccessError, AttachmentDto, ChatParticipantDto, ChunkSyncError, CrmClient, SyncChatDto,
    SyncMessageDto, SyncRequest, SyncResponse,
};
use crate::sync::chunks::ChunkCache;
use crate::{addressbook, feeds, sync::pairing::APP_VERSION};

const SYNC_INTERVAL: Duration = Duration::from_secs(30);
const MESSAGE_BATCH: u32 = 500;
const CHAT_BATCH: usize = 200;

pub const SYNC_STATUS_EVENT: &str = "sync-status";
/// The server's answer changed the cloud copy switch.
const CLOUD_STORAGE_EVENT: &str = "cloud-storage";

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    /// `idle` | `syncing` | `error` | `unpaired`
    pub state: String,
    pub last_sync_at: Option<i64>,
    pub error: Option<String>,
    pub update_required: bool,
    pub revoked: bool,
    /// Why the server has not taken this Mac's access settings.
    pub access_error: Option<String>,
}

#[derive(Default)]
pub struct SyncRuntime {
    pub status: Mutex<SyncStatus>,
    pub wake: Notify,
    access_error: Mutex<Option<AccessError>>,
    chunks: Mutex<ChunkCache>,
    /// The store was replaced, so `chunks` describes the old one.
    chunks_stale: AtomicBool,
}

/// Pushes the access settings if they changed, and shows the outcome. Blocking.
pub fn push_access(app: &AppHandle) -> Result<Pushed, AccessError> {
    let store = app.state::<StateStore>();
    let before = store.get();
    let result = access::push(&store, &app.state::<Arc<Store>>());
    let after = store.get();
    if after.ai_paused && !before.ai_paused {
        crate::link::show_ai_paused(app, true);
    }
    if after.adoptions != before.adoptions {
        // The server ignored the feeds of a Mac that had not asked; a new `hello` offers them again.
        crate::link::reconnect(app);
    }
    if after.cloud_storage != before.cloud_storage {
        let _ = app.emit(CLOUD_STORAGE_EVENT, after.cloud_storage);
    }
    let runtime = app.state::<SyncRuntime>();
    let mut error = runtime
        .access_error
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    match &result {
        Ok(Pushed::Applied | Pushed::Unpaired) => *error = None,
        // Nothing is pending, but a refusal still explains why the switch moved back.
        Ok(Pushed::Unchanged) => {
            if !matches!(
                *error,
                Some(AccessError::Revoked | AccessError::NotActiveDevice)
            ) {
                *error = None;
            }
        }
        Err(failure) => *error = Some(failure.clone()),
    }
    let shown = error.as_ref().map(ToString::to_string);
    drop(error);
    let revoked = result == Err(AccessError::Revoked);
    set_status(app, |s| {
        s.access_error = shown;
        if revoked {
            s.revoked = true;
        }
    });
    result
}

/// [`push_access`] off the calling thread.
pub fn push_access_soon(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _ = push_access(&app);
    });
}

/// Sends the settings again even if acknowledged, so the server's copy heals on every connect.
pub fn resend_access_soon(app: &AppHandle) {
    app.state::<StateStore>().update(|s| s.access_acked = None);
    push_access_soon(app);
}

pub fn current_status(app: &AppHandle) -> SyncStatus {
    app.state::<SyncRuntime>()
        .status
        .lock()
        .expect("status lock poisoned")
        .clone()
}

pub(crate) fn set_status(app: &AppHandle, mutate: impl FnOnce(&mut SyncStatus)) {
    let runtime = app.state::<SyncRuntime>();
    let mut status = runtime.status.lock().expect("status lock poisoned");
    mutate(&mut status);
    let snapshot = status.clone();
    drop(status);
    let _ = app.emit(SYNC_STATUS_EVENT, snapshot);
}

/// The store was replaced, so what the server holds has to be compared again.
pub fn forget_chunk_uploads(app: &AppHandle) {
    app.state::<StateStore>()
        .update(|s| forget_chunk_acks(s, None));
    // Not cleared here: a running upload holds the cache until it is done.
    app.state::<SyncRuntime>()
        .chunks_stale
        .store(true, Ordering::Relaxed);
}

/// Wake the loop for an immediate tick (after pairing, or "Refresh").
pub fn request_sync(app: &AppHandle) {
    app.state::<SyncRuntime>().wake.notify_one();
}

pub fn start(app: AppHandle) {
    // re-verify access and every chunk manifest on start, so drift heals
    app.state::<StateStore>().update(|s| {
        s.access_acked = None;
        forget_chunk_acks(s, None);
    });
    tauri::async_runtime::spawn(async move {
        loop {
            let paired = app.state::<StateStore>().get().is_paired();
            if paired {
                // The last error stays until a sync succeeds.
                set_status(&app, |s| s.state = "syncing".into());
            }
            let handle = app.clone();
            let result = tauri::async_runtime::spawn_blocking(move || tick(&handle)).await;
            let outcome = match result {
                Ok(outcome) => outcome,
                Err(join_err) => Err(join_err.to_string()),
            };
            if paired {
                set_status(&app, |s| match &outcome {
                    Ok(uploaded) => {
                        s.state = "idle".into();
                        s.last_sync_at = Some(now_unix_ms());
                        s.error = None;
                        // Without an upload nothing heard from the server; the link owns both flags.
                        if let Some(update_required) = uploaded {
                            s.update_required = *update_required;
                            s.revoked = false;
                        }
                    }
                    Err(message) => {
                        s.state = "error".into();
                        s.error = Some(message.clone());
                        if message == api::REVOKED_ERROR {
                            s.revoked = true;
                        }
                    }
                });
            } else {
                set_status(&app, |s| {
                    s.state = "unpaired".into();
                    s.error = None;
                    s.revoked = false;
                });
            }

            let runtime = app.state::<SyncRuntime>();
            tokio::select! {
                () = tokio::time::sleep(SYNC_INTERVAL) => {}
                () = runtime.wake.notified() => {}
            }
        }
    });
}

struct PendingChat {
    guid: String,
    fingerprint: String,
    dto: SyncChatDto,
}

/// Push access settings, ingest, then upload if opted in. `Some` is whether the server says this
/// agent is outdated.
fn tick(app: &AppHandle) -> Result<Option<bool>, String> {
    // Retries a push that failed earlier, whatever the cloud setting and whether paused.
    let _ = push_access(app);
    if !app.state::<StateStore>().get().is_paired() {
        return Ok(None);
    }
    let conn = chatdb::connect().map_err(|e| e.to_string())?;
    let names = addressbook::names();

    let turn = app.state::<StoreTurn>();
    let ingested = {
        let _turn = turn.ingest();
        // Asked again: signing out may have deleted the store since.
        if !app.state::<StateStore>().get().is_paired() {
            return Ok(None);
        }
        app.state::<Arc<Store>>()
            .ingest(&conn, &names)
            .map_err(|e| e.to_string())
    };
    if matches!(&ingested, Ok(outcome) if outcome.changed()) {
        feeds::refresh(app);
    }

    let state = app.state::<StateStore>().get();
    let uploaded = if state.cloud_storage && state.is_paired() {
        let uploaded = upload(app, &conn, &names, &state);
        if uploaded.is_err() {
            // The server may have stopped taking uploads; the next pass asks it.
            app.state::<StateStore>().update(|s| s.access_acked = None);
        }
        Some(uploaded?)
    } else {
        None
    };
    ingested?;
    Ok(uploaded)
}

/// The opt-in cloud copy. Returns whether the server says this agent is outdated.
#[allow(clippy::too_many_lines)]
fn upload(
    app: &AppHandle,
    conn: &Connection,
    names: &Names,
    state: &AgentState,
) -> Result<bool, String> {
    let store = app.state::<StateStore>();
    let (Some(server_url), Some(token)) = (state.server_url.clone(), state.device_token.clone())
    else {
        return Ok(false);
    };

    let client = CrmClient::new(&server_url)?;

    let mut watermark = if let Some(value) = state.watermark {
        value
    } else {
        let max = max_message_row_id(conn).map_err(|e| e.to_string())?;
        store.update(|s| s.watermark = Some(max));
        max
    };

    let summaries = list_chat_summaries(conn).map_err(|e| e.to_string())?;
    let facts: Vec<ChatFacts> = summaries.iter().map(ChatFacts::from).collect();
    let groups: HashSet<&str> = summaries
        .iter()
        .filter(|summary| summary.is_group)
        .map(|summary| summary.guid.as_str())
        .collect();
    let uploads = upload_set(state, &facts);

    let mut pending_chats = Vec::new();
    for summary in &summaries {
        if !uploads.contains(&summary.guid) {
            continue;
        }
        let contact_name = if summary.is_group {
            None
        } else {
            names.get(&handle::normalize(&summary.handle)).cloned()
        };
        let participants: Vec<ChatParticipantDto> = if summary.is_group {
            summary
                .participants
                .iter()
                .map(|p| ChatParticipantDto {
                    handle: p.clone(),
                    contact_name: names.get(&handle::normalize(p)).cloned(),
                })
                .collect()
        } else {
            Vec::new()
        };
        let fingerprint = chat_fingerprint(summary, contact_name.as_deref(), &participants);
        if state.sent_chats.get(&summary.guid) == Some(&fingerprint) {
            continue;
        }
        let last = last_message_preview(conn, summary.chat_id).map_err(|e| e.to_string())?;
        pending_chats.push(PendingChat {
            guid: summary.guid.clone(),
            fingerprint,
            dto: SyncChatDto {
                chat_guid: summary.guid.clone(),
                handle: summary.handle.clone(),
                is_group: summary.is_group,
                display_name: summary.display_name.clone(),
                group_id: summary.group_id.clone().filter(|_| summary.is_group),
                original_group_id: summary
                    .original_group_id
                    .clone()
                    .filter(|_| summary.is_group),
                participants,
                contact_name,
                last_message_at: iso_from_unix_ms(summary.last_message_at_unix_ms),
                message_count: summary.message_count,
                last_preview: last.body,
                last_attachments: to_attachment_dtos(&last.attachments),
            },
        });
    }

    let mut tracked_hash = state.tracked_handles_hash.clone();
    let mut update_required = false;
    let mut sent_heartbeat = false;

    // Drain: new messages + directory deltas ride the same requests.
    loop {
        let messages =
            list_messages_after(conn, watermark, MESSAGE_BATCH).map_err(|e| e.to_string())?;
        let full_page = messages.len() == MESSAGE_BATCH as usize;

        let chat_take = pending_chats.len().min(CHAT_BATCH);
        let batch: Vec<PendingChat> = pending_chats.drain(..chat_take).collect();

        let now = store.get();
        if !now.cloud_storage {
            return Ok(update_required);
        }
        // judged per request: the last response may have changed who is added
        let uploads = upload_set(&now, &facts);
        let batch: Vec<PendingChat> = batch
            .into_iter()
            .filter(|chat| uploads.contains(&chat.guid))
            .collect();
        let message_dtos = to_message_dtos(
            messages.iter().filter(|m| uploads.contains(&m.chat_guid)),
            &groups,
            names,
        );

        if !message_dtos.is_empty() || !batch.is_empty() || !sent_heartbeat {
            let response = client.sync(
                &token,
                &SyncRequest {
                    app_version: APP_VERSION.into(),
                    watermark,
                    tracked_handles_hash: tracked_hash.clone(),
                    messages: message_dtos,
                    chats: batch.iter().map(|c| c.dto.clone()).collect(),
                },
            )?;
            sent_heartbeat = true;
            update_required = apply_response(app, &response, &mut tracked_hash);
            if response.stores_messages == Some(false) {
                resend_access_soon(app);
                return Ok(update_required);
            }
        }

        watermark = next_watermark(watermark, &messages);
        let saved = store.update(|s| {
            if !s.cloud_storage {
                return;
            }
            s.watermark = Some(watermark);
            for chat in &batch {
                s.sent_chats
                    .insert(chat.guid.clone(), chat.fingerprint.clone());
            }
        });
        if !saved.cloud_storage {
            return Ok(update_required);
        }

        if !full_page && pending_chats.is_empty() {
            break;
        }
    }

    backfill(
        app,
        &client,
        &token,
        conn,
        names,
        &summaries,
        &facts,
        &mut tracked_hash,
        &mut update_required,
    )?;

    // after the messages, which the server needs before it keeps a chunk over them
    let runtime = app.state::<SyncRuntime>();
    let mut cache = runtime
        .chunks
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if runtime.chunks_stale.swap(false, Ordering::Relaxed) {
        *cache = ChunkCache::default();
    }
    let pass = chunks::sync(
        &chunks::Client {
            client: &client,
            token: &token,
        },
        &app.state::<Arc<Store>>(),
        &store,
        &facts,
        &mut cache,
        Instant::now(),
    );
    drop(cache);
    match pass {
        Ok(pass) => Ok(update_required || pass.update_required == Some(true)),
        Err(ChunkSyncError::Revoked) => Err(api::REVOKED_ERROR.into()),
        Err(ChunkSyncError::CloudStorageOff) => {
            resend_access_soon(app);
            Ok(update_required)
        }
        Err(error) => Err(error.to_string()),
    }
}

/// Full-history upload for each chat the cloud copy includes.
#[allow(clippy::too_many_arguments)]
fn backfill(
    app: &AppHandle,
    client: &CrmClient,
    token: &str,
    conn: &Connection,
    names: &Names,
    summaries: &[ChatSummary],
    facts: &[ChatFacts],
    tracked_hash: &mut Option<String>,
    update_required: &mut bool,
) -> Result<(), String> {
    let store = app.state::<StateStore>();
    let state = store.get();
    let watermark = state.watermark.unwrap_or(0);
    let uploads = upload_set(&state, facts);

    for summary in summaries {
        if !uploads.contains(&summary.guid)
            || state.backfill.get(&summary.guid) == Some(&BACKFILL_DONE)
        {
            continue;
        }
        let groups = HashSet::from_iter(summary.is_group.then_some(summary.guid.as_str()));

        loop {
            let now = store.get();
            if !now.cloud_storage {
                return Ok(());
            }
            if !upload_set(&now, facts).contains(&summary.guid) {
                break;
            }
            // Read each time: a tombstone may have cleared the mark since the last request.
            let after = now.backfill.get(&summary.guid).copied().unwrap_or(0);
            if after == BACKFILL_DONE {
                break;
            }
            let messages = list_chat_messages_after(conn, summary.chat_id, after, MESSAGE_BATCH)
                .map_err(|e| e.to_string())?;
            let Some(last) = messages.last() else {
                save_backfill(&store, facts, &summary.guid, after, BACKFILL_DONE);
                break;
            };

            let message_dtos = to_message_dtos(&messages, &groups, names);
            if !message_dtos.is_empty() {
                let response = client.sync(
                    token,
                    &SyncRequest {
                        app_version: APP_VERSION.into(),
                        watermark,
                        tracked_handles_hash: tracked_hash.clone(),
                        messages: message_dtos,
                        chats: Vec::new(),
                    },
                )?;
                *update_required = apply_response(app, &response, tracked_hash) || *update_required;
            }

            if !save_backfill(&store, facts, &summary.guid, after, last.row_id) {
                break;
            }
        }
    }
    Ok(())
}

/// Moves the mark from `from` to `to` unless cloud storage went off, the chat left the upload set,
/// or a tombstone cleared the mark meanwhile: the server deleted that copy, so it would hide a gap.
fn save_backfill(
    store: &StateStore,
    facts: &[ChatFacts],
    chat_guid: &str,
    from: i64,
    to: i64,
) -> bool {
    let mut saved = false;
    store.update(|s| {
        let current = s.backfill.get(chat_guid).copied().unwrap_or(0);
        if current == from && upload_set(s, facts).contains(chat_guid) {
            s.backfill.insert(chat_guid.to_owned(), to);
            saved = true;
        }
    });
    saved
}

/// Where the live drain continues after uploading `page`, a page of [`list_messages_after`]: its
/// last row, never chat.db's newest, which may have arrived while the request was in flight.
pub fn next_watermark(watermark: i64, page: &[SyncMessage]) -> i64 {
    page.last().map_or(watermark, |last| last.row_id)
}

fn apply_response(
    app: &AppHandle,
    response: &SyncResponse,
    tracked_hash: &mut Option<String>,
) -> bool {
    if let Some(handles) = &response.tracked_handles {
        let tracked = Tracked {
            handles: handles.clone(),
            chat_guids: response.tracked_chat_guids.clone().unwrap_or_default(),
            hidden_handles: response.hidden_handles.clone().unwrap_or_default(),
            removed_chat_guids: response.removed_chat_guids.clone().unwrap_or_default(),
            hash: response.tracked_handles_hash.clone(),
        };
        let (_, change) = replace_tracked(&app.state::<StateStore>(), tracked);
        feeds::on_tracked_replaced(app, change);
    }
    *tracked_hash = Some(response.tracked_handles_hash.clone());
    version_lt(APP_VERSION, &response.required_version)
}

/// The chats the cloud copy includes under the choices in `state`.
fn upload_set(state: &AgentState, facts: &[ChatFacts]) -> HashSet<String> {
    Rules::from_state(state)
        .judge(facts)
        .into_iter()
        .filter(|(_, verdict)| verdict.uploads)
        .map(|(guid, _)| guid)
        .collect()
}

fn to_message_dtos<'a>(
    messages: impl IntoIterator<Item = &'a SyncMessage>,
    groups: &HashSet<&str>,
    names: &Names,
) -> Vec<SyncMessageDto> {
    messages
        .into_iter()
        .filter(|m| m.body.is_some() || !m.attachments.is_empty())
        .filter_map(|m| {
            Some(SyncMessageDto {
                external_message_id: m.guid.clone(),
                chat_guid: m.chat_guid.clone(),
                handle: m.handle.clone(),
                sender_handle: m.sender_handle.clone(),
                sender_name: m
                    .sender_handle
                    .as_deref()
                    .filter(|_| !m.is_from_me && groups.contains(m.chat_guid.as_str()))
                    .and_then(|sender| names.get(&handle::normalize(sender)).cloned()),
                is_from_me: m.is_from_me,
                body: m.body.clone(),
                attachments: to_attachment_dtos(&m.attachments),
                delivered_at: iso_from_unix_ms(m.delivered_at_unix_ms)?,
            })
        })
        .collect()
}

fn to_attachment_dtos(attachments: &[AttachmentMeta]) -> Vec<AttachmentDto> {
    attachments
        .iter()
        .map(|a| AttachmentDto {
            mime_type: a.mime_type.clone(),
            uti: a.uti.clone(),
            name: a.name.clone(),
        })
        .collect()
}

fn chat_fingerprint(
    summary: &ChatSummary,
    contact_name: Option<&str>,
    participants: &[ChatParticipantDto],
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(summary.handle.as_bytes());
    hasher.update([0]);
    // classification is part of the fingerprint so previously misclassified rows resync
    hasher.update([u8::from(summary.is_group)]);
    hasher.update([0]);
    hasher.update(summary.group_id.as_deref().unwrap_or_default());
    hasher.update([0]);
    hasher.update(summary.original_group_id.as_deref().unwrap_or_default());
    hasher.update([0]);
    hasher.update(contact_name.unwrap_or_default().as_bytes());
    hasher.update([0]);
    hasher.update(summary.display_name.as_deref().unwrap_or_default());
    hasher.update([0]);
    for participant in participants {
        hasher.update(participant.handle.as_bytes());
        hasher.update([1]);
        hasher.update(participant.contact_name.as_deref().unwrap_or_default());
        hasher.update([1]);
    }
    hasher.update([0]);
    hasher.update(summary.max_row_id.to_le_bytes());
    hasher.update(summary.message_count.to_le_bytes());
    format!("{:x}", hasher.finalize())
}

fn now_unix_ms() -> i64 {
    let nanos = time::OffsetDateTime::now_utc().unix_timestamp_nanos();
    i64::try_from(nanos / 1_000_000).unwrap_or(i64::MAX)
}

pub(crate) fn version_lt(installed: &str, required: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> {
        v.split('.')
            .map(|part| part.trim().parse().unwrap_or(0))
            .collect()
    };
    let (a, b) = (parse(installed), parse(required));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (
            a.get(i).copied().unwrap_or(0),
            b.get(i).copied().unwrap_or(0),
        );
        if x != y {
            return x < y;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_compare_is_numeric_not_lexicographic() {
        assert!(version_lt("0.9.0", "0.10.0"));
        assert!(!version_lt("1.0.0", "1.0.0"));
        assert!(!version_lt("1.2.0", "1.1.9"));
        assert!(version_lt("1.2", "1.2.1"));
    }

    fn direct_chat() -> ChatSummary {
        ChatSummary {
            chat_id: 1,
            guid: "iMessage;-;+15551234567".into(),
            handle: "(555) 123-4567".into(),
            display_name: None,
            group_id: None,
            original_group_id: None,
            participants: Vec::new(),
            is_group: false,
            max_row_id: 1,
            message_count: 1,
            last_message_at_unix_ms: 0,
        }
    }

    fn uploading(dir: &tempfile::TempDir) -> StateStore {
        let store = StateStore::load(dir.path().join("state.json"));
        store.update(|s| {
            s.cloud_storage = true;
            s.tracked_handles = vec!["+15551234567".into()];
        });
        store
    }

    #[test]
    fn backfill_progress_is_not_saved_once_cloud_storage_is_off() {
        let dir = tempfile::tempdir().unwrap();
        let store = uploading(&dir);
        let chat = direct_chat();
        let facts = [ChatFacts::from(&chat)];

        assert!(save_backfill(&store, &facts, &chat.guid, 0, 10));
        assert_eq!(store.get().backfill.get(&chat.guid), Some(&10));

        store.update(|s| {
            s.cloud_storage = false;
            s.backfill.clear();
        });
        assert!(!save_backfill(&store, &facts, &chat.guid, 0, BACKFILL_DONE));
        assert!(store.get().backfill.is_empty());
    }

    #[test]
    fn backfill_progress_is_not_saved_for_a_chat_removed_mid_upload() {
        let dir = tempfile::tempdir().unwrap();
        let store = uploading(&dir);
        let chat = direct_chat();
        store.update(|s| s.removed_chat_guids.push(chat.guid.clone()));

        let facts = [ChatFacts::from(&chat)];
        assert!(!save_backfill(&store, &facts, &chat.guid, 0, BACKFILL_DONE));
        assert!(store.get().backfill.is_empty());
    }

    #[test]
    fn backfill_progress_is_not_saved_over_a_mark_a_tombstone_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let store = uploading(&dir);
        let chat = direct_chat();
        let facts = [ChatFacts::from(&chat)];
        assert!(save_backfill(&store, &facts, &chat.guid, 0, 10));

        feeds::forget_uploads(&store, std::slice::from_ref(&chat.guid));
        assert!(!save_backfill(&store, &facts, &chat.guid, 10, 20));
        assert!(store.get().backfill.is_empty(), "the next pass starts over");
    }

    #[test]
    fn a_group_message_names_its_sender_from_contacts() {
        let message = SyncMessage {
            row_id: 1,
            guid: "m".into(),
            chat_guid: "group".into(),
            handle: "chat123".into(),
            sender_handle: Some("(555) 987-6543".into()),
            is_from_me: false,
            body: Some("hi".into()),
            attachments: Vec::new(),
            delivered_at_unix_ms: 1_700_000_000_000,
            is_reaction: false,
        };
        let mut names = Names::default();
        names.insert("+15559876543".into(), "Bob".into());

        let group = to_message_dtos([&message], &HashSet::from(["group"]), &names);
        assert_eq!(group[0].sender_name.as_deref(), Some("Bob"));
        let direct = to_message_dtos([&message], &HashSet::new(), &names);
        assert_eq!(direct[0].sender_name, None);
    }

    #[test]
    fn fingerprint_changes_with_name_and_rowid() {
        let summary = ChatSummary {
            chat_id: 1,
            guid: "iMessage;-;+15551234567".into(),
            handle: "+15551234567".into(),
            display_name: None,
            group_id: None,
            original_group_id: None,
            participants: Vec::new(),
            is_group: false,
            max_row_id: 10,
            message_count: 5,
            last_message_at_unix_ms: 0,
        };
        let base = chat_fingerprint(&summary, None, &[]);
        assert_ne!(base, chat_fingerprint(&summary, Some("Ada"), &[]));

        let mut moved = summary.clone();
        moved.max_row_id = 11;
        moved.message_count = 6;
        assert_ne!(base, chat_fingerprint(&moved, None, &[]));
        assert_eq!(base, chat_fingerprint(&summary, None, &[]));
    }

    #[test]
    fn fingerprint_changes_with_group_details() {
        let summary = ChatSummary {
            chat_id: 2,
            guid: "iMessage;+;chat123".into(),
            handle: "chat123".into(),
            display_name: Some("Weekend Plans".into()),
            group_id: Some("B-EPOCH".into()),
            original_group_id: Some("A-ORIGIN".into()),
            participants: vec!["+15551234567".into(), "+15559876543".into()],
            is_group: true,
            max_row_id: 10,
            message_count: 5,
            last_message_at_unix_ms: 0,
        };
        let members = [
            ChatParticipantDto {
                handle: "+15551234567".into(),
                contact_name: Some("Ada".into()),
            },
            ChatParticipantDto {
                handle: "+15559876543".into(),
                contact_name: None,
            },
        ];
        let base = chat_fingerprint(&summary, None, &members);
        assert_ne!(base, chat_fingerprint(&summary, None, &members[..1]));

        let mut renamed = summary.clone();
        renamed.display_name = Some("Weeknight Plans".into());
        assert_ne!(base, chat_fingerprint(&renamed, None, &members));

        // In-place membership mutation regenerates group_id; must resync.
        let mut mutated = summary.clone();
        mutated.group_id = Some("C-EPOCH".into());
        assert_ne!(base, chat_fingerprint(&mutated, None, &members));
    }
}
