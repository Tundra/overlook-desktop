//! Device feeds: the engine in the local store, the `imessage.stats` feed, and the tracked-set refresh.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener as StdListener;
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Duration;

use crm_desktop_lib::addressbook::Names;
use crm_desktop_lib::feeds::{self, IMESSAGE_STATS};
use crm_desktop_lib::link::methods::StoreHandler;
use crm_desktop_lib::link::session::{self, Handler, Signals, Timing};
use crm_desktop_lib::people::TrackedChange;
use crm_desktop_lib::rules::Rules;
use crm_desktop_lib::state::{AgentState, StateStore, BACKFILL_DONE};
use crm_desktop_lib::store::feed::{self, FeedPage};
use crm_desktop_lib::store::Store;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

mod common;

const TEST_FEED: &str = "test.feed";
const ADA: &str = "iMessage;-;+15551234567";
const BOB: &str = "iMessage;-;+15559876543";
const BOOK_CLUB: &str = "iMessage;+;chat100";
const SKI_TRIP: &str = "iMessage;+;chat200";

fn empty_store() -> (Store, TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = Store::open(dir.path().join("overlook.db")).expect("open store");
    (store, dir)
}

fn reconcile(store: &Store, snapshot: &[(&str, Value)]) -> bool {
    let items = snapshot
        .iter()
        .map(|(key, value)| ((*key).to_owned(), value.clone()));
    store
        .write(|conn| feed::reconcile(conn, TEST_FEED, items))
        .expect("reconcile")
        .moved
}

fn changes(store: &Store, since: i64, limit: u32) -> FeedPage {
    store
        .read(|conn| feed::changes(conn, TEST_FEED, since, limit))
        .expect("changes")
}

/// `(key, rev, removed)` of every item, oldest revision first.
fn log(store: &Store) -> Vec<(String, i64, bool)> {
    changes(store, 0, 500)
        .items
        .into_iter()
        .map(|item| (item.key, item.rev, item.removed))
        .collect()
}

fn entry(key: &str, rev: i64, removed: bool) -> (String, i64, bool) {
    (key.to_owned(), rev, removed)
}

