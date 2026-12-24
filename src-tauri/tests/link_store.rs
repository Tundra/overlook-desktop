//! The device link answering from a real store: a synthetic `chat.db`, one
//! ingest pass, then the server side of the WebSocket driven by hand.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crm_desktop_lib::addressbook::Names;
use crm_desktop_lib::feeds;
use crm_desktop_lib::link::methods::{QueryEmbedder, StoreHandler};
use crm_desktop_lib::link::session::{Handler, Signals, Timing};
use crm_desktop_lib::link::{supervise, LinkEvent};
use crm_desktop_lib::rules::Rules;
use crm_desktop_lib::store::chunk;
use crm_desktop_lib::store::Store;
use futures_util::{SinkExt, StreamExt};
use rusqlite::Connection;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

mod common;

const DIRECT: &str = "iMessage;-;+15551234567";
const GROUP: &str = "iMessage;+;chat999";

fn chat_db() -> Connection {
    let conn = common::empty_chat_db();
    conn.execute_batch(&format!(
        "INSERT INTO handle (ROWID, id) VALUES (1, '+15551234567'), (2, '+15559876543');
         INSERT INTO chat (ROWID, guid, chat_identifier, display_name, style, group_id) VALUES
            (1, '{DIRECT}', '+15551234567', NULL, 45, NULL),
            (2, '{GROUP}', 'chat999', 'Weekend Plans', 43, 'B-EPOCH');
         INSERT INTO chat_handle_join (chat_id, handle_id) VALUES (1, 1), (2, 1), (2, 2);
         INSERT INTO message (ROWID, guid, text, date, is_from_me, handle_id) VALUES
            (1, 'm1', 'hey there', 700000000, 0, 1),
            (2, 'm2', 'Dinner at Giovanni''s?', 700000060, 1, 1),
            (3, 'm3', 'trail or beach?', 700000120, 0, 2);
         INSERT INTO chat_message_join (chat_id, message_id, message_date) VALUES
            (1, 1, 700000000), (1, 2, 700000060), (2, 3, 700000120);"
    ))
    .expect("seed");
    conn
}

/// Both chats are added, so both are in the `imessage.stats` feed.
fn rules() -> Rules {
    Rules {
        added_handles: ["+15551234567".into()].into(),
        ..Rules::default()
    }
}

fn names() -> Names {
    Names::from([("+15551234567".to_string(), "Ada Lovelace".to_string())])
}

struct Fixture {
    chat_db: Connection,
    store: Arc<Store>,
    update_required: Arc<AtomicBool>,
    handler: Arc<StoreHandler>,
    _dir: TempDir,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let chat_db = chat_db();
    let store = Arc::new(Store::open(dir.path().join("overlook.db")).expect("open store"));
    store.ingest(&chat_db, &names()).expect("ingest");

    let update_required = Arc::new(AtomicBool::new(false));
    let flag = update_required.clone();
    let handler = Arc::new(
        StoreHandler::new(store.clone(), "0.10.0", move |required| {
            flag.store(required, Ordering::SeqCst);
        })
        .with_rules(rules),
    );
    Fixture {
        chat_db,
        store,
        update_required,
        handler,
        _dir: dir,
    }
}

/// Embeds every query as the same unit vector, or fails when told to.
struct FakeEmbedder {
    fail: bool,
}

impl QueryEmbedder for FakeEmbedder {
    fn model(&self) -> &'static str {
        "test-model"
    }

    fn embed_query(&self, _query: &str) -> Result<Vec<f32>, String> {
        if self.fail {
            Err("model not downloaded".into())
        } else {
            Ok(vec![1.0, 0.0])
        }
    }
}

