//! Trust controls on the device link: visibility, hidden chats, the rate limit and the activity log.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crm_desktop_lib::activity::{ActivityEntry, ActivityLog, CAPACITY};
use crm_desktop_lib::addressbook::Names;
use crm_desktop_lib::link::limit::TokenBucket;
use crm_desktop_lib::link::methods::StoreHandler;
use crm_desktop_lib::link::session::{self, Handler, Signals, Timing};
use crm_desktop_lib::rules::Rules;
use crm_desktop_lib::state::{choose_ai_visibility, AgentState, AiVisibility, StateStore};
use crm_desktop_lib::store::Store;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

mod common;

const ADA: &str = "iMessage;-;+15551234567";
const BOB: &str = "iMessage;-;+15559876543";
const BOOK_CLUB: &str = "iMessage;+;chat100";
const SKI_TRIP: &str = "iMessage;+;chat200";

struct Fixture {
    store: Arc<Store>,
    _dir: TempDir,
}

/// Every chat has one "dinner" message; Ada's is the oldest, the ski trip's the newest.
fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let chat_db = common::empty_chat_db();
    chat_db
        .execute_batch(&format!(
            "INSERT INTO handle (ROWID, id) VALUES
                (1, '+15551234567'), (2, '+15559876543'), (3, '+15550001111');
             INSERT INTO chat (ROWID, guid, chat_identifier, display_name, style, group_id) VALUES
                (1, '{ADA}', '+15551234567', NULL, 45, NULL),
                (2, '{BOB}', '+15559876543', NULL, 45, NULL),
                (3, '{BOOK_CLUB}', 'chat100', 'Book Club', 43, 'G-100'),
                (4, '{SKI_TRIP}', 'chat200', 'Ski Trip', 43, 'G-200');
             INSERT INTO chat_handle_join (chat_id, handle_id) VALUES
                (1, 1), (2, 2), (3, 1), (3, 3), (4, 2), (4, 3);
             INSERT INTO message (ROWID, guid, text, date, is_from_me, handle_id) VALUES
                (1, 'a1', 'dinner with ada', 700000000, 0, 1),
                (2, 'g1', 'dinner for book club', 700000100, 0, 3),
                (3, 'b1', 'dinner with bob', 700000200, 0, 2),
                (4, 's1', 'dinner on the slopes', 700000300, 0, 3);
             INSERT INTO chat_message_join (chat_id, message_id, message_date) VALUES
                (1, 1, 700000000), (3, 2, 700000100), (2, 3, 700000200), (4, 4, 700000300);"
        ))
        .expect("seed");
    let store = Arc::new(Store::open(dir.path().join("overlook.db")).expect("open store"));
    store.ingest(&chat_db, &Names::new()).expect("ingest");
    Fixture { store, _dir: dir }
}

fn handler(fixture: &Fixture, rules: Rules) -> StoreHandler {
    StoreHandler::new(fixture.store.clone(), "0.10.0", |_| {}).with_rules(move || rules.clone())
}

fn set(list: &[&str]) -> HashSet<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

/// Ada is added, and the book club follows because she is in it.
fn overlook_only(hidden: &[&str]) -> Rules {
    Rules {
        visibility: AiVisibility::OverlookOnly,
        added_handles: set(&["+15551234567"]),
        hidden_chats: set(hidden),
        ..Rules::default()
    }
}

fn all_but(hidden: &[&str]) -> Rules {
    Rules {
        visibility: AiVisibility::All,
        ..overlook_only(hidden)
    }
}

fn guids(list: &Value, key: &str) -> Vec<String> {
    list.as_array()
        .expect("array")
        .iter()
        .map(|item| item[key].as_str().expect("guid").to_owned())
        .collect()
}

fn call(handler: &StoreHandler, method: &str, params: Value) -> Value {
    handler.call(method, params).expect(method)
}

#[test]
fn all_chats_is_the_default() {
    let fixture = fixture();
    let handler = handler(&fixture, Rules::default());
    let directory = call(&handler, "directory.list", json!({}));
    assert_eq!(directory["total"], 4);
    assert_eq!(
        guids(&directory["chats"], "chatGuid"),
        [SKI_TRIP, BOB, BOOK_CLUB, ADA]
    );
}