#[test]
fn reconcile_revises_only_what_changed() {
    let (store, _dir) = empty_store();
    assert!(reconcile(
        &store,
        &[("a", json!({"n": 1})), ("b", json!({"n": 2}))]
    ));
    assert_eq!(log(&store), [entry("a", 1, false), entry("b", 2, false)]);

    // The same content in another key order is unchanged.
    let reordered: Value = serde_json::from_str(r#"{"z":[1],"n":2}"#).unwrap();
    assert!(reconcile(
        &store,
        &[("a", json!({"n": 1})), ("b", json!({"n": 2, "z": [1]}))]
    ));
    assert!(!reconcile(
        &store,
        &[("b", reordered), ("a", json!({"n": 1}))]
    ));
    assert_eq!(log(&store), [entry("a", 1, false), entry("b", 3, false)]);

    assert!(reconcile(&store, &[("b", json!({"n": 2, "z": [1]}))]));
    assert_eq!(log(&store), [entry("b", 3, false), entry("a", 4, true)]);
    let page = changes(&store, 3, 10);
    assert_eq!(page.items[0].value, None);
    assert_ne!(page.items[0].hash, "");
    assert!(!reconcile(&store, &[("b", json!({"n": 2, "z": [1]}))]));

    // A tombstoned key comes back live, even with its old content.
    assert!(reconcile(
        &store,
        &[("a", json!({"n": 1})), ("b", json!({"n": 2, "z": [1]}))]
    ));
    assert_eq!(log(&store), [entry("b", 3, false), entry("a", 5, false)]);
    assert_eq!(changes(&store, 4, 10).items[0].value, Some(json!({"n": 1})));
    assert_eq!(
        store.read(|conn| feed::head(conn, TEST_FEED)).unwrap().head,
        5
    );
}

#[test]
fn feeds_share_one_counter_but_keep_their_own_heads() {
    let (store, _dir) = empty_store();
    reconcile(&store, &[("a", json!(1))]);
    store
        .write(|conn| feed::reconcile(conn, "other.feed", [("x".to_owned(), json!(1))]))
        .unwrap();
    let head = |name: &str| store.read(|conn| feed::head(conn, name)).unwrap().head;
    assert_eq!((head(TEST_FEED), head("other.feed")), (1, 2));
    assert_eq!(head("never.written"), 0);
}

#[test]
fn changes_page_in_revision_order_and_the_last_page_carries_the_digest() {
    let (store, _dir) = empty_store();
    let snapshot: Vec<(String, Value)> = (0..25)
        .map(|i| (format!("k{:02}", 24 - i), json!({"i": i})))
        .collect();
    let borrowed: Vec<(&str, Value)> = snapshot
        .iter()
        .map(|(key, value)| (key.as_str(), value.clone()))
        .collect();
    reconcile(&store, &borrowed);
    // Change three keys so revisions no longer follow key order.
    let mut changed = borrowed.clone();
    for (key, value) in &mut changed {
        if ["k03", "k17", "k00"].contains(key) {
            *value = json!({"changed": true});
        }
    }
    reconcile(&store, &changed);

    let mut since = 0;
    let mut pages = Vec::new();
    loop {
        let page = changes(&store, since, 10);
        assert_eq!(page.head, 28);
        let revs: Vec<i64> = page.items.iter().map(|item| item.rev).collect();
        assert!(revs.windows(2).all(|pair| pair[0] < pair[1]), "{revs:?}");
        assert!(revs.iter().all(|rev| *rev > since));
        let Some(last) = revs.last().copied() else {
            break;
        };
        pages.push((revs.len(), page.digest.is_some()));
        since = last;
        if since == page.head {
            break;
        }
    }
    assert_eq!(pages, [(10, false), (10, false), (5, true)]);

    let caught_up = changes(&store, 28, 10);
    assert_eq!(caught_up.items.len(), 0);
    let digest = caught_up.digest.expect("digest at head");
    assert_eq!(digest.count, 25);

    let exact = changes(&store, 18, 10);
    assert_eq!(exact.items.len(), 10);
    assert!(exact.digest.is_some(), "a full page that reaches head");
}

#[test]
fn digest_matches_a_hand_computed_value() {
    let (store, _dir) = empty_store();
    reconcile(
        &store,
        &[
            ("a", json!({"n": 1})),
            ("B", json!({"z": [true], "n": 2})),
            ("gone", json!(0)),
        ],
    );
    reconcile(
        &store,
        &[("a", json!({"n": 1})), ("B", json!({"z": [true], "n": 2}))],
    );

    // sha256('{"n":1}'), sha256('{"n":2,"z":[true]}'), then over "B\t<hash>\na\t<hash>\n".
    let page = changes(&store, 0, 10);
    let hash_of = |key: &str| {
        page.items
            .iter()
            .find(|item| item.key == key)
            .map(|item| item.hash.clone())
            .unwrap()
    };
    assert_eq!(
        hash_of("a"),
        "2bfd14f43d17fc7cea24e0917a8879b4b2f880b8baeec1b9d90fbaad655e71bd"
    );
    assert_eq!(
        hash_of("B"),
        "5b8cb8e43324d8139693a7de5b8093e7e81e1e172a4dc8e8474d7d39e83295cc"
    );
    let digest = page.digest.expect("digest");
    assert_eq!(digest.count, 2);
    assert_eq!(
        digest.hash,
        "b830200d3fc5c2c97552798ce26a804b39b5989778a8443761ef343af0d7a4b3"
    );
}

#[test]
fn a_rebuilt_store_has_a_new_epoch_and_starts_from_zero() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("overlook.db");
    let store = Store::open(&path).unwrap();
    reconcile(&store, &[("a", json!(1))]);
    let first = store.read(|conn| feed::head(conn, TEST_FEED)).unwrap();
    assert_eq!(first.epoch.len(), 32);
    assert!(first
        .epoch
        .chars()
        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    drop(store);

    let reopened = Store::open(&path).unwrap();
    assert_eq!(
        reopened.read(|conn| feed::head(conn, TEST_FEED)).unwrap(),
        first
    );
    reopened
        .write(|conn| {
            conn.execute("UPDATE meta SET value = 0 WHERE key = 'schema_version'", [])?;
            Ok(())
        })
        .unwrap();
    drop(reopened);

    let rebuilt = Store::open(&path).unwrap();
    let after = rebuilt.read(|conn| feed::head(conn, TEST_FEED)).unwrap();
    assert_ne!(after.epoch, first.epoch);
    assert_eq!(after.head, 0);
}

#[test]
fn a_reset_feed_forgets_its_items_and_starts_a_new_epoch() {
    let (store, _dir) = empty_store();
    reconcile(&store, &[("a", json!(1)), ("b", json!(2))]);
    reconcile(&store, &[("a", json!(1))]);
    let before = store.read(|conn| feed::head(conn, TEST_FEED)).unwrap();
    assert_eq!(log(&store), [entry("a", 1, false), entry("b", 3, true)]);

    store.write(feed::reset).expect("reset");

    let after = store.read(|conn| feed::head(conn, TEST_FEED)).unwrap();
    assert_ne!(after.epoch, before.epoch);
    assert_eq!(after.head, 0);
    assert_eq!(log(&store), []);
    reconcile(&store, &[("c", json!(3))]);
    assert_eq!(log(&store), [entry("c", 1, false)]);
}

/// Ada and Bob direct, the book club and the ski trip as groups.
fn chat_store() -> (Arc<Store>, TempDir) {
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
                (1, 'a1', 'dinner with ada', 700000000, 1, 1),
                (2, 'g1', 'dinner for book club', 700000100, 0, 3),
                (3, 'b1', 'dinner with bob', 700000200, 0, 2),
                (4, 's1', 'dinner on the slopes', 700000300, 0, 3);
             INSERT INTO chat_message_join (chat_id, message_id, message_date) VALUES
                (1, 1, 700000000), (3, 2, 700000100), (2, 3, 700000200), (4, 4, 700000300);"
        ))
        .expect("seed");
    let store = Arc::new(Store::open(dir.path().join("overlook.db")).expect("open store"));
    let names = Names::from([("+15551234567".to_string(), "Ada Lovelace".to_string())]);
    store.ingest(&chat_db, &names).expect("ingest");
    (store, dir)
}