#[test]
fn retrieve_reports_what_the_vector_leg_could_do() {
    let fixture = fixture();
    let with = |fail: bool| {
        StoreHandler::new(fixture.store.clone(), "0.10.0", |_| {})
            .with_embedder(Arc::new(FakeEmbedder { fail }))
    };
    let params = json!({"query": "dinner beach"});

    let keyword_only = fixture
        .handler
        .call("retrieve", params.clone())
        .expect("retrieve");
    assert_eq!(keyword_only["vector"], "unavailable");
    let candidates = keyword_only["candidates"].as_array().expect("candidates");
    assert_eq!(candidates.len(), 2);
    assert!(candidates.iter().all(|c| c.get("vectorRank").is_none()));
    assert_eq!(keyword_only["chats"].as_array().expect("chats").len(), 2);
    assert!(keyword_only["chats"][0].get("lastPreview").is_none());

    assert_eq!(
        with(true)
            .call("retrieve", params.clone())
            .expect("retrieve")["vector"],
        "unavailable"
    );
    assert_eq!(
        with(false)
            .call("retrieve", params.clone())
            .expect("retrieve")["vector"],
        "indexing"
    );

    let pending = fixture
        .store
        .read(|conn| chunk::pending(conn, "test-model", 10))
        .expect("pending");
    let vectors: Vec<(i64, Vec<f32>)> = pending.iter().map(|p| (p.id, vec![1.0, 0.0])).collect();
    fixture
        .store
        .write(|conn| chunk::save_embeddings(conn, "test-model", &vectors))
        .expect("save");
    let indexed = with(false).call("retrieve", params).expect("retrieve");
    assert_eq!(indexed["vector"], "ok");
    assert!(indexed["candidates"]
        .as_array()
        .expect("candidates")
        .iter()
        .all(|c| c["vectorRank"].is_number() && c["keywordRank"].is_number()));
}

fn error_code(result: Result<Value, crm_desktop_lib::link::session::ReplyError>) -> &'static str {
    result.expect_err("expected an error").code
}

#[test]
fn methods_answer_from_the_store() {
    let fixture = fixture();
    let call = |method: &str, params: Value| fixture.handler.call(method, params).expect(method);

    let directory = call("directory.list", Value::Null);
    assert_eq!(directory["total"], 2);
    assert_eq!(directory["chats"][0]["chatGuid"], GROUP);
    assert_eq!(directory["chats"][0]["lastPreview"], "trail or beach?");
    assert_eq!(directory["chats"][1]["contactName"], "Ada Lovelace");

    let searched = call("directory.list", json!({"query": "ADA", "limit": 1}));
    assert_eq!(searched["total"], 2);
    assert_eq!(searched["chats"].as_array().unwrap().len(), 1);

    let range = call(
        "messages.range",
        json!({"chatGuids": [DIRECT], "after": "2023-03-08T20:26:40.000Z", "limit": 1}),
    );
    assert_eq!(
        range,
        json!({"messages": [{
            "id": "m1",
            "chatGuid": DIRECT,
            "isFromMe": false,
            "senderHandle": "+15551234567",
            "senderName": "Ada Lovelace",
            "body": "hey there",
            "deliveredAt": "2023-03-08T20:26:40.000Z",
        }]})
    );
    let newest = call("messages.range", json!({"chatGuids": [DIRECT]}));
    assert_eq!(newest["messages"][1]["id"], "m2");
    let before = call(
        "messages.range",
        json!({"chatGuids": [DIRECT], "before": "2023-03-08T20:27:00Z"}),
    );
    assert_eq!(before["messages"].as_array().unwrap().len(), 1);

    let grep = call(
        "grep",
        json!({"query": "GIOVANNI's", "chatGuids": [DIRECT]}),
    );
    assert_eq!(grep["matches"][0]["id"], "m2");
    assert_eq!(grep["chats"][0]["chatGuid"], DIRECT);
    assert!(grep["chats"][0].get("lastPreview").is_none());

    feeds::reconcile(&fixture.store, &rules()).expect("reconcile");
    let feed = call(
        "feed.changes",
        json!({"feed": "imessage.stats", "since": 0}),
    );
    let items = feed["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert!(items
        .iter()
        .all(|item| item["value"].get("lastPreview").is_none()));
    let direct = items.iter().find(|item| item["key"] == DIRECT).unwrap();
    assert_eq!(direct["value"]["lastFromMe"], true);

    assert_eq!(
        fixture.handler.index().map(|c| (c.chats, c.messages)),
        Some((2, 3))
    );
}

