//! One WebSocket session with the server: connect, say hello, answer requests
//! until the socket closes, goes silent, or the caller asks for a reconnect.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::USER_AGENT;
use tokio_tungstenite::tungstenite::http::{HeaderValue, StatusCode};
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::feeds::FeedHeads;
use crate::store::query::Counts;

pub const PROTOCOL_VERSION: u32 = 2;
pub const CAPABILITIES: &[&str] = &[
    "ping",
    "server.info",
    "directory.list",
    "messages.range",
    "grep",
    "retrieve",
    "feed.changes",
];
/// Sent by the server when a newer connection with the same device token takes over.
const REPLACED_CLOSE_CODE: u16 = 4001;

#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub connect_timeout: Duration,
    /// The server pings every 25s, so this much silence means a dead socket.
    pub liveness: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(15),
            liveness: Duration::from_secs(60),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("device token rejected")]
    Unauthorized,
    #[error("connect timed out")]
    ConnectTimeout,
    #[error("no frames for {0:?}")]
    Silent(Duration),
    #[error(transparent)]
    WebSocket(#[from] tungstenite::Error),
    #[error("invalid link url: {0}")]
    InvalidUrl(String),
    #[error("device token is not a valid header value")]
    InvalidToken,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SessionEnd {
    ClosedByServer,
    /// Another process connected with the same device token.
    Replaced,
    Reset,
}

#[derive(Deserialize)]
struct Request {
    id: String,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Reply {
    Result { id: String, result: Value },
    Error { id: String, error: ReplyError },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReplyError {
    pub code: &'static str,
    pub message: String,
}

impl ReplyError {
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self {
            code: "invalid_params",
            message: message.into(),
        }
    }

    pub fn unknown_method(method: &str) -> Self {
        Self {
            code: "unknown_method",
            message: format!("unknown method {method}"),
        }
    }

    pub fn rate_limited() -> Self {
        Self {
            code: "rate_limited",
            message: "too many requests; try again shortly".into(),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            code: "internal",
            message: message.into(),
        }
    }
}

/// Answers every method except `ping`. Both calls run on the blocking pool.
pub trait Handler: Send + Sync + 'static {
    /// Index size for `hello`; `None` leaves it out.
    fn index(&self) -> Option<Counts>;
    /// Whether this Mac also uploads messages, for `hello`; `None` leaves it out.
    fn cloud_storage(&self) -> Option<bool> {
        None
    }
    /// Brings the feeds up to date. Runs after `hello`, beside requests, so it may wait on the store.
    fn reconcile_feeds(&self) {}
    /// Each feed's position, for `hello` and `changed`; `None` leaves it out.
    fn feeds(&self) -> Option<FeedHeads> {
        None
    }
    fn call(&self, method: &str, params: Value) -> Result<Value, ReplyError>;
}

#[derive(Clone, Copy)]
pub struct Signals<'a> {
    /// Drops the session so the caller can dial again.
    pub reset: &'a Notify,
    /// A feed may have moved. Signal with `notify_waiters`, so a closed link replays nothing later.
    pub changed: &'a Notify,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Hello<'a> {
    app_version: &'a str,
    protocol_version: u32,
    capabilities: &'a [&'a str],
    #[serde(skip_serializing_if = "Option::is_none")]
    index: Option<Counts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cloud_storage: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    feeds: Option<FeedHeads>,
}

/// `https://overlook.sh` -> `wss://overlook.sh/api/device/link`.
pub fn link_url(server_url: &str) -> Result<String, SessionError> {
    let base = server_url.trim_end_matches('/');
    let rest = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        return Err(SessionError::InvalidUrl(server_url.to_owned()));
    };
    Ok(format!("{rest}/api/device/link"))
}

