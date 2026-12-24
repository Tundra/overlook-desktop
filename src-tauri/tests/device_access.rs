//! The access settings push: what the server learns, when it is sent, and what a refusal does.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;

use crm_desktop_lib::addressbook::Names;
use crm_desktop_lib::state::{self, StateStore, BACKFILL_DONE};
use crm_desktop_lib::store::Store;
use crm_desktop_lib::sync::access::{self, Pushed};
use crm_desktop_lib::sync::api::AccessError;
use serde_json::{json, Value};
use tempfile::TempDir;

mod common;

const ADA: &str = "iMessage;-;+15551234567";
const BOB: &str = "iMessage;-;+15559876543";
const BOOK_CLUB: &str = "iMessage;+;chat100";
const SKI_TRIP: &str = "iMessage;+;chat200";
const GONE: &str = "iMessage;+;chat999";

struct Seen {
    request_line: String,
    token: Option<String>,
    body: Value,
}

/// Answers one request per `(status, body)`, in order, then stops listening. Each request is
/// reported before it is answered.
fn mock_server(responses: Vec<(&'static str, &'static str)>) -> (String, mpsc::Receiver<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        for (status, body) in responses {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut request_line = String::new();
            reader.read_line(&mut request_line).expect("request line");
            let (mut token, mut length) = (None, 0);
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).expect("header");
                let line = line.trim_end();
                if line.is_empty() {
                    break;
                }
                let (key, value) = line.split_once(':').expect("header colon");
                if key.eq_ignore_ascii_case("x-device-token") {
                    token = Some(value.trim().to_owned());
                }
                if key.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse().expect("length");
                }
            }
            let mut raw = vec![0; length];
            reader.read_exact(&mut raw).expect("body");
            sender
                .send(Seen {
                    request_line: request_line.trim_end().to_owned(),
                    token,
                    body: serde_json::from_slice(&raw).expect("json body"),
                })
                .expect("report");
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).expect("respond");
        }
    });
    (base, receiver)
}

const OK: (&str, &str) = ("200 OK", r#"{"storesMessages":true,"aiPaused":false}"#);

/// Ada and Bob direct, the book club and the ski trip as groups.
fn chat_store() -> (Store, TempDir) {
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
                (1, 'a1', 'hi ada', 700000000, 1, 1),
                (2, 'g1', 'hi club', 700000100, 0, 3),
                (3, 'b1', 'hi bob', 700000200, 0, 2),
                (4, 's1', 'hi slopes', 700000300, 0, 3);
             INSERT INTO chat_message_join (chat_id, message_id, message_date) VALUES
                (1, 1, 700000000), (3, 2, 700000100), (2, 3, 700000200), (4, 4, 700000300);"
        ))
        .expect("seed");
    let store = Store::open(dir.path().join("overlook.db")).expect("open store");
    store.ingest(&chat_db, &Names::new()).expect("ingest");
    (store, dir)
}

/// Paired, with Ada (by handle) and the book club (by guid) added.
fn paired(server_url: &str) -> (StateStore, TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let state = StateStore::load(dir.path().join("state.json"));
    state.update(|s| {
        s.server_url = Some(server_url.to_owned());
        s.device_token = Some("dev_test".into());
        s.tracked_handles = vec!["+15551234567".into()];
        s.tracked_chat_guids = vec![BOOK_CLUB.into(), GONE.into()];
    });
    (state, dir)
}

#[test]
fn only_hidden_chats_that_are_added_reach_the_server() {
    let (store, _chats) = chat_store();
    let (base, seen) = mock_server(vec![OK]);
    let (state, _dir) = paired(&base);
    state.update(|s| {
        s.ai_paused = true;
        s.ai_hidden_chat_guids = [SKI_TRIP, BOOK_CLUB, BOB, GONE, ADA]
            .map(String::from)
            .to_vec();
    });

    assert_eq!(access::push(&state, &store), Ok(Pushed::Applied));
    let request = seen.recv().expect("request");
    assert_eq!(request.request_line, "POST /api/device/access HTTP/1.1");
    assert_eq!(request.token.as_deref(), Some("dev_test"));
    assert_eq!(
        request.body,
        json!({"cloudStorage": false, "aiPaused": true, "hiddenChatGuids": [BOOK_CLUB, ADA]}),
        "Bob and the ski trip are not added, and a chat no longer on this Mac cannot be resolved"
    );
}

#[test]
fn an_acknowledged_state_is_not_sent_again() {
    let (store, _chats) = chat_store();
    let (base, seen) = mock_server(vec![OK, OK]);
    let (state, _dir) = paired(&base);

    assert_eq!(access::push(&state, &store), Ok(Pushed::Applied));
    assert!(state.get().access_acked.is_some());
    assert_eq!(access::push(&state, &store), Ok(Pushed::Unchanged));

    state.update(|s| s.ai_hidden_chat_guids.push(ADA.into()));
    assert_eq!(access::push(&state, &store), Ok(Pushed::Applied));
    let bodies: Vec<Value> = seen.try_iter().map(|r| r.body).collect();
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[1]["hiddenChatGuids"], json!([ADA]));
}

