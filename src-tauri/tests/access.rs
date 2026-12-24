//! Tests for the on-disk open path: read-only enforcement, status reporting,
//! and path resolution. The query tests use in-memory connections and so never
//! exercise these.

use std::path::Path;

use crm_desktop_lib::addressbook::Names;
use crm_desktop_lib::chatdb::{self, queries};
use rusqlite::Connection;

fn write_fixture(path: &Path) {
    let conn = Connection::open(path).expect("create fixture");
    conn.execute_batch(
        "CREATE TABLE handle (ROWID INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT, service TEXT);
         CREATE TABLE chat (ROWID INTEGER PRIMARY KEY AUTOINCREMENT, guid TEXT,
                            chat_identifier TEXT, display_name TEXT, style INTEGER,
                            room_name TEXT);
         CREATE TABLE message (ROWID INTEGER PRIMARY KEY AUTOINCREMENT, guid TEXT,
                               text TEXT, attributedBody BLOB, date INTEGER,
                               is_from_me INTEGER DEFAULT 0, handle_id INTEGER DEFAULT 0,
                               service TEXT, cache_has_attachments INTEGER DEFAULT 0,
                               balloon_bundle_id TEXT, item_type INTEGER DEFAULT 0);
         CREATE TABLE chat_message_join (chat_id INTEGER, message_id INTEGER, message_date INTEGER);
         CREATE TABLE chat_handle_join (chat_id INTEGER, handle_id INTEGER);

         INSERT INTO handle (ROWID, id) VALUES (1, '+15551234567');
         INSERT INTO chat (ROWID, guid, chat_identifier) VALUES (1, 'g', '+15551234567');
         INSERT INTO chat_handle_join VALUES (1, 1);
         INSERT INTO message (ROWID, guid, text, date, is_from_me, handle_id)
            VALUES (1, 'm1', 'hello', 700000000, 0, 1);
         INSERT INTO chat_message_join VALUES (1, 1, 700000000);",
    )
    .expect("seed fixture");
}

#[test]
fn opens_an_existing_database() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("chat.db");
    write_fixture(&path);

    let conn = chatdb::open(&path).expect("open");
    let conversations = queries::list_conversations(&conn, 10, &Names::new()).expect("list");
    assert_eq!(conversations.len(), 1);
}

/// The whole point of the read-only open: a bug must not be able to damage the
/// user's live message store.
#[test]
fn refuses_writes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("chat.db");
    write_fixture(&path);

    let conn = chatdb::open(&path).expect("open");
    let result = conn.execute("DELETE FROM message", []);

    assert!(result.is_err(), "read-only connection accepted a write");
}

#[test]
fn missing_database_reports_not_found() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("absent.db");

    let err = chatdb::open(&path).expect_err("should fail");
    assert!(
        matches!(err, chatdb::ChatDbError::NotFound(_)),
        "unexpected error: {err}"
    );
}

#[test]
fn status_reports_counts_for_a_readable_database() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("chat.db");
    write_fixture(&path);

    let status = queries::status(&path);
    assert!(status.accessible);
    assert_eq!(status.message_count, 1);
    assert_eq!(status.chat_count, 1);
    assert!(status.error.is_none());
}

/// `status` must never panic — the UI renders whatever it returns.
#[test]
fn status_reports_error_instead_of_failing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("absent.db");

    let status = queries::status(&path);
    assert!(!status.accessible);
    assert_eq!(status.message_count, 0);
    assert!(status.error.is_some());
}

#[test]
fn status_reports_error_for_a_non_database_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("chat.db");
    std::fs::write(&path, b"this is definitely not sqlite").expect("write");

    let status = queries::status(&path);
    assert!(!status.accessible);
    assert!(status.error.is_some());
}

#[test]
fn path_resolution_prefers_the_env_override() {
    // Serialized implicitly: this is the only test touching this variable.
    std::env::set_var(chatdb::DB_PATH_ENV, "/tmp/custom-chat.db");
    assert_eq!(
        chatdb::resolve_db_path(),
        std::path::PathBuf::from("/tmp/custom-chat.db")
    );

    // Blank values fall through to the default rather than resolving to "".
    std::env::set_var(chatdb::DB_PATH_ENV, "   ");
    assert!(chatdb::resolve_db_path().ends_with("Library/Messages/chat.db"));

    std::env::remove_var(chatdb::DB_PATH_ENV);
    assert!(chatdb::resolve_db_path().ends_with("Library/Messages/chat.db"));
}
