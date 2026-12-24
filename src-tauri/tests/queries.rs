//! Integration tests against a synthetic `chat.db`.
//!
//! Building the fixture in code (rather than committing a copy of a real
//! database) keeps personal message data out of the repo and makes these tests
//! deterministic and CI-runnable. The schema mirrors the subset of the real
//! `chat.db` that `queries.rs` touches.

use crm_desktop_lib::addressbook::Names;
use crm_desktop_lib::chatdb::queries::{list_conversations, list_messages};
use rusqlite::Connection;

const APPLE_EPOCH_OFFSET_MS: i64 = 978_307_200_000;

/// An `attributedBody` blob shaped like the real typedstream layout.
fn attributed_body(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    assert!(
        bytes.len() < 0x80,
        "test helper only emits short-form lengths"
    );

    let mut blob = Vec::new();
    blob.extend_from_slice(b"\x04\x0bstreamtyped\x81\xe8\x03\x84\x01\x40\x84\x84\x84");
    blob.extend_from_slice(b"NSString");
    blob.extend_from_slice(&[0x01, 0x94, 0x84, 0x01, b'+']);
    blob.push(u8::try_from(bytes.len()).unwrap());
    blob.extend_from_slice(bytes);
    blob.extend_from_slice(b"\x86\x84\x02iI");
    blob
}

fn schema(conn: &Connection) {
    conn.execute_batch(
        "CREATE TABLE handle (
            ROWID INTEGER PRIMARY KEY AUTOINCREMENT,
            id TEXT NOT NULL,
            service TEXT
         );
         CREATE TABLE chat (
            ROWID INTEGER PRIMARY KEY AUTOINCREMENT,
            guid TEXT,
            chat_identifier TEXT,
            display_name TEXT,
            style INTEGER,
            room_name TEXT
         );
         CREATE TABLE message (
            ROWID INTEGER PRIMARY KEY AUTOINCREMENT,
            guid TEXT,
            text TEXT,
            attributedBody BLOB,
            date INTEGER,
            is_from_me INTEGER DEFAULT 0,
            handle_id INTEGER DEFAULT 0,
            service TEXT,
            cache_has_attachments INTEGER DEFAULT 0,
            balloon_bundle_id TEXT,
            item_type INTEGER DEFAULT 0
         );
         CREATE TABLE chat_message_join (
            chat_id INTEGER,
            message_id INTEGER,
            message_date INTEGER
         );
         CREATE TABLE chat_handle_join (
            chat_id INTEGER,
            handle_id INTEGER
         );",
    )
    .expect("create schema");
}

/// Two conversations: a 1:1 chat and a named group.
fn seed(conn: &Connection) {
    schema(conn);

    conn.execute_batch(
        "INSERT INTO handle (ROWID, id, service) VALUES
            (1, '+15551234567', 'iMessage'),
            (2, 'friend@example.com', 'iMessage'),
            (3, '+15559876543', 'iMessage');

         INSERT INTO chat (ROWID, guid, chat_identifier, display_name, style) VALUES
            (1, 'iMessage;-;+15551234567', '+15551234567', NULL, 45),
            (2, 'iMessage;+;chat999', 'chat999', 'Weekend Plans', 43);

         INSERT INTO chat_handle_join (chat_id, handle_id) VALUES
            (1, 1),
            (2, 1), (2, 2), (2, 3);",
    )
    .expect("seed handles and chats");

    // Chat 1 — 1:1. Mixes the `text` column and `attributedBody`, and mixes
    // second- and nanosecond-encoded dates, exactly as a real database does.
    insert_message(
        conn,
        1,
        1,
        "msg-1",
        Some("Hey, are you around?"),
        None,
        0,
        1,
        700_000_000,
    );
    insert_message(
        conn,
        2,
        1,
        "msg-2",
        None,
        Some(attributed_body("Yep, what's up?")),
        1,
        0,
        700_000_060_000_000_000,
    );
    insert_message(
        conn,
        3,
        1,
        "msg-3",
        None,
        Some(attributed_body("Lunch at 1? 🍜")),
        0,
        1,
        700_000_120_000_000_000,
    );

    // Chat 2 — named group, and the most recent activity overall.
    insert_message(
        conn,
        4,
        2,
        "msg-4",
        Some("Trail or beach?"),
        None,
        0,
        3,
        800_000_000,
    );
    insert_message(
        conn,
        5,
        2,
        "msg-5",
        Some("Beach, obviously"),
        None,
        1,
        0,
        800_000_060,
    );

    // An attachment-only message: no text, no attributedBody. Must not crash
    // and must not be mistaken for a decode failure.
    conn.execute(
        "INSERT INTO message
            (ROWID, guid, text, attributedBody, date, is_from_me, handle_id, cache_has_attachments)
         VALUES (6, 'msg-6', NULL, NULL, 800000120, 0, 2, 1)",
        [],
    )
    .expect("insert attachment message");
    conn.execute(
        "INSERT INTO chat_message_join (chat_id, message_id, message_date) VALUES (2, 6, 800000120)",
        [],
    )
    .expect("join attachment message");
}