#[test]
fn hiding_a_chat_that_is_not_added_sends_nothing() {
    let (store, _chats) = chat_store();
    let (base, _seen) = mock_server(vec![OK]);
    let (state, _dir) = paired(&base);
    assert_eq!(access::push(&state, &store), Ok(Pushed::Applied));

    state.update(|s| s.ai_hidden_chat_guids.push(BOB.into()));
    assert_eq!(access::push(&state, &store), Ok(Pushed::Unchanged));
}

#[test]
fn a_failed_push_is_retried_until_acknowledged() {
    let (store, _chats) = chat_store();
    let (base, seen) = mock_server(vec![("500 Internal Server Error", "{}"), OK]);
    let (state, dir) = paired(&base);
    state.update(|s| s.ai_paused = true);

    assert_eq!(
        access::push(&state, &store),
        Err(AccessError::Server("500 Internal Server Error".into()))
    );
    assert_eq!(state.get().access_acked, None);

    let restarted = StateStore::load(dir.path().join("state.json"));
    assert_eq!(access::push(&restarted, &store), Ok(Pushed::Applied));
    assert!(restarted.get().access_acked.is_some());
    assert_eq!(seen.try_iter().count(), 2);
}

#[test]
fn offline_keeps_the_settings_for_the_next_try() {
    let (store, _chats) = chat_store();
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    drop(listener);
    let (state, _dir) = paired(&base);
    access::set_cloud_storage(&state, true);

    let error = access::push(&state, &store).unwrap_err();
    assert_eq!(error, AccessError::Offline);
    assert!(error.to_string().contains("reconnects"));
    assert!(state.get().cloud_storage);
    assert_eq!(state.get().access_acked, None);
}

#[test]
fn another_active_mac_refuses_turning_cloud_storage_on() {
    let (store, _chats) = chat_store();
    let (base, _seen) = mock_server(vec![("409 Conflict", r#"{"error":"not_active_device"}"#)]);
    let (state, _dir) = paired(&base);
    access::set_cloud_storage(&state, true);

    assert_eq!(
        access::push(&state, &store),
        Err(AccessError::NotActiveDevice)
    );
    let saved = state.get();
    assert!(
        !saved.cloud_storage,
        "the switch must not claim uploads the server refuses"
    );
    assert_eq!(saved.access_acked, None);
}

#[test]
fn another_active_mac_leaves_other_settings_alone() {
    let (store, _chats) = chat_store();
    let (base, _seen) = mock_server(vec![("409 Conflict", r#"{"error":"not_active_device"}"#)]);
    let (state, _dir) = paired(&base);
    state.update(|s| s.ai_paused = true);

    assert_eq!(
        access::push(&state, &store),
        Err(AccessError::NotActiveDevice)
    );
    assert!(state.get().ai_paused);
    assert_eq!(state.get().access_acked, None);
}

#[test]
fn turning_cloud_storage_off_forgets_upload_progress() {
    let dir = tempfile::tempdir().expect("tempdir");
    let state = StateStore::load(dir.path().join("state.json"));
    state.update(|s| {
        s.cloud_storage = true;
        s.backfill.insert(ADA.into(), BACKFILL_DONE);
    });
    access::set_cloud_storage(&state, false);
    assert!(!state.get().cloud_storage);
    assert!(state.get().backfill.is_empty());
}

#[test]
fn a_revoked_token_is_reported() {
    let (store, _chats) = chat_store();
    let (base, _seen) = mock_server(vec![("401 Unauthorized", r#"{"error":"Unauthorized"}"#)]);
    let (state, _dir) = paired(&base);
    assert_eq!(access::push(&state, &store), Err(AccessError::Revoked));
    assert_eq!(state.get().access_acked, None);
}

#[test]
fn unpaired_sends_nothing() {
    let (store, _chats) = chat_store();
    let dir = tempfile::tempdir().expect("tempdir");
    let state = StateStore::load(dir.path().join("state.json"));
    access::set_cloud_storage(&state, true);
    assert_eq!(access::push(&state, &store), Ok(Pushed::Unpaired));
}

#[test]
fn pairing_again_pushes_again() {
    let (store, _chats) = chat_store();
    let (base, seen) = mock_server(vec![OK, OK]);
    let (state, _dir) = paired(&base);
    assert_eq!(access::push(&state, &store), Ok(Pushed::Applied));

    state.update(|s| *s = state::unpaired(s));
    assert_eq!(state.get().access_acked, None);
    state.update(|s| {
        s.server_url = Some(base.clone());
        s.device_token = Some("dev_test".into());
    });
    assert_eq!(access::push(&state, &store), Ok(Pushed::Applied));
    assert_eq!(seen.try_iter().count(), 2);
}