fn set(list: &[&str]) -> HashSet<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

fn adding(handles: &[&str]) -> Rules {
    Rules {
        added_handles: set(handles),
        ..Rules::default()
    }
}

/// Ada is added, and with her the book club; `chat` was removed from the cloud.
fn ada_without(chat: &str) -> Rules {
    Rules {
        removed_chats: set(&[chat]),
        ..adding(&["+15551234567"])
    }
}

fn stats_log(store: &Store) -> Vec<(String, i64, bool)> {
    store
        .read(|conn| feed::changes(conn, IMESSAGE_STATS, 0, 500))
        .unwrap()
        .items
        .into_iter()
        .map(|item| (item.key, item.rev, item.removed))
        .collect()
}

#[test]
fn the_stats_feed_holds_added_chats_without_message_text() {
    let (store, _dir) = chat_store();
    assert!(
        feeds::reconcile(&store, &adding(&["+15551234567"]))
            .unwrap()
            .moved
    );

    let page = store
        .read(|conn| feed::changes(conn, IMESSAGE_STATS, 0, 500))
        .unwrap();
    let keys: Vec<&str> = page.items.iter().map(|item| item.key.as_str()).collect();
    assert_eq!(keys, [BOOK_CLUB, ADA]);
    let (club, ada) = (&page.items[0], &page.items[1]);
    assert_eq!(
        ada.value,
        Some(json!({
            "chatGuid": ADA,
            "handle": "+15551234567",
            "isGroup": false,
            "participantCount": 1,
            "hiddenFromAi": false,
            "contactName": "Ada Lovelace",
            "lastMessageAt": "2023-03-08T20:26:40.000Z",
            "messageCount": 1,
            "lastFromMe": true,
        }))
    );
    let club_value = club.value.as_ref().unwrap();
    assert_eq!(club_value["displayName"], "Book Club");
    assert_eq!(club_value["groupId"], "G-100");
    assert_eq!(
        club_value["participants"],
        json!([{"handle": "+15551234567", "contactName": "Ada Lovelace"}]),
        "only the members who are added"
    );
    assert_eq!(club_value["participantCount"], 2);
    assert!(club_value.get("lastPreview").is_none());
    assert!(!club_value.to_string().contains("dinner"), "{club_value}");
    assert_eq!(
        ada.hash,
        feed::item_hash(&feed::canonical_json(ada.value.as_ref().unwrap()))
    );

    assert!(
        !feeds::reconcile(&store, &adding(&["+15551234567"]))
            .unwrap()
            .moved
    );
}

