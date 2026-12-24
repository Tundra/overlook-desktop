//! People tab: state derivation and paging over the local store, and the add
//! call against a local mock server.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;

use crm_desktop_lib::addressbook::Names;
use crm_desktop_lib::people::api::{
    AddAction, AddChat, AddResponse, Candidate, PeopleClient, PeopleErrorKind, Tracked,
};
use crm_desktop_lib::people::{
    self, apply_tracked, mark_added, mark_person_hidden, HiddenChat, PeopleQuery, Person,
    PersonState,
};
use crm_desktop_lib::rules::Rules;
use crm_desktop_lib::state::AgentState;
use crm_desktop_lib::store::Store;
use rusqlite::Connection;
use tempfile::TempDir;

mod common;

const T0: i64 = 700_000_000;

const ADA: &str = "iMessage;-;+15551234567";
const ADA_SMS: &str = "SMS;-;(555) 123-4567";
const BOB: &str = "iMessage;-;Bob@Example.com";
const STRANGER: &str = "iMessage;-;+15550000000";
const WEEKEND: &str = "iMessage;+;chat999";
const UNNAMED: &str = "iMessage;+;chat555";

/// Two spellings of Ada's number, a mixed-case email, a stranger, a named group
/// and an unnamed one. Newest first: UNNAMED, WEEKEND, STRANGER, BOB, ADA_SMS, ADA.
fn chat_db() -> Connection {
    let conn = common::empty_chat_db();
    conn.execute_batch(&format!(
        "INSERT INTO handle (ROWID, id) VALUES
            (1, '+15551234567'), (2, '(555) 123-4567'), (3, 'Bob@Example.com'),
            (4, '+15550000000'), (5, '+15559876543');
         INSERT INTO chat (ROWID, guid, chat_identifier, display_name, style) VALUES
            (1, '{ADA}', '+15551234567', NULL, 45),
            (2, '{ADA_SMS}', '(555) 123-4567', NULL, 45),
            (3, '{BOB}', 'Bob@Example.com', NULL, 45),
            (4, '{STRANGER}', '+15550000000', NULL, 45),
            (5, '{WEEKEND}', 'chat999', 'Weekend Plans', 43),
            (6, '{UNNAMED}', 'chat555', NULL, 43);
         INSERT INTO chat_handle_join (chat_id, handle_id) VALUES
            (1, 1), (2, 2), (3, 3), (4, 4), (5, 1), (5, 5), (6, 3), (6, 5);
         INSERT INTO message (ROWID, guid, text, date, handle_id) VALUES
            (1, 'm1', 'a', {T0}, 1), (2, 'm2', 'b', {T0} + 10, 2), (3, 'm3', 'c', {T0} + 20, 3),
            (4, 'm4', 'd', {T0} + 30, 4), (5, 'm5', 'e', {T0} + 40, 5), (6, 'm6', 'f', {T0} + 50, 5);
         INSERT INTO chat_message_join (chat_id, message_id, message_date) VALUES
            (1, 1, {T0}), (2, 2, {T0} + 10), (3, 3, {T0} + 20), (4, 4, {T0} + 30),
            (5, 5, {T0} + 40), (6, 6, {T0} + 50);"
    ))
    .expect("seed");
    conn
}

fn names() -> Names {
    Names::from([
        ("+15551234567".to_string(), "Ada Lovelace".to_string()),
        ("+15559876543".to_string(), "Grace Hopper".to_string()),
    ])
}

fn ingested(chat_db: &Connection) -> (Store, TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = Store::open(dir.path().join("overlook.db")).expect("open store");
    store.ingest(chat_db, &names()).expect("ingest");
    (store, dir)
}

fn all_people(store: &Store, rules: &Rules) -> Vec<Person> {
    store
        .read(|conn| {
            people::list(
                conn,
                rules,
                &PeopleQuery {
                    limit: 100,
                    ..Default::default()
                },
            )
        })
        .expect("list")
        .rows
}

fn row<'a>(rows: &'a [Person], guid: &str) -> &'a Person {
    rows.iter()
        .find(|p| p.chat_guid == guid)
        .expect("row present")
}