#[allow(clippy::too_many_arguments)]
fn insert_message(
    conn: &Connection,
    row_id: i64,
    chat_id: i64,
    guid: &str,
    text: Option<&str>,
    attributed: Option<Vec<u8>>,
    is_from_me: i64,
    handle_id: i64,
    date: i64,
) {
    conn.execute(
        "INSERT INTO message
            (ROWID, guid, text, attributedBody, date, is_from_me, handle_id, service)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'iMessage')",
        rusqlite::params![row_id, guid, text, attributed, date, is_from_me, handle_id],
    )
    .expect("insert message");

    conn.execute(
        "INSERT INTO chat_message_join (chat_id, message_id, message_date) VALUES (?1, ?2, ?3)",
        rusqlite::params![chat_id, row_id, date],
    )
    .expect("join message");
}

/// The AddressBook is a separate database; these tests exercise chat.db alone
/// unless a case is specifically about name resolution.
fn names() -> Names {
    Names::new()
}

fn fixture() -> Connection {
    let conn = Connection::open_in_memory().expect("open in-memory db");
    seed(&conn);
    conn
}

#[test]
fn lists_conversations_most_recent_first() {
    let conn = fixture();
    let conversations = list_conversations(&conn, 50, &names()).expect("list conversations");

    assert_eq!(conversations.len(), 2);

    // Chat 2's latest message (800000120s) is newer than chat 1's
    // (700000120s expressed in nanoseconds).
    assert_eq!(conversations[0].chat_id, 2);
    assert_eq!(conversations[1].chat_id, 1);
}

#[test]
fn resolves_group_and_direct_conversation_labels() {
    let conn = fixture();
    let conversations = list_conversations(&conn, 50, &names()).expect("list conversations");

    let group = &conversations[0];
    assert_eq!(group.display_name, "Weekend Plans");
    assert!(group.is_group);
    assert_eq!(group.participants.len(), 3);

    // No display_name, single participant -> formatted handle.
    let direct = &conversations[1];
    assert_eq!(direct.display_name, "(555) 123-4567");
    assert!(!direct.is_group);
}

#[test]
fn conversation_preview_decodes_attributed_body() {
    let conn = fixture();
    let conversations = list_conversations(&conn, 50, &names()).expect("list conversations");

    let direct = conversations.iter().find(|c| c.chat_id == 1).unwrap();
    assert_eq!(
        direct.last_message_preview.as_deref(),
        Some("Lunch at 1? 🍜")
    );
    assert!(!direct.last_message_from_me);
    assert_eq!(direct.message_count, 3);
}

#[test]
fn conversation_preview_is_none_for_attachment_only_message() {
    let conn = fixture();
    let conversations = list_conversations(&conn, 50, &names()).expect("list conversations");

    let group = conversations.iter().find(|c| c.chat_id == 2).unwrap();
    assert_eq!(group.last_message_preview, None);
}