#[test]
fn overlook_only_limits_the_directory_and_keeps_pages_and_total_right() {
    let fixture = fixture();
    let handler = handler(&fixture, overlook_only(&[]));

    let directory = call(&handler, "directory.list", json!({}));
    assert_eq!(directory["total"], 2);
    assert_eq!(guids(&directory["chats"], "chatGuid"), [BOOK_CLUB, ADA]);

    let first = call(&handler, "directory.list", json!({"limit": 1}));
    assert_eq!(first["total"], 2);
    assert_eq!(guids(&first["chats"], "chatGuid"), [BOOK_CLUB]);
    let second = call(&handler, "directory.list", json!({"limit": 1, "offset": 1}));
    assert_eq!(guids(&second["chats"], "chatGuid"), [ADA]);

    let asked = call(
        &handler,
        "directory.list",
        json!({"chatGuids": [BOB, ADA, SKI_TRIP]}),
    );
    assert_eq!(asked["total"], 1);
    assert_eq!(guids(&asked["chats"], "chatGuid"), [ADA]);

    let searched = call(&handler, "directory.list", json!({"query": "ski"}));
    assert_eq!(searched["total"], 0);
}

#[test]
fn overlook_only_limits_messages_grep_and_retrieve() {
    let fixture = fixture();
    let handler = handler(&fixture, overlook_only(&[]));

    let range = call(
        &handler,
        "messages.range",
        json!({"chatGuids": [ADA, BOB, SKI_TRIP]}),
    );
    assert_eq!(guids(&range["messages"], "id"), ["a1"]);
    let refused = call(&handler, "messages.range", json!({"chatGuids": [BOB]}));
    assert_eq!(refused["messages"], json!([]));

    // Filtered before the limit: the newest visible match, not an empty page.
    let grep = call(&handler, "grep", json!({"query": "dinner", "limit": 1}));
    assert_eq!(guids(&grep["matches"], "id"), ["g1"]);
    assert_eq!(guids(&grep["chats"], "chatGuid"), [BOOK_CLUB]);
    let grep_all = call(&handler, "grep", json!({"query": "dinner"}));
    assert_eq!(guids(&grep_all["matches"], "id"), ["g1", "a1"]);
    let grep_asked = call(
        &handler,
        "grep",
        json!({"query": "dinner", "chatGuids": [SKI_TRIP]}),
    );
    assert_eq!(grep_asked["matches"], json!([]));

    let retrieve = call(&handler, "retrieve", json!({"query": "dinner"}));
    let mut retrieved = guids(&retrieve["candidates"], "chatGuid");
    retrieved.sort();
    assert_eq!(retrieved, [BOOK_CLUB, ADA]);
    let mut chats = guids(&retrieve["chats"], "chatGuid");
    chats.sort();
    assert_eq!(chats, [BOOK_CLUB, ADA]);
    let top = call(&handler, "retrieve", json!({"query": "dinner", "limit": 1}));
    let top = guids(&top["candidates"], "chatGuid");
    assert_eq!(top.len(), 1);
    assert!(top[0] == ADA || top[0] == BOOK_CLUB, "{top:?}");
}

#[test]
fn hidden_chats_are_left_out_of_every_method() {
    let fixture = fixture();
    let handler = handler(&fixture, all_but(&[BOB, SKI_TRIP]));

    let directory = call(&handler, "directory.list", json!({}));
    assert_eq!(directory["total"], 2);
    assert_eq!(guids(&directory["chats"], "chatGuid"), [BOOK_CLUB, ADA]);

    let range = call(&handler, "messages.range", json!({"chatGuids": [BOB]}));
    assert_eq!(range["messages"], json!([]));

    let grep = call(&handler, "grep", json!({"query": "dinner", "limit": 1}));
    assert_eq!(guids(&grep["matches"], "id"), ["g1"]);

    let retrieve = call(&handler, "retrieve", json!({"query": "bob slopes"}));
    assert_eq!(retrieve["candidates"], json!([]));
    assert_eq!(retrieve["chats"], json!([]));
}

#[test]
fn a_hidden_chat_stays_hidden_even_when_tracked() {
    let fixture = fixture();
    let handler = handler(&fixture, overlook_only(&[ADA]));

    let directory = call(&handler, "directory.list", json!({}));
    assert_eq!(directory["total"], 1);
    assert_eq!(guids(&directory["chats"], "chatGuid"), [BOOK_CLUB]);
    let range = call(&handler, "messages.range", json!({"chatGuids": [ADA]}));
    assert_eq!(range["messages"], json!([]));
    let grep = call(&handler, "grep", json!({"query": "ada"}));
    assert_eq!(grep["matches"], json!([]));
    let unhidden = call(
        &self::handler(&fixture, overlook_only(&[])),
        "grep",
        json!({"query": "ada"}),
    );
    assert_eq!(guids(&unhidden["matches"], "id"), ["a1"]);

    handler.reconcile_feeds();
    let feed = call(&handler, "feed.changes", stats_feed(0));
    assert_eq!(guids(&feed["items"], "key"), [BOOK_CLUB, ADA]);
    assert_eq!(feed["items"][0]["value"]["hiddenFromAi"], false);
    assert_eq!(feed["items"][1]["value"]["hiddenFromAi"], true);
}

