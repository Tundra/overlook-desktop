//! The feeds this Mac keeps for the server, and what keeps them current. See `docs/data-flow.md`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use diesel::sqlite::SqliteConnection;
use serde_json::Value;
use tauri::{AppHandle, Manager};

use crate::chatdb::handle;
use crate::people::api::PeopleClient;
use crate::people::{replace_tracked, TrackedChange};
use crate::rules::Rules;
use crate::state::{forget_chunk_acks, StateStore};
use crate::store::feed::{self, FeedHead, Reconciled};
use crate::store::{query, Store, StoreError};
use crate::{link, sync};

pub const IMESSAGE_STATS: &str = "imessage.stats";

pub type FeedHeads = BTreeMap<String, FeedHead>;

pub fn is_known(feed: &str) -> bool {
    feed == IMESSAGE_STATS
}

/// Chats with someone added in them, hidden ones included, keyed by chat guid. Metadata only: no
/// message text, no preview, and without a cloud copy no group member who is not added.
pub fn imessage_stats(
    conn: &mut SqliteConnection,
    rules: &Rules,
) -> Result<Vec<(String, Value)>, StoreError> {
    let verdicts = rules.judge_store(conn)?;
    let guids: Vec<String> = verdicts
        .iter()
        .filter(|(_, verdict)| verdict.in_feed())
        .map(|(guid, _)| guid.clone())
        .collect();
    query::stats(conn, &guids)?
        .into_iter()
        .map(|mut chat| {
            chat.hidden_from_ai = Some(verdicts[&chat.chat_guid].hidden_chat);
            if !rules.cloud_storage {
                chat.participants
                    .retain(|p| rules.added_handles.contains(&handle::normalize(&p.handle)));
            }
            Ok((chat.chat_guid.clone(), serde_json::to_value(&chat)?))
        })
        .collect()
}

/// The caller passes [`Reconciled::tombstoned`] to [`forget_uploads`].
pub fn reconcile(store: &Store, rules: &Rules) -> Result<Reconciled, StoreError> {
    if rules.unsettled {
        return Ok(Reconciled::default());
    }
    store.write(|conn| {
        let snapshot = imessage_stats(conn, rules)?;
        feed::reconcile(conn, IMESSAGE_STATS, snapshot)
    })
}

/// The server deletes a chat's cloud copy when its stats item becomes a tombstone, so the chat's
/// history, directory row and search chunks must upload again if it comes back.
pub fn forget_uploads(state: &StateStore, tombstoned: &[String]) {
    if tombstoned.is_empty() {
        return;
    }
    state.update(|s| {
        for key in tombstoned {
            s.backfill.remove(key);
            s.sent_chats.remove(key);
        }
        forget_chunk_acks(s, Some(tombstoned));
    });
}

/// Reconciles against the current state and forgets what the tombstones deleted. Returns whether
/// any feed's head moved.
pub fn reconcile_state(state: &StateStore, store: &Store) -> Result<bool, StoreError> {
    let reconciled = reconcile(store, &Rules::from_state(&state.get()))?;
    forget_uploads(state, &reconciled.tombstoned);
    Ok(reconciled.moved)
}

pub fn heads(store: &Store) -> Result<FeedHeads, StoreError> {
    store.read(|conn| {
        Ok(BTreeMap::from([(
            IMESSAGE_STATS.to_owned(),
            feed::head(conn, IMESSAGE_STATS)?,
        )]))
    })
}

/// The server sends who is added and hidden, which decides what AI may read here.
pub const TRACKED_REFRESH_INTERVAL: Duration = Duration::from_secs(60);

static TRACKED_GATE: RefreshGate = RefreshGate::new(TRACKED_REFRESH_INTERVAL);

/// At most one refresh per interval. A request that comes sooner waits for its turn; later ones
/// while it waits only replace the hash it will use.
pub struct RefreshGate {
    interval: Duration,
    inner: Mutex<Gate>,
}

struct Gate {
    last: Option<Instant>,
    pending: Option<String>,
}

impl RefreshGate {
    pub const fn new(interval: Duration) -> Self {
        Self {
            interval,
            inner: Mutex::new(Gate {
                last: None,
                pending: None,
            }),
        }
    }