fn rules(cloud_storage: bool) -> Rules {
    Rules {
        cloud_storage,
        // As the server sends them: E.164 and lowercased email.
        added_handles: HashSet::from(["+15551234567".into(), "bob@example.com".into()]),
        stored_chats: HashSet::from([WEEKEND.into()]),
        ..Rules::default()
    }
}

#[test]
fn state_follows_the_people_added() {
    let (store, _dir) = ingested(&chat_db());
    let rows = all_people(&store, &rules(false));

    assert_eq!(
        rows.iter()
            .map(|p| p.chat_guid.as_str())
            .collect::<Vec<_>>(),
        [UNNAMED, WEEKEND, STRANGER, BOB, ADA_SMS, ADA],
        "newest first"
    );
    assert_eq!(row(&rows, ADA).state, PersonState::Overlook);
    assert_eq!(
        row(&rows, ADA_SMS).state,
        PersonState::Overlook,
        "a formatted number normalizes to the tracked E.164 value"
    );
    assert_eq!(
        row(&rows, BOB).state,
        PersonState::Overlook,
        "emails match case-insensitively"
    );
    assert_eq!(row(&rows, STRANGER).state, PersonState::Mac);
    assert_eq!(row(&rows, WEEKEND).state, PersonState::Overlook);
    assert_eq!(
        row(&rows, UNNAMED).state,
        PersonState::Overlook,
        "one added member brings in the group"
    );
}

#[test]
fn hiding_does_not_change_the_cloud_copy() {
    let (store, _dir) = ingested(&chat_db());
    let mut hiding = rules(true);
    hiding.hidden_chats.insert(WEEKEND.into());
    let rows = all_people(&store, &hiding);

    assert_eq!(row(&rows, WEEKEND).state, PersonState::Cloud);
    assert!(row(&rows, WEEKEND).hidden_from_ai);
}

#[test]
fn a_hidden_person_is_named_as_the_reason_for_their_groups() {
    let (store, _dir) = ingested(&chat_db());
    let mut hiding = rules(false);
    hiding.hidden_handles.insert("+15551234567".into());
    hiding.hidden_chats.insert(UNNAMED.into());

    let rows = all_people(&store, &hiding);
    assert!(row(&rows, ADA_SMS).person_hidden);
    assert!(row(&rows, WEEKEND).hidden_from_ai);
    assert!(!row(&rows, WEEKEND).person_hidden);
    assert!(!row(&rows, BOB).hidden_from_ai);

    let hidden = store.read(|conn| people::hidden(conn, &hiding)).unwrap();
    let reason = |guid: &str| hidden.iter().find(|chat| chat.chat_guid == guid);
    assert_eq!(
        reason(WEEKEND),
        Some(&HiddenChat {
            chat_guid: WEEKEND.into(),
            hidden_chat: false,
            people: vec!["Ada Lovelace".into()],
        })
    );
    let unnamed = reason(UNNAMED).unwrap();
    assert!(unnamed.hidden_chat && unnamed.people.is_empty());
    assert_eq!(hidden.len(), 4, "Ada's two chats, her group, and one chat");
}

#[test]
fn cloud_storage_turns_added_rows_into_cloud_copies() {
    let (store, _dir) = ingested(&chat_db());
    let rows = all_people(&store, &rules(true));

    assert_eq!(row(&rows, ADA).state, PersonState::Cloud);
    assert_eq!(row(&rows, WEEKEND).state, PersonState::Cloud);
    assert_eq!(
        row(&rows, STRANGER).state,
        PersonState::Mac,
        "cloud storage only covers added people"
    );
}

#[test]
fn rows_carry_names_handles_and_hidden_flag() {
    let (store, _dir) = ingested(&chat_db());
    let mut hiding = rules(false);
    hiding.hidden_chats.insert(STRANGER.into());
    let rows = all_people(&store, &hiding);

    let ada = row(&rows, ADA_SMS);
    assert_eq!(ada.name, "Ada Lovelace");
    assert_eq!(ada.handle.as_deref(), Some("(555) 123-4567"));
    assert!(!ada.is_group);
    assert_eq!(ada.message_count, 1);
    assert!(ada.last_message_at.is_some());

    let stranger = row(&rows, STRANGER);
    assert_eq!(stranger.name, "(555) 000-0000");
    assert!(stranger.hidden_from_ai);
    assert!(!ada.hidden_from_ai);

    let weekend = row(&rows, WEEKEND);
    assert!(weekend.is_group);
    assert_eq!(weekend.name, "Weekend Plans");
    assert_eq!(weekend.handle, None);
    let mut members = weekend.members.clone();
    members.sort();
    assert_eq!(members, ["Ada Lovelace", "Grace Hopper"]);

    let mut unnamed = row(&rows, UNNAMED).name.split(", ").collect::<Vec<_>>();
    unnamed.sort_unstable();
    assert_eq!(
        unnamed,
        ["Bob@Example.com", "Grace Hopper"],
        "an unnamed group is labelled by its members"
    );
}