async fn connect(
    url: &str,
    device_token: &str,
    app_version: &str,
    connect_timeout: Duration,
) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>, SessionError> {
    let mut request = url.into_client_request()?;
    let headers = request.headers_mut();
    headers.insert(
        "x-device-token",
        HeaderValue::from_str(device_token).map_err(|_| SessionError::InvalidToken)?,
    );
    if let Ok(agent) = HeaderValue::from_str(&format!("Overlook/{app_version}")) {
        headers.insert(USER_AGENT, agent);
    }

    let (socket, _) =
        tokio::time::timeout(connect_timeout, tokio_tungstenite::connect_async(request))
            .await
            .map_err(|_| SessionError::ConnectTimeout)?
            .map_err(|error| match error {
                tungstenite::Error::Http(response)
                    if response.status() == StatusCode::UNAUTHORIZED =>
                {
                    SessionError::Unauthorized
                }
                other => SessionError::WebSocket(other),
            })?;
    Ok(socket)
}

pub async fn run<H: Handler>(
    url: &str,
    device_token: &str,
    app_version: &str,
    timing: Timing,
    signals: Signals<'_>,
    handler: &Arc<H>,
    on_open: impl FnOnce(),
) -> Result<SessionEnd, SessionError> {
    let socket = connect(url, device_token, app_version, timing.connect_timeout).await?;
    let (mut sink, mut stream) = socket.split();

    // Armed before the feeds are read, so a change after that read still sends `changed`.
    let changed = signals.changed.notified();
    tokio::pin!(changed);

    // Read-only, so `hello` never waits behind an ingest holding the writer.
    let (index, cloud_storage, feeds) = {
        let handler = handler.clone();
        tokio::task::spawn_blocking(move || {
            (handler.index(), handler.cloud_storage(), handler.feeds())
        })
        .await
        .unwrap_or_default()
    };
    let hello = serde_json::json!({
        "method": "hello",
        "params": Hello {
            app_version,
            protocol_version: PROTOCOL_VERSION,
            capabilities: CAPABILITIES,
            index,
            cloud_storage,
            feeds: feeds.clone(),
        },
    });
    sink.send(Message::text(hello.to_string())).await?;
    on_open();
    let mut announced = feeds;

    let reconcile = {
        let handler = handler.clone();
        tokio::task::spawn_blocking(move || handler.reconcile_feeds())
    };
    tokio::pin!(reconcile);
    let mut reconciled = false;

    loop {
        let frame = tokio::select! {
            // Reset first: after a pause, nothing queued behind it may be answered.
            biased;
            () = signals.reset.notified() => {
                let _ = sink.close().await;
                return Ok(SessionEnd::Reset);
            }
            _ = &mut reconcile, if !reconciled => {
                reconciled = true;
                announce(handler, &mut sink, &mut announced).await?;
                continue;
            }
            () = &mut changed => {
                changed.set(signals.changed.notified());
                announce(handler, &mut sink, &mut announced).await?;
                continue;
            }
            frame = tokio::time::timeout(timing.liveness, stream.next()) => frame,
        };
        let Ok(frame) = frame else {
            return Err(SessionError::Silent(timing.liveness));
        };
        match frame {
            Some(Ok(Message::Close(Some(frame))))
                if u16::from(frame.code) == REPLACED_CLOSE_CODE =>
            {
                return Ok(SessionEnd::Replaced);
            }
            None | Some(Ok(Message::Close(_))) => return Ok(SessionEnd::ClosedByServer),
            Some(Err(error)) => return Err(error.into()),
            Some(Ok(Message::Text(text))) => {
                let reply = tokio::select! {
                    biased;
                    () = signals.reset.notified() => {
                        let _ = sink.close().await;
                        return Ok(SessionEnd::Reset);
                    }
                    reply = handle_text(&text, handler) => reply,
                };
                if let Some(reply) = reply {
                    sink.send(Message::text(reply)).await?;
                }
            }
            // tungstenite queues pongs itself; they flush on the next send.
            Some(Ok(Message::Ping(_))) => sink.flush().await?,
            Some(Ok(_)) => {}
        }
    }
}