    /// How long to wait before [`Self::take`]; `None` when a refresh is already waiting.
    pub fn admit(&self, hash: String, now: Instant) -> Option<Duration> {
        let mut gate = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let waiting = gate.pending.replace(hash).is_some();
        if waiting {
            return None;
        }
        Some(gate.last.map_or(Duration::ZERO, |last| {
            (last + self.interval).saturating_duration_since(now)
        }))
    }

    /// The hash to refresh with. Starts the next interval.
    pub fn take(&self, now: Instant) -> Option<String> {
        let mut gate = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        gate.last = Some(now);
        gate.pending.take()
    }
}

/// Fetches the tracked set when the server's hash differs from the stored one, then reconciles.
/// `None` when nothing was fetched. Blocking.
pub fn refresh_tracked(
    state: &StateStore,
    store: &Store,
    server_hash: &str,
) -> Result<Option<TrackedChange>, String> {
    let current = state.get();
    if current.tracked_handles_hash.as_deref() == Some(server_hash) {
        return Ok(None);
    }
    let (Some(server_url), Some(token)) = (current.server_url, current.device_token) else {
        return Ok(None);
    };
    let tracked = PeopleClient::new(&server_url)
        .and_then(|client| client.tracked(&token))
        .map_err(|error| error.message)?;
    let (_, change) = replace_tracked(state, tracked);
    reconcile_state(state, store).map_err(|error| error.to_string())?;
    Ok(Some(change))
}

/// The server replaced the tracked set: log it, then reconcile and announce.
pub fn on_tracked_replaced(app: &AppHandle, change: TrackedChange) {
    if !change.is_empty() {
        link::record_activity(app, change.activity());
    }
    refresh(app);
    sync::push_access_soon(app);
}

/// After the tracked set or the hidden list changed. Blocking.
pub fn refresh(app: &AppHandle) {
    match reconcile_state(&app.state::<StateStore>(), &app.state::<Arc<Store>>()) {
        // Even if nothing moved: the feeds may have been held back until now.
        Ok(_) => link::notify_changed(app),
        Err(error) => eprintln!("device feeds: {error}"),
    }
}

/// `server.info` carried the server's tracked-set hash. Runs off the link's request path.
pub fn on_tracked_hash(app: &AppHandle, server_hash: String) {
    let stored = app.state::<StateStore>().get().tracked_handles_hash;
    if stored.as_deref() == Some(server_hash.as_str()) {
        return;
    }
    let Some(wait) = TRACKED_GATE.admit(server_hash, Instant::now()) else {
        return;
    };
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        std::thread::sleep(wait);
        let Some(server_hash) = TRACKED_GATE.take(Instant::now()) else {
            return;
        };
        let state = app.state::<StateStore>();
        match refresh_tracked(&state, &app.state::<Arc<Store>>(), &server_hash) {
            Ok(Some(change)) => {
                if !change.is_empty() {
                    link::record_activity(&app, change.activity());
                }
                link::notify_changed(&app);
                sync::push_access_soon(&app);
            }
            Ok(None) => {}
            Err(error) => eprintln!("tracked set refresh: {error}"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gate_lets_one_refresh_through_per_interval_and_keeps_the_newest_hash() {
        let gate = RefreshGate::new(Duration::from_secs(60));
        let t0 = Instant::now();

        assert_eq!(gate.admit("h1".into(), t0), Some(Duration::ZERO));
        assert_eq!(gate.take(t0).as_deref(), Some("h1"));

        let soon = t0 + Duration::from_secs(10);
        assert_eq!(gate.admit("h2".into(), soon), Some(Duration::from_secs(50)));
        assert_eq!(gate.admit("h3".into(), soon), None, "one waits at a time");
        let turn = t0 + Duration::from_secs(60);
        assert_eq!(gate.take(turn).as_deref(), Some("h3"));
        assert_eq!(gate.take(turn), None);

        let later = turn + Duration::from_secs(61);
        assert_eq!(gate.admit("h4".into(), later), Some(Duration::ZERO));
    }
}
