//! The access settings the server applies for this Mac: cloud storage, pause, and hidden chats
//! with someone added in them. Pushed whenever they differ from what the server last acknowledged. Blocking, like `api`.

use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};

use sha2::{Digest, Sha256};

use super::api::{AccessError, CrmClient, DeviceAccess, DeviceAccessResponse};
use crate::rules::Rules;
use crate::state::{forget_chunk_acks, AgentState, StateStore};
use crate::store::{Store, StoreError};

pub const MAX_HIDDEN: usize = 5000;
/// Asked, refused once more, and a deleted copy; anything beyond is the server going back and forth.
const MAX_ROUNDS: usize = 4;

/// Two quick changes must reach the server in the order the user made them.
static ORDER: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pushed {
    Unpaired,
    /// The server already holds these settings.
    Unchanged,
    Applied,
}

/// Only hidden chats that are also added: the server never learns about the others. One it already
/// has a conversation for counts even if this Mac doesn't have the chat, or the server would show it
/// again. Left out until this Mac knows who is added.
pub fn payload(state: &AgentState, store: &Store) -> Result<DeviceAccess, StoreError> {
    let hidden_chat_guids = if state.tracked_handles_hash.is_none() {
        None
    } else if state.ai_hidden_chat_guids.is_empty() {
        Some(Vec::new())
    } else {
        let added_here = store
            .read(|conn| Rules::from_state(state).judge_store(conn))?
            .into_iter()
            .filter(|(_, verdict)| verdict.added && verdict.hidden_chat)
            .map(|(guid, _)| guid);
        let stored: HashSet<&String> = state.tracked_chat_guids.iter().collect();
        let known_there = state
            .ai_hidden_chat_guids
            .iter()
            .filter(|guid| stored.contains(guid))
            .cloned();
        let mut guids: Vec<String> = added_here.chain(known_there).collect();
        guids.sort_unstable();
        guids.dedup();
        guids.truncate(MAX_HIDDEN);
        Some(guids)
    };
    Ok(DeviceAccess {
        asks_first: true,
        cloud_storage: Some(state.cloud_storage),
        ai_paused: Some(state.ai_paused),
        hidden_chat_guids,
    })
}

/// Tied to the pairing, so a new pairing pushes again.
pub fn marker(server_url: &str, device_token: &str, access: &DeviceAccess) -> String {
    let mut hasher = Sha256::new();
    hasher.update(server_url.as_bytes());
    hasher.update([0]);
    hasher.update(device_token.as_bytes());
    hasher.update([0]);
    hasher.update(serde_json::to_vec(access).unwrap_or_default());
    format!("{:x}", hasher.finalize())
}

/// Sends the current settings unless the server already acknowledged them. The payload is built
/// under the ordering lock, right before sending, so a slow call never lets a stale one land last.
///
/// Some answers change this Mac's own settings, and are followed by another request: the account's
/// settings when this Mac took over, and a cloud copy that was deleted on the web.
pub fn push(state: &StateStore, store: &Store) -> Result<Pushed, AccessError> {
    let _order = ORDER.lock().unwrap_or_else(PoisonError::into_inner);
    for _ in 0..MAX_ROUNDS {
        if state.get().access_unknown && !ask(state)? {
            return Ok(Pushed::Unpaired);
        }
        match push_settings(state, store) {
            Ok(Answer::Done(pushed)) => return Ok(pushed),
            Ok(Answer::CopyDeleted) => {
                state.update(turn_cloud_storage_off);
            }
            Err(AccessError::AskFirst) => {
                state.update(|s| s.access_unknown = true);
            }
            Err(error) => return Err(error),
        }
    }
    Err(AccessError::Server("the settings kept changing".into()))
}

/// Takes on the account's settings. False when signed out.
fn ask(state: &StateStore) -> Result<bool, AccessError> {
    let Some((server_url, token)) = credentials(&state.get()) else {
        return Ok(false);
    };
    let answer = send(state, &server_url, &token, &DeviceAccess::question())?;
    state.update(|s| {
        if credentials(s) == Some((server_url, token)) {
            adopt(s, answer);
        }
    });
    Ok(true)
}

enum Answer {
    Done(Pushed),
    /// This Mac said the cloud copy is on; the user deleted it on the web.
    CopyDeleted,
}

fn push_settings(state: &StateStore, store: &Store) -> Result<Answer, AccessError> {
    let current = state.get();
    let Some((server_url, token)) = credentials(&current) else {
        return Ok(Answer::Done(Pushed::Unpaired));
    };
    let access = payload(&current, store).map_err(|e| AccessError::Local(e.to_string()))?;
    let marker = marker(&server_url, &token, &access);
    if current.access_acked.as_deref() == Some(marker.as_str()) {
        return Ok(Answer::Done(Pushed::Unchanged));
    }
    let answer = send(state, &server_url, &token, &access)?;
    if access.cloud_storage == Some(true) && !answer.stores_messages {
        return Ok(Answer::CopyDeleted);
    }
    state.update(|s| {
        if credentials(s) == Some((server_url, token)) {
            s.access_acked = Some(marker);
            s.cloud_storage_picked = false;
        }
    });
    Ok(Answer::Done(Pushed::Applied))
}

fn send(
    state: &StateStore,
    server_url: &str,
    token: &str,
    access: &DeviceAccess,
) -> Result<DeviceAccessResponse, AccessError> {
    let result = CrmClient::new(server_url)
        .map_err(AccessError::Server)
        .and_then(|client| client.set_access(token, access));
    if result == Err(AccessError::NotActiveDevice) {
        let current = state.get();
        // The server won't keep this Mac's uploads, so the switch must not claim it does. Should
        // this Mac take over later, the account's settings count, not what was picked here.
        if current.cloud_storage || current.cloud_storage_picked || !current.access_unknown {
            state.update(|s| {
                turn_cloud_storage_off(s);
                s.access_unknown = true;
            });
        }
    }
    result
}

fn credentials(state: &AgentState) -> Option<(String, String)> {
    state.server_url.clone().zip(state.device_token.clone())
}

/// A pause or a hidden chat on either side stays: taking over an account must not open anything up.
fn adopt(state: &mut AgentState, answer: DeviceAccessResponse) {
    state.access_unknown = false;
    state.adoptions += 1;
    // Another Mac may have added people since; until the list is current, the feeds and the hidden
    // chats wait.
    state.tracked_handles_hash = None;
    // It may also have deleted and rebuilt the copy, so what this Mac uploaded has to go up again.
    state.sent_chats.clear();
    forget_uploaded(state);
    if !state.cloud_storage_picked {
        state.cloud_storage = answer.stores_messages;
    }
    state.ai_paused |= answer.ai_paused;
    for guid in answer.hidden_chat_guids {
        if !state.ai_hidden_chat_guids.contains(&guid) {
            state.ai_hidden_chat_guids.push(guid);
        }
    }
}

/// Forgets upload progress too: the server has no copy, so turning it back on must upload the history
/// and the search index again.
fn turn_cloud_storage_off(state: &mut AgentState) {
    state.cloud_storage = false;
    state.cloud_storage_picked = false;
    forget_uploaded(state);
}

fn forget_uploaded(state: &mut AgentState) {
    state.backfill.clear();
    forget_chunk_acks(state, None);
}

/// Saves the user's choice.
pub fn set_cloud_storage(state: &StateStore, enabled: bool) {
    state.update(|s| {
        if enabled {
            s.cloud_storage = true;
        } else {
            turn_cloud_storage_off(s);
        }
        s.cloud_storage_picked = true;
    });
}