#[test]
fn a_hidden_chat_stays_in_the_feed_and_a_removed_one_leaves_it() {
    let (store, _dir) = chat_store();
    feeds::reconcile(&store, &adding(&["+15551234567"])).unwrap();
    assert_eq!(
        stats_log(&store),
        [entry(BOOK_CLUB, 1, false), entry(ADA, 2, false)]
    );

    let hiding = Rules {
        hidden_chats: set(&[ADA]),
        ..adding(&["+15551234567"])
    };
    let hidden = feeds::reconcile(&store, &hiding).unwrap();
    assert_eq!(hidden.tombstoned, Vec::<String>::new());
    assert_eq!(stats_log(&store).last(), Some(&entry(ADA, 3, false)));

    let removed = feeds::reconcile(&store, &ada_without(BOOK_CLUB)).unwrap();
    assert_eq!(removed.tombstoned, [BOOK_CLUB]);
    let again = feeds::reconcile(&store, &ada_without(BOOK_CLUB)).unwrap();
    assert_eq!(again.tombstoned, Vec::<String>::new(), "reported once");
    let digest = store
        .read(|conn| feed::digest(conn, IMESSAGE_STATS))
        .unwrap();
    assert_eq!(digest.count, 1);

    feeds::reconcile(&store, &adding(&["+15551234567"])).unwrap();
    let (key, _, gone) = stats_log(&store).pop().unwrap();
    assert_eq!((key.as_str(), gone), (BOOK_CLUB, false), "added back");
}

#[test]
fn with_a_cloud_copy_the_feed_names_every_group_member() {
    let (store, _dir) = chat_store();
    let rules = Rules {
        cloud_storage: true,
        ..adding(&["+15551234567"])
    };
    let items = store
        .read(|conn| feeds::imessage_stats(conn, &rules))
        .unwrap();
    let (_, club) = items.iter().find(|(key, _)| key == BOOK_CLUB).unwrap();
    assert_eq!(club["participants"].as_array().unwrap().len(), 2);
}

