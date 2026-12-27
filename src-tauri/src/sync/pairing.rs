//! Device-flow pairing: request a code, send the user to the server to approve,
//! poll for the session token, then trade it for a long-lived device token.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::activity::ActivityLog;
use crate::chatdb;
use crate::platform;
use crate::server;
use crate::state::{account_fingerprint, forget_chunk_acks, signed_in, StateStore};
use crate::store::{feed, Store};
use crate::sync::api::{DeviceCodeResponse, ServerClient, TokenPoll};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The server picks these; an unbounded value would overflow `Instant` and abort the app.
const MAX_EXPIRES_IN_SECS: u64 = 60 * 60;
const MAX_INTERVAL_SECS: u64 = 60;

const CANCELLED: &str = "Sign-in was cancelled";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingInfo {
    pub user_code: String,
    pub verification_uri: String,
}

pub struct PendingPairing {
    attempt: u64,
    server_url: String,
    device_code: String,
    interval: Duration,
    expires_at: Instant,
}

#[derive(Default)]
struct SessionState {
    /// Bumped by every start and cancel, which makes earlier attempts stale.
    attempt: u64,
    pending: Option<PendingPairing>,
    registering: bool,
}

#[derive(Default)]
pub struct PairingSession(Mutex<SessionState>);

impl PairingSession {
    fn state(&self) -> MutexGuard<'_, SessionState> {
        self.0.lock().expect("pairing lock poisoned")
    }

    fn begin(&self, server_url: String, code: DeviceCodeResponse) {
        let mut state = self.state();
        state.attempt += 1;
        state.registering = false;
        state.pending = Some(PendingPairing {
            attempt: state.attempt,
            server_url,
            device_code: code.device_code,
            interval: Duration::from_secs(code.interval.unwrap_or(5).min(MAX_INTERVAL_SECS)),
            expires_at: Instant::now()
                + Duration::from_secs(code.expires_in.unwrap_or(900).min(MAX_EXPIRES_IN_SECS)),
        });
    }

    fn is_current(&self, attempt: u64) -> bool {
        self.state().attempt == attempt
    }

    /// Registering makes this the account's active Mac, so nothing can cancel after this.
    fn begin_registering(&self, attempt: u64) -> Result<(), String> {
        let mut state = self.state();
        if state.attempt != attempt {
            return Err(CANCELLED.into());
        }
        state.registering = true;
        Ok(())
    }

    /// False once this Mac is being registered: the sign-in then completes.
    pub fn cancel(&self) -> bool {
        let mut state = self.state();
        if state.registering {
            return false;
        }
        state.attempt += 1;
        state.pending = None;
        true
    }
}

pub fn start(app: &AppHandle, server_url: &str) -> Result<PairingInfo, String> {
    let server_url = server::normalize(server_url).map_err(|e| e.to_string())?;
    let client = ServerClient::new(&server_url)?;
    let code = client.device_code()?;

    let verification_uri = server::page(
        &server_url,
        code.verification_uri_complete
            .as_deref()
            .unwrap_or(&code.verification_uri),
    )
    .map_err(|e| e.to_string())?;

    let user_code = code.user_code.clone();
    app.state::<PairingSession>().begin(server_url, code);

    let _ = platform::open_url(&verification_uri);

    Ok(PairingInfo {
        user_code,
        verification_uri,
    })
}

/// Polls until the user approves, then claims the attempt so it can no longer be cancelled.
fn wait_for_approval(
    client: &ServerClient,
    session: &PairingSession,
    pending: &PendingPairing,
) -> Result<String, String> {
    let mut interval = pending.interval;
    loop {
        if Instant::now() >= pending.expires_at {
            return Err("Pairing code expired. Try again.".into());
        }
        std::thread::sleep(interval);
        if !session.is_current(pending.attempt) {
            return Err(CANCELLED.into());
        }

        match client.poll_device_token(&pending.device_code)? {
            TokenPoll::Approved { session_token } => {
                session.begin_registering(pending.attempt)?;
                return Ok(session_token);
            }
            TokenPoll::Pending => {}
            TokenPoll::SlowDown => interval += Duration::from_secs(5),
            TokenPoll::Failed(reason) => return Err(reason),
        }
    }
}

/// Block until the user approves or the code expires, then register the device
/// and persist credentials. Runs on a blocking thread.
pub fn wait(app: &AppHandle) -> Result<(), String> {
    let session = app.state::<PairingSession>();
    let pending = session
        .state()
        .pending
        .take()
        .ok_or("No pairing in progress")?;

    let client = ServerClient::new(&pending.server_url)?;
    let session_token = wait_for_approval(&client, &session, &pending)?;
    let registered = register(app, &client, &pending, &session_token);
    session.state().registering = false;
    registered
}