#[test]
fn marking_added_uses_the_same_keys_as_tracking() {
    let (store, _dir) = ingested(&chat_db());
    let chat = |guid: &str| {
        store
            .read(|conn| people::find_chat(conn, guid))
            .expect("find")
            .expect("chat exists")
    };

    let mut state = AgentState::default();
    mark_added(&mut state, &chat(ADA_SMS));
    mark_added(&mut state, &chat(ADA));
    assert_eq!(state.tracked_handles, ["+15551234567"], "deduplicated");
    mark_person_hidden(&mut state, &chat(ADA_SMS), true);
    mark_person_hidden(&mut state, &chat(ADA), true);
    assert_eq!(state.hidden_handles, ["+15551234567"]);

    let rows = all_people(&store, &Rules::from_state(&state));
    assert_eq!(row(&rows, ADA).state, PersonState::Overlook);
    assert!(row(&rows, ADA).person_hidden);
    assert_eq!(row(&rows, WEEKEND).state, PersonState::Overlook);
    assert_eq!(row(&rows, BOB).state, PersonState::Mac);
    mark_person_hidden(&mut state, &chat(ADA), false);
    assert_eq!(state.hidden_handles, Vec::<String>::new());

    apply_tracked(
        &mut state,
        Tracked {
            handles: vec!["bob@example.com".into()],
            chat_guids: Vec::new(),
            hidden_handles: vec!["bob@example.com".into()],
            removed_chat_guids: vec![WEEKEND.into()],
            hash: "h1".into(),
        },
    );
    assert_eq!(state.tracked_handles, ["bob@example.com"]);
    assert_eq!(state.tracked_chat_guids, Vec::<String>::new());
    assert_eq!(state.hidden_handles, ["bob@example.com"]);
    assert_eq!(state.removed_chat_guids, [WEEKEND]);
    assert_eq!(state.tracked_handles_hash.as_deref(), Some("h1"));
    assert!(store
        .read(|conn| people::find_chat(conn, "nope"))
        .expect("find")
        .is_none());
}

fn many_chats(count: i64) -> Connection {
    let conn = common::empty_chat_db();
    let tx = conn.unchecked_transaction().expect("tx");
    for i in 1..=count {
        let number = format!("+1555{i:07}");
        let label = if i % 10 == 0 { "Climbing" } else { "" };
        tx.execute(
            "INSERT INTO handle (ROWID, id) VALUES (?1, ?2)",
            rusqlite::params![i, number],
        )
        .expect("handle");
        tx.execute(
            "INSERT INTO chat (ROWID, guid, chat_identifier, display_name, style)
             VALUES (?1, ?2, ?3, NULLIF(?4, ''), 45)",
            rusqlite::params![i, format!("iMessage;-;{number}"), number, label],
        )
        .expect("chat");
        tx.execute(
            "INSERT INTO chat_handle_join (chat_id, handle_id) VALUES (?1, ?1)",
            [i],
        )
        .expect("join");
        tx.execute(
            "INSERT INTO message (ROWID, guid, text, date, handle_id) VALUES (?1, ?2, 'hi', ?3, ?1)",
            rusqlite::params![i, format!("m{i}"), T0 + i],
        )
        .expect("message");
        tx.execute(
            "INSERT INTO chat_message_join (chat_id, message_id, message_date) VALUES (?1, ?1, ?2)",
            [i, T0 + i],
        )
        .expect("message join");
    }
    tx.commit().expect("commit");
    conn
}