#[test]
fn the_feed_changes_method_follows_the_contract() {
    let (store, _dir) = chat_store();
    let handler = StoreHandler::new(store.clone(), "0.16.0", |_| {})
        .with_rules(|| adding(&["+15551234567"]))
        .with_activity(|entry| panic!("feed.changes was logged: {entry:?}"));
    handler.reconcile_feeds();
    feeds::reconcile(&store, &ada_without(BOOK_CLUB)).unwrap();

    let reply = handler
        .call("feed.changes", json!({"feed": IMESSAGE_STATS, "since": 2}))
        .unwrap();
    let epoch = store.read(feed::epoch).unwrap();
    let club_hash = reply["items"][0]["hash"].clone();
    assert_eq!(
        reply,
        json!({
            "epoch": epoch,
            "head": 3,
            "items": [{"key": BOOK_CLUB, "rev": 3, "hash": club_hash, "removed": true}],
            "digest": store.read(|conn| feed::digest(conn, IMESSAGE_STATS)).map(|d| json!(d)).unwrap(),
        })
    );

    let first = handler
        .call(
            "feed.changes",
            json!({"feed": IMESSAGE_STATS, "since": 0, "limit": 1}),
        )
        .unwrap();
    assert_eq!(first["items"][0]["key"], ADA);
    assert!(first["items"][0]["value"].is_object());
    assert!(first["items"][0].get("removed").is_none());
    assert!(first.get("digest").is_none());

    let unknown = handler
        .call(
            "feed.changes",
            json!({"feed": "imessage.messages", "since": 0}),
        )
        .unwrap_err();
    assert_eq!(unknown.code, "invalid_params");
}

/// Answers every request with `body` and reports its request line and device token.
fn mock_http(body: &'static str) -> (String, mpsc::Receiver<String>) {
    let listener = StdListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("accept");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut request_line = String::new();
            reader.read_line(&mut request_line).expect("request line");
            let mut token = None;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).expect("header");
                let line = line.trim_end();
                if line.is_empty() {
                    break;
                }
                if let Some((key, value)) = line.split_once(':') {
                    if key.eq_ignore_ascii_case("x-device-token") {
                        token = Some(value.trim().to_owned());
                    }
                }
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).expect("respond");
            let _ = sender.send(format!(
                "{} {}",
                request_line.trim_end(),
                token.unwrap_or_default()
            ));
        }
    });
    (base, receiver)
}

/// Bob was added on the server, and Ada hidden.
const TRACKED: &str = r#"{"handles":["+15551234567","+15559876543"],
    "chatGuids":["iMessage;+;chat100"],"hiddenHandles":["+15551234567"],
    "removedChatGuids":[],"hash":"h2"}"#;
const ONLY_ADA: &str = r#"{"handles":["+15551234567"],"chatGuids":[],"hash":"h2"}"#;
const ADA_AND_GRACE: &str =
    r#"{"handles":["+15550001111","+15551234567"],"chatGuids":[],"hash":"h2"}"#;

fn paired_state(dir: &TempDir, server_url: &str) -> Arc<StateStore> {
    let state = Arc::new(StateStore::load(dir.path().join("state.json")));
    state.update(|s| {
        s.server_url = Some(server_url.to_owned());
        s.device_token = Some("dev_test".into());
        s.tracked_handles = vec!["+15551234567".into()];
        s.tracked_handles_hash = Some("h1".into());
    });
    state
}

#[test]
fn the_same_tracked_hash_fetches_nothing() {
    let (store, dir) = chat_store();
    let (base, seen) = mock_http(TRACKED);
    let state = paired_state(&dir, &base);

    assert_eq!(feeds::refresh_tracked(&state, &store, "h1"), Ok(None));
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
    assert_eq!(state.get().tracked_chat_guids, Vec::<String>::new());
}

#[test]
fn a_new_tracked_hash_fetches_stores_and_reconciles() {
    let (store, dir) = chat_store();
    let (base, seen) = mock_http(TRACKED);
    let state = paired_state(&dir, &base);
    feeds::reconcile(&store, &Rules::from_state(&state.get())).unwrap();
    assert_eq!(
        stats_log(&store),
        [entry(BOOK_CLUB, 1, false), entry(ADA, 2, false)]
    );

    assert_eq!(
        feeds::refresh_tracked(&state, &store, "h2"),
        Ok(Some(TrackedChange {
            added: 1,
            removed: 0
        }))
    );
    assert_eq!(
        seen.recv_timeout(Duration::from_secs(5)).unwrap(),
        "GET /api/imessage/tracked-handles HTTP/1.1 dev_test"
    );
    let saved = state.get();
    assert_eq!(saved.tracked_chat_guids, [BOOK_CLUB]);
    assert_eq!(saved.hidden_handles, ["+15551234567"]);
    assert_eq!(saved.tracked_handles_hash.as_deref(), Some("h2"));
    assert_eq!(
        stats_log(&store),
        [
            entry(BOOK_CLUB, 1, false),
            entry(ADA, 2, false),
            entry(SKI_TRIP, 3, false),
            entry(BOB, 4, false)
        ],
        "Bob brings in the ski trip"
    );
}

