//! The device link: an outbound WebSocket the server uses to query this Mac.
//! See `docs/data-flow.md`.

pub mod access;
pub mod limit;
pub mod methods;
pub mod session;

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::Notify;

use crate::activity::{ActivityEntry, ActivityLog};
use crate::embed;
use crate::feeds;
use crate::rules::Rules;
use crate::state::StateStore;
use crate::store::Store;
use crate::sync::pairing::APP_VERSION;
use crate::sync::set_status;
use methods::StoreHandler;
use session::{Handler, SessionEnd, SessionError, Signals, Timing};

pub const LINK_STATUS_EVENT: &str = "link-status";
/// Payload is the new `ActivityEntry`.
pub const AI_ACTIVITY_EVENT: &str = "ai-activity";
const AI_PAUSED_EVENT: &str = "ai-paused";

const BACKOFF_BASE: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
const UNAUTHORIZED_RETRY: Duration = Duration::from_secs(10 * 60);
/// Long enough that two processes sharing a token don't keep evicting each other.
const REPLACED_RETRY: Duration = Duration::from_secs(5 * 60);
/// A session that lasted this long was healthy, so the next failure starts the backoff over.
const STABLE_SESSION: Duration = Duration::from_secs(60);
const WAKE_POLL: Duration = Duration::from_secs(5);
/// Monotonic time stops during sleep while wall time keeps going; a gap this large means we slept.
const WAKE_GAP: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkEvent {
    Unpaired,
    Paused,
    Connecting,
    Online,
    Offline {
        error: Option<String>,
        retry_in: Duration,
    },
    Unauthorized,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkStatus {
    /// `unpaired` | `paused` | `connecting` | `online` | `offline` | `unauthorized`
    pub state: String,
    pub connected_since: Option<i64>,
    pub last_error: Option<String>,
}

#[derive(Default)]
pub struct LinkRuntime {
    status: Mutex<LinkStatus>,
    /// Drops the current session (or skips the backoff) and dials again.
    reconnect: Notify,
    changed: Notify,
}

/// After pairing, unpairing, or waking from sleep.
pub fn reconnect(app: &AppHandle) {
    app.state::<LinkRuntime>().reconnect.notify_one();
}

/// Pausing drops the session and keeps the link down until resumed.
pub fn set_ai_paused(app: &AppHandle, paused: bool) {
    app.state::<StateStore>().update(|s| s.ai_paused = paused);
    show_ai_paused(app, paused);
}

/// After the setting has changed, by the user or by what the server held for the account.
pub fn show_ai_paused(app: &AppHandle, paused: bool) {
    crate::tray::show_ai_paused(app, paused);
    let _ = app.emit(AI_PAUSED_EVENT, paused);
    reconnect(app);
}

/// Adds to "Recent AI access" and tells the window.
pub fn record_activity(app: &AppHandle, entry: ActivityEntry) {
    app.state::<ActivityLog>().record(entry.clone());
    let _ = app.emit(AI_ACTIVITY_EVENT, entry);
}

/// After a feed's head moved; a no-op while the link is down.
pub fn notify_changed(app: &AppHandle) {
    app.state::<LinkRuntime>().changed.notify_waiters();
}

pub fn start(app: AppHandle) {
    #[cfg(target_os = "macos")]
    hold_app_nap_exemption();

    let wake_app = app.clone();
    tauri::async_runtime::spawn(watch_wake(move || reconnect(&wake_app)));
    tauri::async_runtime::spawn(async move {
        let runtime = app.state::<LinkRuntime>();
        let credentials = || {
            let state = app.state::<StateStore>().get();
            state.server_url.zip(state.device_token)
        };
        let paused = || app.state::<StateStore>().get().ai_paused;
        let status_app = app.clone();
        let access_app = app.clone();
        let activity_app = app.clone();
        let tracked_app = app.clone();
        let tombstone_app = app.clone();
        let handler = Arc::new(
            StoreHandler::new(
                app.state::<Arc<Store>>().inner().clone(),
                APP_VERSION,
                move |required| set_status(&status_app, |s| s.update_required = required),
            )
            .with_embedder(embed::supervisor::query_embedder(&app))
            .with_rules(move || Rules::from_state(&access_app.state::<StateStore>().get()))
            .with_tracked_hash(move |hash| feeds::on_tracked_hash(&tracked_app, hash))
            .with_tombstoned(move |keys| {
                feeds::forget_uploads(&tombstone_app.state::<StateStore>(), &keys);
            })
            .with_activity(move |entry| record_activity(&activity_app, entry)),
        );
        supervise(
            credentials,
            paused,
            Signals {
                reset: &runtime.reconnect,
                changed: &runtime.changed,
            },
            APP_VERSION,
            Timing::default(),
            &handler,
            |event| report(&app, &event),
        )
        .await;
    });
}

fn report(app: &AppHandle, event: &LinkEvent) {
    let runtime = app.state::<LinkRuntime>();
    let mut status = runtime.status.lock().expect("link status lock poisoned");
    match event {
        LinkEvent::Unpaired => {
            *status = LinkStatus {
                state: "unpaired".into(),
                ..Default::default()
            }
        }
        LinkEvent::Paused => {
            *status = LinkStatus {
                state: "paused".into(),
                ..Default::default()
            }
        }
        LinkEvent::Connecting => status.state = "connecting".into(),
        LinkEvent::Online => {
            status.state = "online".into();
            status.connected_since = Some(now_unix_ms());
            status.last_error = None;
        }
        LinkEvent::Offline { error, .. } => {
            status.state = "offline".into();
            status.connected_since = None;
            if let Some(error) = error {
                eprintln!("device link: {error}");
                status.last_error = Some(error.clone());
            }
        }
        LinkEvent::Unauthorized => {
            status.state = "unauthorized".into();
            status.connected_since = None;
            status.last_error = Some(SessionError::Unauthorized.to_string());
        }
    }
    let snapshot = status.clone();
    drop(status);
    let _ = app.emit(LINK_STATUS_EVENT, snapshot);

    // Without the cloud heartbeat, a rejected upgrade is how a revoked device shows up.
    match event {
        LinkEvent::Unauthorized => set_status(app, |s| s.revoked = true),
        LinkEvent::Online => {
            set_status(app, |s| s.revoked = false);
            crate::sync::resend_access_soon(app);
        }
        _ => {}
    }
}

/// Keeps one session up for as long as there are credentials, redialing with backoff.
pub async fn supervise<H: Handler>(
    credentials: impl Fn() -> Option<(String, String)>,
    paused: impl Fn() -> bool,
    signals: Signals<'_>,
    app_version: &str,
    timing: Timing,
    handler: &Arc<H>,
    report: impl Fn(LinkEvent),
) {
    let reconnect = signals.reset;
    let mut failures: u32 = 0;
    loop {
        let Some((server_url, token)) = credentials() else {
            report(LinkEvent::Unpaired);
            reconnect.notified().await;
            continue;
        };
        if paused() {
            report(LinkEvent::Paused);
            reconnect.notified().await;
            continue;
        }

        report(LinkEvent::Connecting);
        let started = Instant::now();
        let outcome = match session::link_url(&server_url) {
            Ok(url) => {
                session::run(&url, &token, app_version, timing, signals, handler, || {
                    report(LinkEvent::Online);
                })
                .await
            }
            Err(error) => Err(error),
        };
        if started.elapsed() >= STABLE_SESSION {
            failures = 0;
        }

        let delay = match outcome {
            Ok(SessionEnd::Reset) => {
                failures = 0;
                continue;
            }
            Err(SessionError::Unauthorized) => {
                report(LinkEvent::Unauthorized);
                UNAUTHORIZED_RETRY
            }
            Ok(SessionEnd::Replaced) => {
                report(LinkEvent::Offline {
                    error: Some("replaced by another connection for this device".into()),
                    retry_in: REPLACED_RETRY,
                });
                REPLACED_RETRY
            }
            Ok(SessionEnd::ClosedByServer) => {
                failures += 1;
                let retry_in = backoff(failures);
                report(LinkEvent::Offline {
                    error: None,
                    retry_in,
                });
                retry_in
            }
            Err(error) => {
                failures += 1;
                let retry_in = backoff(failures);
                report(LinkEvent::Offline {
                    error: Some(error.to_string()),
                    retry_in,
                });
                retry_in
            }
        };

        tokio::select! {
            () = tokio::time::sleep(delay) => {}
            () = reconnect.notified() => failures = 0,
        }
    }
}

/// Exponential with jitter in [50%, 100%], so Macs that lose the server together don't redial together.
fn backoff(failures: u32) -> Duration {
    let exponential = BACKOFF_BASE.saturating_mul(1 << failures.saturating_sub(1).min(16));
    let capped = exponential.min(BACKOFF_MAX);
    let jitter = 0.5 + 0.5 * random_unit();
    capped.mul_f64(jitter)
}

#[allow(clippy::cast_precision_loss)]
fn random_unit() -> f64 {
    let bits = RandomState::new().build_hasher().finish();
    (bits >> 11) as f64 / (1u64 << 53) as f64
}

pub async fn watch_wake(on_wake: impl Fn()) {
    let mut mono = Instant::now();
    let mut wall = SystemTime::now();
    loop {
        tokio::time::sleep(WAKE_POLL).await;
        let (mono_now, wall_now) = (Instant::now(), SystemTime::now());
        let wall_elapsed = wall_now.duration_since(wall).unwrap_or_default();
        if wall_elapsed > mono_now.duration_since(mono) + WAKE_GAP {
            on_wake();
        }
        (mono, wall) = (mono_now, wall_now);
    }
}

/// Keeps App Nap from throttling the socket while still letting the Mac sleep.
#[cfg(target_os = "macos")]
fn hold_app_nap_exemption() {
    use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
    let activity = NSProcessInfo::processInfo().beginActivityWithOptions_reason(
        NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
        &NSString::from_str("Answering AI requests over the device link"),
    );
    // Held for the life of the process; ending it would re-enable App Nap.
    std::mem::forget(activity);
}

#[allow(clippy::cast_possible_truncation)]
fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::query::Counts;
    use session::ReplyError;
    use std::sync::Mutex as StdMutex;
    use tokio::net::TcpListener;

    struct NoMethods;

    impl Handler for NoMethods {
        fn index(&self) -> Option<Counts> {
            None
        }

        fn call(
            &self,
            method: &str,
            _: serde_json::Value,
        ) -> Result<serde_json::Value, ReplyError> {
            Err(ReplyError::unknown_method(method))
        }
    }

    #[test]
    fn backoff_grows_then_caps_with_jitter() {
        for _ in 0..50 {
            let first = backoff(1);
            assert!(first >= Duration::from_millis(500) && first <= Duration::from_secs(1));
            let fourth = backoff(4);
            assert!(fourth >= Duration::from_secs(4) && fourth <= Duration::from_secs(8));
            let late = backoff(30);
            assert!(late >= BACKOFF_MAX / 2 && late <= BACKOFF_MAX);
        }
    }

    #[tokio::test]
    async fn redials_after_the_server_drops_the_socket() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server_url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let (tcp, _) = listener.accept().await.unwrap();
                let ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                drop(ws);
            }
        });

        let events = Arc::new(StdMutex::new(Vec::new()));
        let sink = events.clone();
        let (reconnect, changed) = (Notify::new(), Notify::new());
        let timing = Timing {
            connect_timeout: Duration::from_secs(2),
            liveness: Duration::from_secs(5),
        };
        let handler = Arc::new(NoMethods);
        let supervisor = supervise(
            || Some((server_url.clone(), "dev_test".into())),
            || false,
            Signals {
                reset: &reconnect,
                changed: &changed,
            },
            "0.0.0",
            timing,
            &handler,
            move |event| sink.lock().unwrap().push(event),
        );
        let _ = tokio::time::timeout(Duration::from_secs(3), supervisor).await;

        let events = events.lock().unwrap();
        let online = events.iter().filter(|e| **e == LinkEvent::Online).count();
        assert!(online >= 2, "expected a redial, got {events:?}");
    }

    #[tokio::test]
    async fn waits_for_credentials_before_dialing() {
        let (reconnect, changed) = (Notify::new(), Notify::new());
        let events = Arc::new(StdMutex::new(Vec::new()));
        let sink = events.clone();
        let handler = Arc::new(NoMethods);
        let supervisor = supervise(
            || None,
            || false,
            Signals {
                reset: &reconnect,
                changed: &changed,
            },
            "0.0.0",
            Timing::default(),
            &handler,
            move |event| sink.lock().unwrap().push(event),
        );
        let _ = tokio::time::timeout(Duration::from_millis(200), supervisor).await;
        assert_eq!(*events.lock().unwrap(), vec![LinkEvent::Unpaired]);
    }

    #[tokio::test]
    async fn stays_closed_while_paused_and_dials_once_resumed() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server_url = format!("http://{}", listener.local_addr().unwrap());
        let accepted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = accepted.clone();
        tokio::spawn(async move {
            loop {
                let (tcp, _) = listener.accept().await.unwrap();
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                tokio::time::sleep(Duration::from_secs(5)).await;
                drop(ws);
            }
        });

        let paused = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let (reconnect, changed) = (Notify::new(), Notify::new());
        let events = Arc::new(StdMutex::new(Vec::new()));
        let sink = events.clone();
        let handler = Arc::new(NoMethods);
        let is_paused = paused.clone();
        let supervisor = supervise(
            || Some((server_url.clone(), "dev_test".into())),
            move || is_paused.load(std::sync::atomic::Ordering::SeqCst),
            Signals {
                reset: &reconnect,
                changed: &changed,
            },
            "0.0.0",
            Timing::default(),
            &handler,
            move |event| sink.lock().unwrap().push(event),
        );
        let driver = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(*events.lock().unwrap(), vec![LinkEvent::Paused]);
            assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 0);

            paused.store(false, std::sync::atomic::Ordering::SeqCst);
            reconnect.notify_one();
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(events.lock().unwrap().last(), Some(&LinkEvent::Online));

            paused.store(true, std::sync::atomic::Ordering::SeqCst);
            reconnect.notify_one();
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(events.lock().unwrap().last(), Some(&LinkEvent::Paused));
            assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 1);
        };
        tokio::select! {
            () = driver => {}
            () = supervisor => unreachable!("the supervisor never returns"),
        }
    }
}
