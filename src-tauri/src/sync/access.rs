//! The access settings the server applies for this Mac: cloud storage, pause, and hidden chats
//! with someone added in them. Pushed whenever they differ from what the server last acknowledged. Blocking, like `api`.

use std::sync::{Mutex, PoisonError};

use sha2::{Digest, Sha256};

use super::api::{AccessError, CrmClient, DeviceAccess};
use crate::rules::Rules;
use crate::state::{forget_chunk_acks, AgentState, StateStore};
use crate::store::{Store, StoreError};

pub const MAX_HIDDEN: usize = 5000;

/// Two quick changes must reach the server in the order the user made them.
static ORDER: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pushed {
    Unpaired,
    /// The server already holds these settings.
    Unchanged,
    Applied,
}

/// Only hidden chats that are also added: the server never learns about the others.
pub fn payload(state: &AgentState, store: &Store) -> Result<DeviceAccess, StoreError> {
    let hidden_chat_guids = if state.ai_hidden_chat_guids.is_empty() {
        Vec::new()
    } else {
        let mut guids: Vec<String> = store
            .read(|conn| Rules::from_state(state).judge_store(conn))?
            .into_iter()
            .filter(|(_, verdict)| verdict.added && verdict.hidden_chat)
            .map(|(guid, _)| guid)
            .collect();
        guids.sort_unstable();
        guids.truncate(MAX_HIDDEN);
        guids
    };
    Ok(DeviceAccess {
        cloud_storage: state.cloud_storage,
        ai_paused: state.ai_paused,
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
pub fn push(state: &StateStore, store: &Store) -> Result<Pushed, AccessError> {
    let _order = ORDER.lock().unwrap_or_else(PoisonError::into_inner);
    let current = state.get();
    let (Some(server_url), Some(token)) =
        (current.server_url.clone(), current.device_token.clone())
    else {
        return Ok(Pushed::Unpaired);
    };
    let access = payload(&current, store).map_err(|e| AccessError::Local(e.to_string()))?;
    let marker = marker(&server_url, &token, &access);
    if current.access_acked.as_deref() == Some(marker.as_str()) {
        return Ok(Pushed::Unchanged);
    }

    match CrmClient::new(&server_url)
        .map_err(AccessError::Server)
        .and_then(|client| client.set_access(&token, &access))
    {
        Ok(_) => {
            state.update(|s| {
                if s.server_url.as_deref() == Some(server_url.as_str())
                    && s.device_token.as_deref() == Some(token.as_str())
                {
                    s.access_acked = Some(marker);
                }
            });
            Ok(Pushed::Applied)
        }
        Err(AccessError::NotActiveDevice) if access.cloud_storage => {
            // The server won't keep this Mac's uploads, so the switch must not claim it does.
            state.update(|s| {
                s.cloud_storage = false;
                s.backfill.clear();
                forget_chunk_acks(s, None);
            });
            Err(AccessError::NotActiveDevice)
        }
        Err(error) => Err(error),
    }
}

/// Saves the switch. Turning it off forgets upload progress: the server deletes its copy, so
/// turning it back on must upload the history and the search index again.
pub fn set_cloud_storage(state: &StateStore, enabled: bool) {
    state.update(|s| {
        s.cloud_storage = enabled;
        if !enabled {
            s.backfill.clear();
            forget_chunk_acks(s, None);
        }
    });
}