fn marked(state: &StateStore, guid: &str) -> (bool, bool) {
    let saved = state.get();
    (
        saved.backfill.contains_key(guid),
        saved.sent_chats.contains_key(guid),
    )
}

fn mark_uploaded(state: &StateStore, guids: &[&str]) {
    state.update(|s| {
        for guid in guids {
            s.backfill.insert((*guid).to_owned(), BACKFILL_DONE);
            s.sent_chats.insert((*guid).to_owned(), "fp".into());
        }
    });
}

#[test]
fn a_tombstone_clears_the_chats_upload_marks() {
    let (store, dir) = chat_store();
    let state = paired_state(&dir, "http://127.0.0.1:9");
    assert!(feeds::reconcile_state(&state, &store).unwrap());
    mark_uploaded(&state, &[ADA, BOOK_CLUB]);

    state.update(|s| s.ai_hidden_chat_guids.push(ADA.into()));
    assert!(feeds::reconcile_state(&state, &store).unwrap());
    assert_eq!(marked(&state, ADA), (true, true), "hiding deletes nothing");

    state.update(|s| s.removed_chat_guids.push(ADA.into()));
    assert!(feeds::reconcile_state(&state, &store).unwrap());
    assert_eq!(marked(&state, ADA), (false, false));
    assert_eq!(marked(&state, BOOK_CLUB), (true, true));
}

#[test]
fn leaving_and_coming_back_between_backfill_passes_leaves_no_mark() {
    let (store, dir) = chat_store();
    let state = paired_state(&dir, "http://127.0.0.1:9");
    feeds::reconcile_state(&state, &store).unwrap();
    mark_uploaded(&state, &[ADA]);

    state.update(|s| s.tracked_handles.clear());
    feeds::reconcile_state(&state, &store).unwrap();
    state.update(|s| s.tracked_handles = vec!["+15551234567".into()]);
    feeds::reconcile_state(&state, &store).unwrap();

    assert_eq!(
        stats_log(&store).last(),
        Some(&entry(ADA, 6, false)),
        "back in the feed"
    );
    assert_eq!(
        marked(&state, ADA),
        (false, false),
        "the history uploads again"
    );
}

#[test]
fn a_tracked_set_that_drops_a_chat_clears_its_upload_marks() {
    let (store, dir) = chat_store();
    let (base, _seen) = mock_http(ONLY_ADA);
    let state = paired_state(&dir, &base);
    state.update(|s| s.tracked_handles.push("+15559876543".into()));
    feeds::reconcile_state(&state, &store).unwrap();
    mark_uploaded(&state, &[ADA, SKI_TRIP]);

    feeds::refresh_tracked(&state, &store, "h2").unwrap();
    assert_eq!(marked(&state, SKI_TRIP), (false, false));
    assert_eq!(marked(&state, ADA), (true, true));
}

#[test]
fn the_reconcile_after_hello_reports_its_tombstones() {
    let (store, _dir) = chat_store();
    feeds::reconcile(&store, &adding(&["+15551234567"])).unwrap();
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = heard.clone();
    let handler = StoreHandler::new(store.clone(), "0.16.0", |_| {})
        .with_rules(|| ada_without(ADA))
        .with_tombstoned(move |keys| sink.lock().unwrap().extend(keys));

    handler.reconcile_feeds();
    assert_eq!(*heard.lock().unwrap(), [ADA]);
    handler.reconcile_feeds();
    assert_eq!(*heard.lock().unwrap(), [ADA], "nothing new to report");
}