fn page(store: &Store, query: Option<&str>, limit: u32, offset: u32) -> (Vec<String>, i64) {
    let page = store
        .read(|conn| {
            people::list(
                conn,
                &Rules::default(),
                &PeopleQuery {
                    query,
                    limit,
                    offset,
                    ..Default::default()
                },
            )
        })
        .expect("list");
    (
        page.rows.into_iter().map(|p| p.chat_guid).collect(),
        page.total,
    )
}

#[test]
fn pages_newest_first_with_total() {
    let (store, _dir) = ingested(&many_chats(250));

    let (first, total) = page(&store, None, 100, 0);
    assert_eq!(total, 250);
    assert_eq!(first.len(), 100);
    assert_eq!(first[0], "iMessage;-;+15550000250");

    let (second, _) = page(&store, None, 100, 100);
    assert_eq!(second[0], "iMessage;-;+15550000150");
    assert!(first.iter().all(|guid| !second.contains(guid)));

    let (last, total) = page(&store, None, 100, 200);
    assert_eq!((last.len(), total), (50, 250));
    assert_eq!(
        last.last().map(String::as_str),
        Some("iMessage;-;+15550000001")
    );

    let (past_end, total) = page(&store, None, 100, 300);
    assert_eq!(past_end, Vec::<String>::new());
    assert_eq!(total, 250);

    let (capped, _) = page(&store, None, 10_000, 0);
    assert_eq!(capped.len(), people::MAX_PAGE as usize);
}

#[test]
fn search_filters_rows_and_total() {
    let (store, _dir) = ingested(&many_chats(250));

    let (rows, total) = page(&store, Some("  climbing "), 10, 0);
    assert_eq!(total, 25, "trimmed, case-insensitive label match");
    assert_eq!(rows.len(), 10);
    assert_eq!(rows[0], "iMessage;-;+15550000250");

    let (rows, total) = page(&store, Some("+15550000042"), 100, 0);
    assert_eq!((rows, total), (vec!["iMessage;-;+15550000042".into()], 1));

    let (_, total) = page(&store, Some("   "), 100, 0);
    assert_eq!(total, 250, "a blank query lists everything");
}

#[test]
fn people_and_groups_list_and_count_separately() {
    let (store, _dir) = ingested(&chat_db());
    let list = |is_group| {
        let page = store
            .read(|conn| {
                people::list(
                    conn,
                    &Rules::default(),
                    &PeopleQuery {
                        is_group,
                        limit: 100,
                        ..Default::default()
                    },
                )
            })
            .expect("list");
        let guids: Vec<String> = page.rows.into_iter().map(|p| p.chat_guid).collect();
        (guids, page.total)
    };

    let groups = vec![UNNAMED.to_string(), WEEKEND.into()];
    let direct = vec![STRANGER.to_string(), BOB.into(), ADA_SMS.into(), ADA.into()];
    assert_eq!(list(Some(true)), (groups, 2));
    assert_eq!(list(Some(false)), (direct, 4));
    assert_eq!(list(None).1, 6);
}

/// One request as the mock server saw it.
struct Seen {
    request_line: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// Answers one request with `status` and `body`, and hands back what it received.
fn mock_server(status: &str, body: &str) -> (String, mpsc::Receiver<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let (sender, receiver) = mpsc::channel();
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        let mut request_line = String::new();
        reader.read_line(&mut request_line).expect("request line");
        let mut headers = Vec::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).expect("header");
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            let (key, value) = line.split_once(':').expect("header colon");
            headers.push((key.trim().to_string(), value.trim().to_string()));
        }
        let length = headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
            .map_or(0, |(_, value)| value.parse().expect("length"));
        let mut body = vec![0; length];
        reader.read_exact(&mut body).expect("body");
        stream.write_all(response.as_bytes()).expect("respond");
        let _ = sender.send(Seen {
            request_line: request_line.trim_end().to_string(),
            headers,
            body: String::from_utf8(body).expect("utf8"),
        });
    });
    (base, receiver)
}

fn direct_chat() -> AddChat {
    AddChat {
        chat_guid: ADA.into(),
        is_group: false,
        handle: "+15551234567".into(),
        contact_name: Some("Ada Lovelace".into()),
        display_name: None,
        participants: Vec::new(),
        original_group_id: None,
        last_message_at: Some("2023-03-07T21:46:40.000Z".into()),
        message_count: 3,
    }
}