#[test]
fn lists_messages_oldest_first_with_decoded_bodies() {
    let conn = fixture();
    let messages = list_messages(&conn, 1, 100, 0, &names()).expect("list messages");

    let bodies: Vec<_> = messages.iter().map(|m| m.text.as_deref()).collect();
    assert_eq!(
        bodies,
        vec![
            Some("Hey, are you around?"),
            Some("Yep, what's up?"),
            Some("Lunch at 1? 🍜"),
        ]
    );
}

#[test]
fn mixed_date_encodings_produce_a_monotonic_timeline() {
    let conn = fixture();
    let messages = list_messages(&conn, 1, 100, 0, &names()).expect("list messages");

    // Seconds and nanoseconds are stored in the same table; both must land on
    // the same Unix-millisecond scale, 60s apart.
    assert_eq!(
        messages[0].delivered_at,
        700_000_000_000 + APPLE_EPOCH_OFFSET_MS
    );
    assert_eq!(
        messages[1].delivered_at,
        700_000_060_000 + APPLE_EPOCH_OFFSET_MS
    );
    assert!(messages[0].delivered_at < messages[1].delivered_at);
    assert_eq!(messages[1].delivered_at - messages[0].delivered_at, 60_000);
}

#[test]
fn attributes_sender_and_direction() {
    let conn = fixture();
    let messages = list_messages(&conn, 1, 100, 0, &names()).expect("list messages");

    assert!(!messages[0].is_from_me);
    assert_eq!(messages[0].sender, "(555) 123-4567");
    assert_eq!(messages[0].sender_handle.as_deref(), Some("+15551234567"));

    assert!(messages[1].is_from_me);
    assert_eq!(messages[1].sender, "You");
}

#[test]
fn flags_attachments_without_text() {
    let conn = fixture();
    let messages = list_messages(&conn, 2, 100, 0, &names()).expect("list messages");

    let attachment = messages.last().unwrap();
    assert_eq!(attachment.text, None);
    assert!(attachment.has_attachments);
    assert!(!attachment.is_app_message);
}

#[test]
fn paging_walks_backwards_through_history() {
    let conn = fixture();

    // Newest page first, then step further into the past.
    let newest = list_messages(&conn, 1, 2, 0, &names()).expect("newest page");
    let older = list_messages(&conn, 1, 2, 2, &names()).expect("older page");

    assert_eq!(
        newest.iter().map(|m| m.row_id).collect::<Vec<_>>(),
        vec![2, 3]
    );
    assert_eq!(older.iter().map(|m| m.row_id).collect::<Vec<_>>(), vec![1]);

    // Pages must not overlap.
    assert!(older[0].delivered_at < newest[0].delivered_at);
}

#[test]
fn respects_conversation_limit() {
    let conn = fixture();
    assert_eq!(
        list_conversations(&conn, 1, &names())
            .expect("limited")
            .len(),
        1
    );
}

#[test]
fn empty_database_is_not_an_error() {
    let conn = Connection::open_in_memory().expect("open");
    schema(&conn);

    assert!(list_conversations(&conn, 50, &names())
        .expect("list")
        .is_empty());
    assert!(list_messages(&conn, 1, 100, 0, &names())
        .expect("list")
        .is_empty());
}

#[test]
fn resolves_addressbook_names_for_conversations_and_senders() {
    let conn = fixture();
    let names = Names::from([("+15551234567".to_string(), "Ada Lovelace".to_string())]);

    let conversations = list_conversations(&conn, 50, &names).expect("list conversations");
    let direct = conversations.iter().find(|c| c.chat_id == 1).unwrap();
    assert_eq!(direct.display_name, "Ada Lovelace");
    // The handle stays visible so the source of the messages is unambiguous.
    assert_eq!(direct.handle_label, "(555) 123-4567");

    let messages = list_messages(&conn, 1, 100, 0, &names).expect("list messages");
    assert_eq!(messages[0].sender, "Ada Lovelace");
    assert_eq!(messages[1].sender, "You");
}