#[test]
fn hiding_a_person_hides_every_chat_they_are_in() {
    let fixture = fixture();
    for visibility in [AiVisibility::All, AiVisibility::OverlookOnly] {
        let handler = handler(
            &fixture,
            Rules {
                visibility,
                added_handles: set(&["+15551234567", "+15559876543"]),
                hidden_handles: set(&["+15551234567"]),
                ..Rules::default()
            },
        );
        let directory = call(&handler, "directory.list", json!({}));
        assert_eq!(guids(&directory["chats"], "chatGuid"), [SKI_TRIP, BOB]);
        let range = call(
            &handler,
            "messages.range",
            json!({"chatGuids": [BOOK_CLUB]}),
        );
        assert_eq!(range["messages"], json!([]));
        let grep = call(&handler, "grep", json!({"query": "dinner"}));
        assert_eq!(guids(&grep["matches"], "id"), ["s1", "b1"]);
    }
}

#[test]
fn a_chat_removed_from_the_cloud_is_still_readable_here() {
    let fixture = fixture();
    let rules = Rules {
        removed_chats: set(&[ADA]),
        ..overlook_only(&[])
    };
    let handler = handler(&fixture, rules);
    let range = call(&handler, "messages.range", json!({"chatGuids": [ADA]}));
    assert_eq!(guids(&range["messages"], "id"), ["a1"]);

    handler.reconcile_feeds();
    let feed = call(&handler, "feed.changes", stats_feed(0));
    assert_eq!(guids(&feed["items"], "key"), [BOOK_CLUB]);
}

fn stats_feed(since: i64) -> Value {
    json!({"feed": "imessage.stats", "since": since})
}

#[test]
fn the_rules_follow_the_saved_state() {
    let dir = tempfile::tempdir().expect("tempdir");
    let state = StateStore::load(dir.path().join("state.json"));
    state.update(|s| {
        s.ai_paused = true;
        choose_ai_visibility(s, AiVisibility::OverlookOnly);
        s.ai_hidden_chat_guids = vec![BOB.into()];
        s.tracked_handles = vec!["+1 (555) 123-4567".into()];
        s.tracked_chat_guids = vec![BOOK_CLUB.into()];
        s.hidden_handles = vec!["+15559876543".into()];
        s.removed_chat_guids = vec![SKI_TRIP.into()];
    });

    let reloaded = StateStore::load(dir.path().join("state.json")).get();
    assert!(reloaded.ai_paused);
    let rules = Rules::from_state(&reloaded);
    assert_eq!(rules.visibility, AiVisibility::OverlookOnly);
    assert_eq!(rules.hidden_chats, set(&[BOB]));
    assert_eq!(rules.added_handles, set(&["+15551234567"]), "normalized");
    assert_eq!(rules.stored_chats, set(&[BOOK_CLUB]));
    assert_eq!(rules.hidden_handles, set(&["+15559876543"]));
    assert_eq!(rules.removed_chats, set(&[SKI_TRIP]));

    let fresh = Rules::from_state(&AgentState::default());
    assert_eq!(fresh.visibility, AiVisibility::OverlookOnly);
    assert!(fresh.hidden_chats.is_empty());
}