#[test]
fn add_posts_the_chat_and_action_with_the_device_token() {
    let (base, seen) = mock_server(
        "200 OK",
        r#"{"status":"needs-choice","candidates":[{"connectionId":"c1","name":"Ada Lovelace"},{"connectionId":"c2","name":"Ada L."}]}"#,
    );
    let response = PeopleClient::new(&format!("{base}/"))
        .expect("client")
        .add("tok-123", &direct_chat(), &AddAction::Auto)
        .expect("add");

    assert_eq!(
        response,
        AddResponse::NeedsChoice {
            candidates: vec![
                Candidate {
                    connection_id: "c1".into(),
                    name: "Ada Lovelace".into()
                },
                Candidate {
                    connection_id: "c2".into(),
                    name: "Ada L.".into()
                },
            ]
        }
    );

    let request = seen.recv().expect("request");
    assert_eq!(request.request_line, "POST /api/device/people/add HTTP/1.1");
    assert_eq!(request.header("x-device-token"), Some("tok-123"));
    assert_eq!(request.header("content-type"), Some("application/json"));
    let body: serde_json::Value = serde_json::from_str(&request.body).expect("json body");
    assert_eq!(
        body,
        serde_json::json!({
            "chat": {
                "chatGuid": ADA,
                "isGroup": false,
                "handle": "+15551234567",
                "contactName": "Ada Lovelace",
                "lastMessageAt": "2023-03-07T21:46:40.000Z",
                "messageCount": 3
            },
            "action": { "kind": "auto" }
        })
    );
}

#[test]
fn add_group_sends_participants_and_parses_connection_ids() {
    let (base, seen) = mock_server(
        "200 OK",
        r#"{"status":"added","connectionIds":["c1","c2"],"created":true}"#,
    );
    let chat = AddChat {
        chat_guid: WEEKEND.into(),
        is_group: true,
        handle: "chat999".into(),
        contact_name: None,
        display_name: Some("Weekend Plans".into()),
        participants: vec![crm_desktop_lib::store::query::Participant {
            handle: "+15559876543".into(),
            contact_name: Some("Grace Hopper".into()),
        }],
        original_group_id: Some("A-ORIGIN".into()),
        last_message_at: None,
        message_count: 2,
    };
    let response = PeopleClient::new(&base)
        .expect("client")
        .add("tok", &chat, &AddAction::Create)
        .expect("add");
    assert_eq!(
        response,
        AddResponse::Added {
            connection_id: None,
            connection_ids: vec!["c1".into(), "c2".into()],
            created: true,
        }
    );

    let body: serde_json::Value =
        serde_json::from_str(&seen.recv().expect("request").body).expect("json");
    assert_eq!(body["action"], serde_json::json!({ "kind": "create" }));
    assert_eq!(
        body["chat"]["participants"],
        serde_json::json!([{ "handle": "+15559876543", "contactName": "Grace Hopper" }])
    );
    assert_eq!(body["chat"]["originalGroupId"], "A-ORIGIN");
    assert_eq!(body["chat"]["displayName"], "Weekend Plans");
    assert!(body["chat"].get("lastMessageAt").is_none());
}

#[test]
fn link_action_carries_the_connection_id() {
    let (base, seen) = mock_server(
        "200 OK",
        r#"{"status":"added","connectionId":"c9","created":false}"#,
    );
    let response = PeopleClient::new(&base)
        .expect("client")
        .add(
            "tok",
            &direct_chat(),
            &AddAction::Link {
                connection_id: "c9".into(),
            },
        )
        .expect("add");
    assert_eq!(
        response,
        AddResponse::Added {
            connection_id: Some("c9".into()),
            connection_ids: Vec::new(),
            created: false,
        }
    );
    let body: serde_json::Value =
        serde_json::from_str(&seen.recv().expect("request").body).expect("json");
    assert_eq!(
        body["action"],
        serde_json::json!({ "kind": "link", "connectionId": "c9" })
    );
}