#[test]
fn server_info_reports_whether_an_update_is_required() {
    let fixture = fixture();
    let info = |version: &str| {
        fixture
            .handler
            .call("server.info", json!({"requiredVersion": version}))
    };

    assert_eq!(info("0.11.0"), Ok(json!({})));
    assert!(fixture.update_required.load(Ordering::SeqCst));
    assert_eq!(info("0.10.0"), Ok(json!({})));
    assert!(!fixture.update_required.load(Ordering::SeqCst));
    assert_eq!(
        error_code(fixture.handler.call("server.info", Value::Null)),
        "invalid_params"
    );
}

#[test]
fn bad_params_are_rejected_before_touching_the_store() {
    let fixture = fixture();
    let rejects = |method: &str, params: Value| {
        let label = format!("{method} {params}");
        assert_eq!(
            error_code(fixture.handler.call(method, params)),
            "invalid_params",
            "{label}"
        );
    };
    let many = |count: usize| vec!["x"; count];

    rejects("directory.list", json!({"limit": 0}));
    rejects("directory.list", json!({"limit": -1}));
    rejects("directory.list", json!({"limit": "ten"}));
    rejects("directory.list", json!({"offset": 1.5}));
    rejects("directory.list", json!({"chatGuids": "not-a-list"}));
    rejects("directory.list", json!({"chatGuids": many(2001)}));
    rejects("directory.list", json!({"query": "q".repeat(257)}));
    rejects("directory.list", json!([1, 2]));

    rejects("messages.range", json!({}));
    rejects("messages.range", json!({"chatGuids": []}));
    rejects("messages.range", json!({"chatGuids": many(51)}));
    rejects(
        "messages.range",
        json!({"chatGuids": [DIRECT], "after": "yesterday"}),
    );
    rejects(
        "messages.range",
        json!({"chatGuids": [DIRECT], "before": 1_700_000_000}),
    );
    rejects("messages.range", json!({"chatGuids": [DIRECT], "limit": 0}));

    rejects("grep", json!({}));
    rejects("grep", json!({"query": ""}));
    rejects("grep", json!({"query": "   "}));
    rejects("grep", json!({"query": "a\u{0}b"}));
    rejects("grep", json!({"query": "hey", "after": "2023-13-45"}));
    rejects("grep", json!({"query": "hey", "chatGuids": many(2001)}));

    rejects("feed.changes", json!({}));
    rejects("feed.changes", json!({"feed": "imessage.stats"}));
    rejects("feed.changes", json!({"feed": "nope", "since": 0}));
    rejects(
        "feed.changes",
        json!({"feed": "imessage.stats", "since": -1}),
    );
    rejects(
        "feed.changes",
        json!({"feed": "imessage.stats", "since": 0, "limit": 0}),
    );
    assert_eq!(
        error_code(
            fixture
                .handler
                .call("stats", json!({"handles": [], "chatGuids": []}))
        ),
        "unknown_method"
    );

    assert_eq!(
        error_code(fixture.handler.call("echo", json!({}))),
        "unknown_method"
    );
    rejects("retrieve", json!({}));
    rejects("retrieve", json!({"query": "  "}));
    rejects("retrieve", json!({"query": "ramen", "limit": 0}));
    rejects(
        "retrieve",
        json!({"query": "ramen", "chatGuids": many(2001)}),
    );
}