#[test]
fn every_method_is_limited_to_added_people_until_the_user_chooses() {
    let fixture = fixture();
    let dir = tempfile::tempdir().expect("tempdir");
    let state = Arc::new(StateStore::load(dir.path().join("state.json")));
    state.update(|s| {
        s.server_url = Some("https://overlook.sh".into());
        s.device_token = Some("t".into());
        s.tracked_handles = vec!["+15551234567".into()];
    });
    assert_eq!(state.get().ai_visibility, AiVisibility::All, "the default");

    let live = state.clone();
    let handler = StoreHandler::new(fixture.store.clone(), "0.10.0", |_| {})
        .with_rules(move || Rules::from_state(&live.get()));
    let readable = || {
        let every_chat = json!([ADA, BOB, BOOK_CLUB, SKI_TRIP]);
        let mut found = [
            (
                "directory.list",
                json!({"chatGuids": every_chat}),
                "chats",
                "chatGuid",
            ),
            (
                "messages.range",
                json!({"chatGuids": every_chat}),
                "messages",
                "id",
            ),
            ("grep", json!({"query": "dinner"}), "matches", "id"),
            (
                "retrieve",
                json!({"query": "dinner"}),
                "candidates",
                "chatGuid",
            ),
        ]
        .map(|(method, params, list, key)| guids(&call(&handler, method, params)[list], key));
        for list in &mut found {
            list.sort();
        }
        found
    };
    let feed = || {
        handler.reconcile_feeds();
        let mut keys = guids(
            &call(&handler, "feed.changes", stats_feed(0))["items"],
            "key",
        );
        keys.sort();
        keys
    };

    let added = [BOOK_CLUB, ADA];
    let [directory, messages, grep, retrieve] = readable();
    assert_eq!(directory, added);
    assert_eq!(messages, ["a1", "g1"]);
    assert_eq!(grep, ["a1", "g1"]);
    assert_eq!(retrieve, added);
    assert_eq!(feed(), added);

    state.update(|s| choose_ai_visibility(s, AiVisibility::All));
    assert!(readable().iter().all(|list| list.len() == 4));
    assert_eq!(feed(), added, "the feed only ever has added people");

    state.update(|s| choose_ai_visibility(s, AiVisibility::OverlookOnly));
    assert_eq!(readable()[0], added);
}

#[test]
fn the_bucket_allows_a_burst_then_refills_over_time() {
    let bucket = TokenBucket::per_minute(60);
    let start = Instant::now();
    for _ in 0..60 {
        assert!(bucket.try_take_at(start));
    }
    assert!(!bucket.try_take_at(start));
    assert!(!bucket.try_take_at(start + Duration::from_millis(500)));
    assert!(bucket.try_take_at(start + Duration::from_secs(1)));
    assert!(!bucket.try_take_at(start + Duration::from_secs(1)));

    // A long idle refills to the cap, never past it.
    let later = start + Duration::from_secs(3600);
    for _ in 0..60 {
        assert!(bucket.try_take_at(later));
    }
    assert!(!bucket.try_take_at(later));
}

#[test]
fn over_the_limit_the_mac_replies_rate_limited_but_server_info_still_answers() {
    let fixture = fixture();
    let handler = handler(&fixture, Rules::default())
        .with_rate_limit(TokenBucket::new(3, Duration::from_secs(60)));

    for _ in 0..3 {
        call(&handler, "directory.list", json!({}));
    }
    let limited = handler
        .call("directory.list", json!({}))
        .expect_err("rate limited");
    assert_eq!(limited.code, "rate_limited");
    assert_eq!(
        handler
            .call("grep", json!({"query": "dinner"}))
            .unwrap_err()
            .code,
        "rate_limited"
    );
    for _ in 0..10 {
        assert_eq!(
            handler.call("server.info", json!({"requiredVersion": "0.1.0"})),
            Ok(json!({}))
        );
    }
}

#[test]
fn the_feed_sync_has_its_own_budget_and_does_not_starve_searches() {
    let fixture = fixture();
    let handler = handler(&fixture, Rules::default())
        .with_rate_limit(TokenBucket::new(1, Duration::from_secs(60)))
        .with_sync_rate_limit(TokenBucket::new(2, Duration::from_secs(60)));

    call(&handler, "feed.changes", stats_feed(0));
    call(&handler, "feed.changes", stats_feed(0));
    assert_eq!(
        handler
            .call("feed.changes", stats_feed(0))
            .unwrap_err()
            .code,
        "rate_limited"
    );
    call(&handler, "grep", json!({"query": "dinner"}));
    assert_eq!(
        handler
            .call("grep", json!({"query": "dinner"}))
            .unwrap_err()
            .code,
        "rate_limited"
    );
}

async fn next_json(ws: &mut WebSocketStream<TcpStream>) -> Value {
    let frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("frame within 5s")
        .expect("socket open")
        .expect("frame");
    serde_json::from_str(frame.to_text().unwrap()).unwrap()
}

async fn request(ws: &mut WebSocketStream<TcpStream>, id: &str, method: &str) -> Value {
    let frame = json!({"id": id, "method": method, "params": {}});
    ws.send(Message::text(frame.to_string())).await.unwrap();
    let reply = next_json(ws).await;
    assert_eq!(reply["id"], id);
    reply
}