#[test]
fn ui_sends_actions_in_the_contract_shape() {
    let link: AddAction =
        serde_json::from_str(r#"{"kind":"link","connectionId":"c1"}"#).expect("link");
    assert_eq!(
        link,
        AddAction::Link {
            connection_id: "c1".into()
        }
    );
    let auto: AddAction = serde_json::from_str(r#"{"kind":"auto"}"#).expect("auto");
    assert_eq!(auto, AddAction::Auto);

    let to_ui = serde_json::to_value(AddResponse::Added {
        connection_id: Some("c1".into()),
        connection_ids: Vec::new(),
        created: true,
    })
    .expect("serialize");
    assert_eq!(
        to_ui,
        serde_json::json!({ "status": "added", "connectionId": "c1", "created": true })
    );
}

#[test]
fn unauthorized_means_revoked() {
    let (base, _seen) = mock_server("401 Unauthorized", r#"{"error":"Unauthorized"}"#);
    let error = PeopleClient::new(&base)
        .expect("client")
        .add("tok", &direct_chat(), &AddAction::Auto)
        .expect_err("401");
    assert_eq!(error.kind, PeopleErrorKind::Revoked);
    assert!(error.is_revoked());
}

#[test]
fn server_errors_surface_the_server_message() {
    let (base, _seen) = mock_server("400 Bad Request", r#"{"error":"Connection not found"}"#);
    let error = PeopleClient::new(&base)
        .expect("client")
        .add("tok", &direct_chat(), &AddAction::Auto)
        .expect_err("400");
    assert_eq!(error.kind, PeopleErrorKind::Server);
    assert_eq!(
        error.message,
        "Overlook couldn't add this chat: Connection not found"
    );

    let (base, _seen) = mock_server("500 Internal Server Error", "oops");
    let error = PeopleClient::new(&base)
        .expect("client")
        .add("tok", &direct_chat(), &AddAction::Auto)
        .expect_err("500");
    assert_eq!(error.kind, PeopleErrorKind::Server);
    assert!(error.message.contains("500"), "{}", error.message);
}

#[test]
fn missing_endpoint_says_the_server_is_older() {
    let (base, _seen) = mock_server("404 Not Found", "");
    let error = PeopleClient::new(&base)
        .expect("client")
        .add("tok", &direct_chat(), &AddAction::Auto)
        .expect_err("404");
    assert_eq!(error.kind, PeopleErrorKind::Server);
    assert!(error.message.contains("yet"), "{}", error.message);
}

#[test]
fn unreachable_server_is_offline() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    drop(listener);
    let error = PeopleClient::new(&base)
        .expect("client")
        .add("tok", &direct_chat(), &AddAction::Auto)
        .expect_err("refused");
    assert_eq!(error.kind, PeopleErrorKind::Offline);
}

#[test]
fn tracked_handles_refresh_parses_the_server_shape() {
    let (base, seen) = mock_server(
        "200 OK",
        r#"{"handles":["+15551234567"],"chatGuids":["iMessage;+;chat999"],
            "hiddenHandles":["+15551234567"],"removedChatGuids":["iMessage;+;chat555"],"hash":"abc"}"#,
    );
    let tracked = PeopleClient::new(&base)
        .expect("client")
        .tracked("tok")
        .expect("tracked");
    assert_eq!(
        tracked,
        Tracked {
            handles: vec!["+15551234567".into()],
            chat_guids: vec![WEEKEND.into()],
            hidden_handles: vec!["+15551234567".into()],
            removed_chat_guids: vec![UNNAMED.into()],
            hash: "abc".into(),
        }
    );
    let request = seen.recv().expect("request");
    assert_eq!(
        request.request_line,
        "GET /api/imessage/tracked-handles HTTP/1.1"
    );
    assert_eq!(request.header("x-device-token"), Some("tok"));
}

#[test]
fn hiding_a_person_sends_only_their_handle() {
    let (base, seen) = mock_server("200 OK", r#"{"ok":true}"#);
    PeopleClient::new(&base)
        .expect("client")
        .set_hidden("tok", "+15551234567", true)
        .expect("hidden");
    let request = seen.recv().expect("request");
    assert_eq!(
        request.request_line,
        "POST /api/device/people/hide HTTP/1.1"
    );
    assert_eq!(request.header("x-device-token"), Some("tok"));
    let body: serde_json::Value = serde_json::from_str(&request.body).expect("json");
    assert_eq!(
        body,
        serde_json::json!({"handle": "+15551234567", "hidden": true})
    );
}