#[test]
fn limits_above_the_maximum_are_clamped() {
    let fixture = fixture();
    let call = |method: &str, params: Value| fixture.handler.call(method, params).expect(method);

    assert_eq!(
        call("directory.list", json!({"limit": 100_000}))["chats"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(call(
        "messages.range",
        json!({"chatGuids": [DIRECT], "limit": 501})
    )["messages"]
        .is_array());
    assert!(call("grep", json!({"query": "hey", "limit": 51}))["matches"].is_array());
}

#[test]
fn a_store_failure_is_an_internal_error_without_details() {
    let dir = tempfile::tempdir().unwrap();
    // A directory where the database file should be can never open.
    let handler = StoreHandler::new(Arc::new(Store::new(dir.path())), "0.10.0", |_| {});

    let error = handler.call("directory.list", Value::Null).unwrap_err();
    assert_eq!(error.code, "internal");
    assert!(!error.message.contains(&dir.path().display().to_string()));
    assert!(handler.index().is_none());
}

async fn next_json(ws: &mut WebSocketStream<TcpStream>) -> Value {
    let frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("frame within 5s")
        .expect("socket open")
        .expect("frame");
    serde_json::from_str(frame.to_text().unwrap()).unwrap()
}

async fn request(
    ws: &mut WebSocketStream<TcpStream>,
    id: &str,
    method: &str,
    params: Value,
) -> Value {
    let frame = json!({"id": id, "method": method, "params": params});
    ws.send(Message::text(frame.to_string())).await.unwrap();
    let reply = next_json(ws).await;
    assert_eq!(reply["id"], id);
    reply
}

#[tokio::test]
async fn the_server_queries_the_store_over_the_link() {
    let fixture = fixture();
    // As the app's last ingest pass left it; `hello` reports heads without reconciling first.
    feeds::reconcile(&fixture.store, &rules()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server_url = format!("http://{}", listener.local_addr().unwrap());
    let (reset, changed) = (Notify::new(), Arc::new(Notify::new()));

    let trigger = changed.clone();
    let store = fixture.store.clone();
    let chat_db = fixture.chat_db;
    let server = async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();

        let hello = next_json(&mut ws).await;
        assert_eq!(hello["method"], "hello");
        assert_eq!(hello["params"]["appVersion"], "0.10.0");
        assert_eq!(hello["params"]["protocolVersion"], 2);
        assert_eq!(
            hello["params"]["index"],
            json!({"chats": 2, "messages": 3, "chunks": 2, "embedded": 0})
        );
        let epoch = hello["params"]["feeds"]["imessage.stats"]["epoch"].clone();
        assert_eq!(epoch.as_str().map(str::len), Some(32));
        assert_eq!(hello["params"]["feeds"]["imessage.stats"]["head"], 2);

        assert_eq!(
            request(&mut ws, "1", "ping", Value::Null).await["result"],
            json!({})
        );
        let directory = request(&mut ws, "2", "directory.list", json!({})).await;
        assert_eq!(directory["result"]["total"], 2);
        let invalid = request(&mut ws, "3", "messages.range", json!({"chatGuids": []})).await;
        assert_eq!(invalid["error"]["code"], "invalid_params");
        assert!(invalid.get("result").is_none());
        let unknown = request(&mut ws, "4", "echo", json!({"a": 1})).await;
        assert_eq!(unknown["error"]["code"], "unknown_method");

        chat_db
            .execute_batch(
                "INSERT INTO message (ROWID, guid, text, date, is_from_me, handle_id)
                    VALUES (4, 'm4', 'beach it is', 700000180, 1, 0);
                 INSERT INTO chat_message_join (chat_id, message_id, message_date)
                    VALUES (2, 4, 700000180);",
            )
            .unwrap();
        let ingest_pass = || {
            store.ingest(&chat_db, &names()).unwrap().changed()
                && feeds::reconcile(&store, &rules()).unwrap().moved
        };
        if ingest_pass() {
            trigger.notify_waiters();
        }
        assert_eq!(
            next_json(&mut ws).await,
            json!({"method": "changed", "params": {"feeds": {
                "imessage.stats": {"epoch": epoch, "head": 3},
            }}})
        );
        assert!(!ingest_pass());
        trigger.notify_waiters();

        let grep = request(&mut ws, "5", "grep", json!({"query": "beach"})).await;
        let matches = grep["result"]["matches"].as_array().unwrap();
        assert_eq!(
            matches.len(),
            2,
            "no second `changed` came before this reply"
        );
        assert_eq!(matches[0]["id"], "m4");
        ws.close(None).await.unwrap();
    };

    let events = std::sync::Mutex::new(Vec::new());
    let supervisor = supervise(
        || Some((server_url.clone(), "dev_test".to_string())),
        || false,
        Signals {
            reset: &reset,
            changed: &changed,
        },
        "0.10.0",
        Timing::default(),
        &fixture.handler,
        |event| events.lock().unwrap().push(event),
    );

    tokio::select! {
        () = server => {}
        () = supervisor => unreachable!("the supervisor never returns"),
    }
    assert!(events.lock().unwrap().contains(&LinkEvent::Online));
}