fn register(
    app: &AppHandle,
    client: &ServerClient,
    pending: &PendingPairing,
    session_token: &str,
) -> Result<(), String> {
    let hostname = gethostname::gethostname().to_string_lossy().to_string();
    let registered = client.register(session_token, &hostname, APP_VERSION)?;

    // Sign-in isn't complete without knowing who signed in.
    let account = client.me(&registered.token)?;

    // A fresh pairing starts the ongoing cursor at "now" (history arrives via
    // per-chat backfill); a re-pair keeps its watermark so the offline gap
    // replays through the drain.
    let watermark = chatdb::connect()
        .and_then(|conn| chatdb::sync_queries::max_message_row_id(&conn))
        .ok();

    let fingerprint = account
        .id
        .as_deref()
        .map(|id| account_fingerprint(&pending.server_url, id));
    let mut reset = false;
    let store = app.state::<StateStore>();
    store.update(|s| {
        reset = signed_in(s, fingerprint);
        s.server_url = Some(pending.server_url.clone());
        s.device_token = Some(registered.token.clone());
        s.device_id = Some(registered.device_id.clone());
        s.account = Some(account.clone());
        s.watermark = s.watermark.or(watermark);
        s.sent_chats.clear();
        s.backfill.clear();
        forget_chunk_acks(s, None);
        s.tracked_handles.clear();
        s.tracked_chat_guids.clear();
        s.hidden_handles.clear();
        s.removed_chat_guids.clear();
        s.tracked_handles_hash = None;
        s.access_acked = None;
        s.access_unknown = true;
        s.cloud_storage_picked = false;
    });
    if reset {
        if let Err(error) = app.state::<ActivityLog>().clear() {
            eprintln!("could not delete the AI activity: {error}");
        }
        if let Err(error) = app.state::<Arc<Store>>().write(feed::reset) {
            eprintln!("could not reset the feeds: {error}");
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;

    use super::*;

    const PENDING: &str = r#"{"error":"authorization_pending"}"#;
    const APPROVED: &str = r#"{"access_token":"session"}"#;

    /// Answers one poll per body, calling `before_reply` with its index first.
    fn server(
        bodies: Vec<&'static str>,
        before_reply: impl Fn(usize) + Send + 'static,
    ) -> ServerClient {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        std::thread::spawn(move || {
            for (index, body) in bodies.into_iter().enumerate() {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).expect("header");
                    if line.trim_end().is_empty() {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().expect("length");
                    }
                }
                reader.read_exact(&mut vec![0; length]).expect("body");
                before_reply(index);
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                    body.len()
                )
                .expect("reply");
            }
        });
        ServerClient::new(&base).expect("client")
    }

    fn begin(session: &PairingSession) -> PendingPairing {
        begin_with(session, 0, 30)
    }

    fn begin_with(session: &PairingSession, interval: u64, expires_in: u64) -> PendingPairing {
        session.begin(
            String::new(),
            DeviceCodeResponse {
                device_code: "device".into(),
                user_code: "ABCD".into(),
                verification_uri: String::new(),
                verification_uri_complete: None,
                interval: Some(interval),
                expires_in: Some(expires_in),
            },
        );
        session.state().pending.take().expect("pending")
    }

    #[test]
    fn huge_server_values_are_capped() {
        let pending = begin_with(&PairingSession::default(), u64::MAX, u64::MAX);
        assert_eq!(pending.interval, Duration::from_secs(MAX_INTERVAL_SECS));
        assert!(pending.expires_at <= Instant::now() + Duration::from_secs(MAX_EXPIRES_IN_SECS));
    }

    #[test]
    fn approval_signs_in_and_can_no_longer_be_cancelled() {
        let session = PairingSession::default();
        let pending = begin(&session);
        let client = server(vec![PENDING, APPROVED], |_| {});

        let token = wait_for_approval(&client, &session, &pending);
        assert_eq!(token.as_deref(), Ok("session"));
        assert!(!session.cancel());
    }

    #[test]
    fn an_approval_that_arrives_after_cancelling_is_ignored() {
        let session = Arc::new(PairingSession::default());
        let pending = begin(&session);
        let cancelling = Arc::clone(&session);
        let client = server(vec![PENDING, APPROVED], move |index| {
            if index == 1 {
                assert!(cancelling.cancel());
            }
        });

        let result = wait_for_approval(&client, &session, &pending);
        assert_eq!(result, Err(CANCELLED.into()));
        assert!(!session.state().registering);
    }

    #[test]
    fn signing_in_again_after_cancelling_works() {
        let session = PairingSession::default();
        let first = begin(&session);
        assert!(session.cancel());
        let second = begin(&session);
        let client = server(vec![APPROVED], |_| {});

        let stale = wait_for_approval(&client, &session, &first);
        assert_eq!(stale, Err(CANCELLED.into()));
        let token = wait_for_approval(&client, &session, &second);
        assert_eq!(token.as_deref(), Ok("session"));
    }
}