#[tokio::test]
async fn the_rate_limit_error_frame_reaches_the_server_and_ping_is_exempt() {
    let fixture = fixture();
    let handler = Arc::new(
        handler(&fixture, Rules::default())
            .with_rate_limit(TokenBucket::new(1, Duration::from_secs(60)))
            .with_cloud_storage(|| true),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/api/device/link", listener.local_addr().unwrap());

    let server = async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        let hello = next_json(&mut ws).await;
        assert_eq!(hello["method"], "hello");
        assert_eq!(hello["params"]["cloudStorage"], true);

        let first = request(&mut ws, "1", "directory.list").await;
        assert_eq!(first["result"]["total"], 4);
        let second = request(&mut ws, "2", "directory.list").await;
        assert_eq!(second["error"]["code"], "rate_limited");
        assert!(second["error"]["message"].is_string());
        assert!(second.get("result").is_none());
        for id in ["3", "4", "5"] {
            assert_eq!(request(&mut ws, id, "ping").await["result"], json!({}));
        }
        ws.close(None).await.unwrap();
    };

    let (reset, changed) = (Notify::new(), Notify::new());
    let client = session::run(
        &url,
        "dev_test",
        "0.10.0",
        Timing::default(),
        Signals {
            reset: &reset,
            changed: &changed,
        },
        &handler,
        || {},
    );
    let ((), end) = tokio::join!(server, client);
    end.expect("session");
}

#[test]
fn answered_data_requests_are_logged_newest_first_and_survive_a_restart() {
    let fixture = fixture();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("ai-activity.json");
    let log = Arc::new(ActivityLog::load(path.clone()));
    let sink = log.clone();
    let handler = handler(&fixture, overlook_only(&[])).with_activity(move |entry| {
        sink.record(entry);
    });

    call(&handler, "directory.list", json!({"query": "book"}));
    call(&handler, "messages.range", json!({"chatGuids": [ADA, BOB]}));
    call(&handler, "grep", json!({"query": "dinner"}));
    call(&handler, "retrieve", json!({"query": "dinner"}));
    handler.reconcile_feeds();
    let feed = call(&handler, "feed.changes", stats_feed(0));
    assert_eq!(feed["items"].as_array().map(Vec::len), Some(2));
    call(&handler, "server.info", json!({"requiredVersion": "0.1.0"}));
    handler
        .call("messages.range", json!({"chatGuids": []}))
        .expect_err("invalid");

    let summary = |entries: &[ActivityEntry]| {
        entries
            .iter()
            .map(|e| (e.method.clone(), e.query.clone(), e.result_count))
            .collect::<Vec<_>>()
    };
    let expected = vec![
        ("retrieve".to_owned(), Some("dinner".to_owned()), 2),
        ("grep".to_owned(), Some("dinner".to_owned()), 2),
        ("messages.range".to_owned(), None, 1),
        ("directory.list".to_owned(), Some("book".to_owned()), 1),
    ];
    let entries = log.newest_first();
    assert_eq!(summary(&entries), expected);
    assert!(entries.windows(2).all(|pair| pair[0].time >= pair[1].time));
    assert!(entries[0].time > 1_700_000_000_000);

    let reloaded = ActivityLog::load(path.clone()).newest_first();
    assert_eq!(reloaded, entries);
    let raw: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(raw[0]["method"], "directory.list");
    assert_eq!(raw[0]["query"], "book");
    assert_eq!(raw[0]["resultCount"], 1);
    assert!(raw[1].get("query").is_none());
}

#[test]
fn the_log_keeps_only_the_newest_entries() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("ai-activity.json");
    let log = ActivityLog::load(path.clone());
    for count in 0..CAPACITY + 5 {
        log.record(ActivityEntry {
            time: i64::try_from(count).unwrap(),
            method: "grep".into(),
            query: Some(format!("q{count}")),
            result_count: count,
            added: None,
            removed: None,
        });
    }

    let entries = log.newest_first();
    assert_eq!(entries.len(), CAPACITY);
    assert_eq!(entries[0].result_count, CAPACITY + 4);
    assert_eq!(entries[CAPACITY - 1].result_count, 5);
    assert_eq!(ActivityLog::load(path).newest_first(), entries);
}

#[test]
fn a_corrupt_log_starts_empty() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("ai-activity.json");
    std::fs::write(&path, b"{not json").unwrap();
    let log = ActivityLog::load(path.clone());
    assert_eq!(log.newest_first().len(), 0);
    log.record(ActivityEntry::now("grep", None, 0));
    assert_eq!(ActivityLog::load(path).newest_first().len(), 1);
}