/// Sends `changed` when a feed's head differs from the last one the server heard.
async fn announce<H: Handler, S>(
    handler: &Arc<H>,
    sink: &mut S,
    announced: &mut Option<FeedHeads>,
) -> Result<(), SessionError>
where
    S: futures_util::Sink<Message, Error = tungstenite::Error> + Unpin,
{
    let handler = handler.clone();
    let feeds = tokio::task::spawn_blocking(move || handler.feeds())
        .await
        .unwrap_or_default();
    if let Some(feeds) = feeds.filter(|feeds| announced.as_ref() != Some(feeds)) {
        let frame = serde_json::json!({"method": "changed", "params": {"feeds": &feeds}});
        sink.send(Message::text(frame.to_string())).await?;
        *announced = Some(feeds);
    }
    Ok(())
}

async fn handle_text<H: Handler>(text: &str, handler: &Arc<H>) -> Option<String> {
    let Request { id, method, params } = serde_json::from_str(text).ok()?;
    let outcome = if method == "ping" {
        Ok(serde_json::json!({}))
    } else {
        let handler = handler.clone();
        tokio::task::spawn_blocking(move || handler.call(&method, params))
            .await
            .unwrap_or_else(|_| Err(ReplyError::internal("request handler panicked")))
    };
    let reply = match outcome {
        Ok(result) => Reply::Result { id, result },
        Err(error) => Reply::Error { id, error },
    };
    serde_json::to_string(&reply).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::handshake::server::{
        ErrorResponse, Request as HandshakeRequest, Response as HandshakeResponse,
    };

    const TOKEN: &str = "dev_test";

    /// Echoes `echo`, fails `boom`, and rejects everything else.
    #[derive(Default)]
    struct TestHandler {
        head: std::sync::atomic::AtomicI64,
    }

    impl Handler for TestHandler {
        fn index(&self) -> Option<Counts> {
            Some(Counts {
                chats: 3,
                messages: 40,
                chunks: 9,
                embedded: 4,
            })
        }

        fn feeds(&self) -> Option<FeedHeads> {
            let head = crate::store::feed::FeedHead {
                epoch: "e1".into(),
                head: self.head.load(std::sync::atomic::Ordering::SeqCst),
            };
            Some(FeedHeads::from([("test.feed".into(), head)]))
        }

        fn call(&self, method: &str, params: Value) -> Result<Value, ReplyError> {
            match method {
                "echo" => Ok(params),
                "boom" => panic!("handler bug"),
                _ => Err(ReplyError::unknown_method(method)),
            }
        }
    }

    fn handler() -> Arc<TestHandler> {
        Arc::new(TestHandler::default())
    }

    fn signals<'a>(reset: &'a Notify, changed: &'a Notify) -> Signals<'a> {
        Signals { reset, changed }
    }

    async fn next_json(ws: &mut WebSocketStream<TcpStream>) -> Value {
        serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap()
    }

    fn fast() -> Timing {
        Timing {
            connect_timeout: Duration::from_secs(2),
            liveness: Duration::from_millis(300),
        }
    }

    #[allow(clippy::result_large_err)]
    fn check_token(
        request: &HandshakeRequest,
        response: HandshakeResponse,
    ) -> Result<HandshakeResponse, ErrorResponse> {
        if request
            .headers()
            .get("x-device-token")
            .map(HeaderValue::as_bytes)
            == Some(TOKEN.as_bytes())
        {
            return Ok(response);
        }
        let mut rejection = ErrorResponse::new(None);
        *rejection.status_mut() = StatusCode::UNAUTHORIZED;
        Err(rejection)
    }

    async fn listen() -> (TcpListener, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/api/device/link", listener.local_addr().unwrap());
        (listener, url)
    }

    #[test]
    fn link_url_maps_scheme_and_path() {
        assert_eq!(
            link_url("https://overlook.sh/").unwrap(),
            "wss://overlook.sh/api/device/link"
        );
        assert_eq!(
            link_url("http://localhost:3002").unwrap(),
            "ws://localhost:3002/api/device/link"
        );
        assert!(link_url("ftp://x").is_err());
    }

    #[tokio::test]
    async fn replies_to_requests_and_rejects_unknown_methods() {
        let handler = handler();
        let reply = |text: &'static str| {
            let handler = handler.clone();
            async move {
                let reply = handle_text(text, &handler).await.unwrap();
                serde_json::from_str::<Value>(&reply).unwrap()
            }
        };

        let ping = reply(r#"{"id":"1","method":"ping"}"#).await;
        assert_eq!(ping, serde_json::json!({"id": "1", "result": {}}));

        let echo = reply(r#"{"id":"2","method":"echo","params":[1]}"#).await;
        assert_eq!(echo["result"], serde_json::json!([1]));

        let unknown = reply(r#"{"id":"3","method":"nope"}"#).await;
        assert_eq!(unknown["error"]["code"], "unknown_method");

        let panicked = reply(r#"{"id":"4","method":"boom"}"#).await;
        assert_eq!(panicked["error"]["code"], "internal");

        assert!(handle_text("not json", &handler).await.is_none());
    }

    #[tokio::test]
    async fn sends_hello_then_answers_server_requests() {
        let (listener, url) = listen().await;
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_hdr_async(tcp, check_token)
                .await
                .unwrap();
            let hello = next_json(&mut ws).await;
            assert_eq!(hello["method"], "hello");
            assert_eq!(hello["params"]["protocolVersion"], 2);
            assert_eq!(
                hello["params"]["capabilities"],
                serde_json::json!(CAPABILITIES)
            );
            assert_eq!(
                hello["params"]["index"],
                serde_json::json!({"chats": 3, "messages": 40, "chunks": 9, "embedded": 4})
            );

            ws.send(Message::text(
                r#"{"id":"7","method":"echo","params":{"a":1}}"#,
            ))
            .await
            .unwrap();
            let reply = next_json(&mut ws).await;
            assert_eq!(reply, serde_json::json!({"id": "7", "result": {"a": 1}}));
            ws.close(None).await.unwrap();
        });

        let (reset, changed) = (Notify::new(), Notify::new());
        let mut opened = false;
        let end = run(
            &url,
            TOKEN,
            "0.0.0",
            fast(),
            signals(&reset, &changed),
            &handler(),
            || opened = true,
        )
        .await
        .unwrap();
        assert!(opened);
        assert_eq!(end, SessionEnd::ClosedByServer);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn sends_changed_once_per_moved_head_while_open() {
        let (listener, url) = listen().await;
        let changed = Arc::new(Notify::new());
        // A change before the session opens must not be replayed into it.
        changed.notify_waiters();

        let handler = handler();
        let feeds = handler.clone();
        let trigger = changed.clone();
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_hdr_async(tcp, check_token)
                .await
                .unwrap();
            let hello = next_json(&mut ws).await;
            assert_eq!(
                hello["params"]["feeds"],
                serde_json::json!({"test.feed": {"epoch": "e1", "head": 0}})
            );

            ws.send(Message::text(r#"{"id":"1","method":"ping"}"#))
                .await
                .unwrap();
            assert_eq!(next_json(&mut ws).await["id"], "1");

            feeds.head.store(3, std::sync::atomic::Ordering::SeqCst);
            trigger.notify_waiters();
            assert_eq!(
                next_json(&mut ws).await,
                serde_json::json!({
                    "method": "changed",
                    "params": {"feeds": {"test.feed": {"epoch": "e1", "head": 3}}},
                })
            );

            // The head did not move, so this signal sends nothing.
            trigger.notify_waiters();
            tokio::time::sleep(Duration::from_millis(50)).await;
            feeds.head.store(4, std::sync::atomic::Ordering::SeqCst);
            trigger.notify_waiters();
            assert_eq!(
                next_json(&mut ws).await["params"]["feeds"]["test.feed"]["head"],
                4
            );

            ws.send(Message::text(r#"{"id":"2","method":"ping"}"#))
                .await
                .unwrap();
            assert_eq!(next_json(&mut ws).await["id"], "2");
            ws.close(None).await.unwrap();
        });

        let reset = Notify::new();
        let end = run(
            &url,
            TOKEN,
            "0.0.0",
            fast(),
            signals(&reset, &changed),
            &handler,
            || {},
        )
        .await
        .unwrap();
        assert_eq!(end, SessionEnd::ClosedByServer);
        server.await.unwrap();
    }

    /// Blocks `block` until released, so a pause can arrive while it runs.
    struct Blocking {
        entered: std::sync::mpsc::Sender<()>,
        release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl Handler for Blocking {
        fn index(&self) -> Option<Counts> {
            None
        }

        fn call(&self, method: &str, params: Value) -> Result<Value, ReplyError> {
            if method == "block" {
                self.entered.send(()).unwrap();
                self.release.lock().unwrap().recv().unwrap();
            }
            Ok(params)
        }
    }

    #[tokio::test]
    async fn nothing_is_answered_after_a_pause() {
        let (listener, url) = listen().await;
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_hdr_async(tcp, check_token)
                .await
                .unwrap();
            assert_eq!(next_json(&mut ws).await["method"], "hello");
            for id in ["1", "2", "3"] {
                let method = if id == "1" { "block" } else { "echo" };
                let request = serde_json::json!({"id": id, "method": method, "params": {}});
                ws.send(Message::text(request.to_string())).await.unwrap();
            }
            let mut answered = Vec::new();
            while let Some(Ok(message)) = ws.next().await {
                if let Message::Text(text) = message {
                    answered.push(text.to_string());
                }
            }
            answered
        });

        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let handler = Arc::new(Blocking {
            entered: entered_tx,
            release: std::sync::Mutex::new(release_rx),
        });
        let (reset, changed) = (Notify::new(), Notify::new());
        let pause = async {
            tokio::task::spawn_blocking(move || entered_rx.recv().unwrap())
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            reset.notify_one();
            tokio::time::sleep(Duration::from_millis(50)).await;
            release_tx.send(()).unwrap();
        };
        let session = run(
            &url,
            TOKEN,
            "0.0.0",
            Timing::default(),
            signals(&reset, &changed),
            &handler,
            || {},
        );
        let ((), end) = tokio::join!(pause, session);
        assert_eq!(end.unwrap(), SessionEnd::Reset);
        assert_eq!(server.await.unwrap(), Vec::<String>::new());
    }

    #[tokio::test]
    async fn rejected_token_is_unauthorized() {
        let (listener, url) = listen().await;
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let _ = tokio_tungstenite::accept_hdr_async(tcp, check_token).await;
        });
        let (reset, changed) = (Notify::new(), Notify::new());
        let error = run(
            &url,
            "dev_wrong",
            "0.0.0",
            fast(),
            signals(&reset, &changed),
            &handler(),
            || {},
        )
        .await
        .unwrap_err();
        assert!(matches!(error, SessionError::Unauthorized), "{error:?}");
    }

    #[tokio::test]
    async fn silent_server_ends_the_session() {
        let (listener, url) = listen().await;
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_hdr_async(tcp, check_token)
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_secs(2)).await;
            drop(ws);
        });
        let (reset, changed) = (Notify::new(), Notify::new());
        let error = run(
            &url,
            TOKEN,
            "0.0.0",
            fast(),
            signals(&reset, &changed),
            &handler(),
            || {},
        )
        .await
        .unwrap_err();
        assert!(matches!(error, SessionError::Silent(_)), "{error:?}");
        server.abort();
    }

    #[tokio::test]
    async fn reset_closes_the_session() {
        let (listener, url) = listen().await;
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_hdr_async(tcp, check_token)
                .await
                .unwrap();
            while let Some(Ok(message)) = ws.next().await {
                if message.is_close() {
                    return true;
                }
            }
            false
        });
        let reset = Arc::new(Notify::new());
        let changed = Notify::new();
        let trigger = reset.clone();
        let end = run(
            &url,
            TOKEN,
            "0.0.0",
            fast(),
            signals(&reset, &changed),
            &handler(),
            move || trigger.notify_one(),
        )
        .await
        .unwrap();
        assert_eq!(end, SessionEnd::Reset);
        assert!(server.await.unwrap(), "server should see a close frame");
    }
}
