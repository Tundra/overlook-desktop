//! The subset of the real `chat.db` schema that the sync reads touch, shared by
//! the integration tests that build a synthetic database.

use rusqlite::Connection;

pub fn empty_chat_db() -> Connection {
    let conn = Connection::open_in_memory().expect("open in-memory db");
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
            group_id TEXT,
            original_group_id TEXT,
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
            associated_message_type INTEGER DEFAULT 0
         );
         CREATE TABLE chat_message_join (
            chat_id INTEGER,
            message_id INTEGER,
            message_date INTEGER
         );
         CREATE TABLE chat_handle_join (
            chat_id INTEGER,
            handle_id INTEGER
         );
         CREATE TABLE attachment (
            ROWID INTEGER PRIMARY KEY AUTOINCREMENT,
            mime_type TEXT,
            uti TEXT,
            transfer_name TEXT
         );
         CREATE TABLE message_attachment_join (
            message_id INTEGER,
            attachment_id INTEGER
         );",
    )
    .expect("create schema");
    conn
}