async fn next_json(ws: &mut WebSocketStream<TcpStream>) -> Value {
    let frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("frame within 5s")
        .expect("socket open")
        .expect("frame");
    serde_json::from_str(frame.to_text().unwrap()).unwrap()
}

/// `server.info` answers at once; a new hash then refreshes in the background and sends `changed`.
#[tokio::test]
async fn server_info_with_a_new_tracked_hash_ends_in_a_changed_frame() {
    let (store, dir) = chat_store();
    let (base, seen) = mock_http(TRACKED);
    let state = paired_state(&dir, &base);
    feeds::reconcile(&store, &Rules::from_state(&state.get())).unwrap();
    let changed = Arc::new(Notify::new());

    let access_state = state.clone();
    let (refresh_state, refresh_store, trigger) = (state.clone(), store.clone(), changed.clone());
    let handler = Arc::new(
        StoreHandler::new(store.clone(), "0.16.0", |_| {})
            .with_rules(move || Rules::from_state(&access_state.get()))
            .with_tracked_hash(move |hash| {
                let (state, store, trigger) = (
                    refresh_state.clone(),
                    refresh_store.clone(),
                    trigger.clone(),
                );
                thread::spawn(move || {
                    if matches!(feeds::refresh_tracked(&state, &store, &hash), Ok(Some(_))) {
                        trigger.notify_waiters();
                    }
                });
            }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/api/device/link", listener.local_addr().unwrap());
    let epoch = store.read(feed::epoch).unwrap();

    let server = async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        let hello = next_json(&mut ws).await;
        assert_eq!(
            hello["params"]["feeds"],
            json!({"imessage.stats": {"epoch": epoch, "head": 2}})
        );
        assert!(hello["params"]["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("feed.changes")));
        assert!(!hello["params"]["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("stats")));

        let info = json!({"id": "1", "method": "server.info",
            "params": {"requiredVersion": "0.1.0", "trackedHash": "h1"}});
        ws.send(Message::text(info.to_string())).await.unwrap();
        assert_eq!(next_json(&mut ws).await, json!({"id": "1", "result": {}}));

        let info = json!({"id": "2", "method": "server.info",
            "params": {"requiredVersion": "0.1.0", "trackedHash": "h2"}});
        ws.send(Message::text(info.to_string())).await.unwrap();
        assert_eq!(next_json(&mut ws).await, json!({"id": "2", "result": {}}));
        assert_eq!(
            next_json(&mut ws).await,
            json!({"method": "changed", "params": {"feeds": {
                "imessage.stats": {"epoch": epoch, "head": 4},
            }}})
        );

        let reply = json!({"id": "3", "method": "feed.changes",
            "params": {"feed": "imessage.stats", "since": 2}});
        ws.send(Message::text(reply.to_string())).await.unwrap();
        let reply = next_json(&mut ws).await;
        assert_eq!(reply["result"]["items"][0]["key"], SKI_TRIP);
        assert_eq!(reply["result"]["digest"]["count"], 4);
        ws.close(None).await.unwrap();
    };

    let reset = Notify::new();
    let client = session::run(
        &url,
        "dev_test",
        "0.16.0",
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
    let requests: Vec<String> = seen.try_iter().collect();
    assert_eq!(requests.len(), 1, "only the new hash fetched: {requests:?}");
}

/// The server dropped Bob and added Grace: the log gets counts, never handles.
#[test]
fn a_server_change_to_the_tracked_set_is_counted_for_the_activity_log() {
    let (store, dir) = chat_store();
    let (base, _seen) = mock_http(ADA_AND_GRACE);
    let state = paired_state(&dir, &base);
    state.update(|s| s.tracked_handles.push("+15559876543".into()));

    let change = feeds::refresh_tracked(&state, &store, "h2")
        .unwrap()
        .expect("fetched");
    assert_eq!(
        change,
        TrackedChange {
            added: 1,
            removed: 1
        }
    );
    let entry = serde_json::to_value(change.activity()).unwrap();
    assert_eq!(entry["method"], "people.updated");
    assert_eq!(
        (entry["added"].clone(), entry["removed"].clone()),
        (json!(1), json!(1))
    );
    assert!(entry.get("query").is_none());
    assert!(!entry.to_string().contains("+1555"));
}

/// An ingest pass holds the writer for its whole run; `hello` must not wait for it.
#[tokio::test]
async fn hello_goes_out_while_an_ingest_holds_the_store() {
    let (store, dir) = chat_store();
    let state = Arc::new(StateStore::load(dir.path().join("state.json")));
    state.update(|s| s.tracked_handles_hash = Some("h".into()));
    state.update(|s| s.tracked_handles = vec!["+15551234567".into()]);
    let access_state = state.clone();
    let handler = Arc::new(
        StoreHandler::new(store.clone(), "0.16.0", |_| {})
            .with_rules(move || Rules::from_state(&access_state.get())),
    );
    let epoch = store.read(feed::epoch).unwrap();

    let (held, release) = (mpsc::channel::<()>(), mpsc::channel::<()>());
    let (held_tx, held_rx) = held;
    let (release_tx, release_rx) = release;
    let writer = {
        let store = store.clone();
        thread::spawn(move || {
            store
                .write(|_| {
                    held_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok(())
                })
                .unwrap();
        })
    };
    held_rx.recv().unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/api/device/link", listener.local_addr().unwrap());
    let server = async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        let hello = next_json(&mut ws).await;
        assert_eq!(hello["method"], "hello");
        assert_eq!(
            hello["params"]["feeds"],
            json!({"imessage.stats": {"epoch": epoch, "head": 0}})
        );

        ws.send(Message::text(r#"{"id":"1","method":"ping"}"#))
            .await
            .unwrap();
        assert_eq!(
            next_json(&mut ws).await["id"],
            "1",
            "requests are answered meanwhile"
        );

        release_tx.send(()).unwrap();
        assert_eq!(
            next_json(&mut ws).await,
            json!({"method": "changed", "params": {"feeds": {
                "imessage.stats": {"epoch": epoch, "head": 2},
            }}})
        );
        ws.close(None).await.unwrap();
    };

    let (reset, changed) = (Notify::new(), Notify::new());
    let client = session::run(
        &url,
        "dev_test",
        "0.16.0",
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
    writer.join().unwrap();
}

#[test]
fn signing_in_again_removes_nothing_before_the_added_people_are_known() {
    let (store, dir) = chat_store();
    let state = paired_state(&dir, "http://127.0.0.1:9");
    let added = |s: &mut AgentState| {
        s.tracked_handles = vec!["+15551234567".into()];
        s.tracked_handles_hash = Some("h".into());
    };
    state.update(added);
    feeds::reconcile_state(&state, &store).unwrap();
    let before = stats_log(&store);
    assert!(before.iter().any(|(_, _, removed)| !removed));

    // As `sync::pairing` leaves it.
    state.update(|s| {
        s.tracked_handles.clear();
        s.tracked_handles_hash = None;
        s.access_unknown = true;
    });
    let handler = {
        let state = state.clone();
        StoreHandler::new(store.clone(), "0.24.0", |_| {})
            .with_rules(move || Rules::from_state(&state.get()))
            .with_tombstoned(|keys| assert_eq!(keys, Vec::<String>::new()))
    };
    for settle in [|_: &mut AgentState| {}, added] {
        state.update(settle);
        handler.reconcile_feeds();
        assert!(!feeds::reconcile_state(&state, &store).unwrap());
        assert_eq!(stats_log(&store), before);
        assert!(handler.feeds().is_none());
        let pulled = handler.call("feed.changes", json!({"feed": IMESSAGE_STATS, "since": 0}));
        assert!(pulled.is_err());
    }

    state.update(|s| s.access_unknown = false);
    handler.reconcile_feeds();
    assert_eq!(stats_log(&store), before);
    assert!(handler.feeds().is_some());
}
