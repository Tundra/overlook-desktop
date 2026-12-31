//! Local store ingest and queries, against a synthetic `chat.db`
//! (same rationale as `tests/queries.rs`).

use std::path::{Path, PathBuf};

use overlook_lib::addressbook::Names;
use overlook_lib::chatdb::time::iso_from_unix_ms;
use overlook_lib::store::query::{
    self, Attachment, Chat, DirectoryQuery, GrepQuery, GrepResult, Message, Participant, TimeRange,
};
use overlook_lib::store::{chunk, feed, IngestOutcome, Store, StoreError};
use rusqlite::Connection;
use tempfile::TempDir;

mod common;
mod legacy;
mod raw;

/// Apple seconds of the fixture's first message.
const T0: i64 = 700_000_000;

const ADA_DIRECT: &str = "iMessage;-;+15551234567";
const ADA_SMS: &str = "SMS;-;5551234567";
const WEEKEND: &str = "iMessage;+;chat999";
const BET: &str = "iMessage;+;chat555";
const BOOK_CLUB: &str = "iMessage;+;chat777";
const BOB: &str = "iMessage;-;bob@example.com";

fn unix_ms(offset_secs: i64) -> i64 {
    (T0 + offset_secs + 978_307_200) * 1000
}

/// Two direct chats for one person, a two-segment group, an unrelated group
/// and an email chat. Message 6 has neither text nor attachment.
fn chat_db() -> Connection {
    let conn = common::empty_chat_db();
    conn.execute_batch(&format!(
        "INSERT INTO handle (ROWID, id) VALUES
            (1, '+15551234567'),
            (2, '+15559876543'),
            (3, 'bob@example.com'),
            (4, '5551234567');

         INSERT INTO chat (ROWID, guid, chat_identifier, display_name, style, group_id, original_group_id) VALUES
            (1, '{ADA_DIRECT}', '+15551234567', NULL, 45, NULL, NULL),
            (2, '{ADA_SMS}', '5551234567', NULL, 45, NULL, NULL),
            (3, '{WEEKEND}', 'chat999', 'Weekend Plans', 43, 'B-EPOCH', 'A-ORIGIN'),
            (4, '{BET}', 'chat555', 'Bet', 43, 'C-EPOCH', 'B-EPOCH'),
            (5, '{BOOK_CLUB}', 'chat777', 'Book Club', 43, 'Z-EPOCH', 'Y-ORIGIN'),
            (6, '{BOB}', 'bob@example.com', NULL, 45, NULL, NULL);

         INSERT INTO chat_handle_join (chat_id, handle_id) VALUES
            (1, 1), (2, 4), (3, 1), (3, 2), (4, 1), (5, 3), (5, 2), (6, 3);

         INSERT INTO message (ROWID, guid, text, date, is_from_me, handle_id) VALUES
            (1, 'm1', 'hey there', {T0}, 0, 1),
            (2, 'm2', 'Dinner at Giovanni''s on Friday?', {T0} + 60, 1, 1),
            (3, 'm3', 'trail or beach?', {T0} + 120, 0, 2),
            (4, 'm4', 'here you go: \u{FFFC}', {T0} + 180, 1, 0),
            (5, 'm5', NULL, {T0} + 240, 0, 1),
            (6, 'm6', NULL, {T0} + 300, 0, 1),
            (7, 'm7', 'Save 100% on a_b \"deals\"', {T0} + 360, 0, 3),
            (8, 'm8', 'old sms', {T0} - 86400, 0, 4),
            (9, 'm9', 'Chapter five was UNBELIEVABLE', {T0} + 420, 0, 3),
            (10, 'm10', 'ok', {T0} + 480, 0, 2);

         INSERT INTO chat_message_join (chat_id, message_id, message_date) VALUES
            (1, 1, {T0}), (1, 2, {T0} + 60), (3, 3, {T0} + 120), (3, 4, {T0} + 180),
            (4, 5, {T0} + 240), (1, 6, {T0} + 300), (6, 7, {T0} + 360), (2, 8, {T0} - 86400),
            (5, 9, {T0} + 420), (5, 10, {T0} + 480);

         INSERT INTO attachment (ROWID, mime_type, uti, transfer_name) VALUES
            (1, 'image/heic', 'public.heic', 'IMG_1234.heic'),
            (2, 'video/quicktime', 'com.apple.quicktime-movie', 'IMG_5678.mov');
         INSERT INTO message_attachment_join (message_id, attachment_id) VALUES (4, 1), (5, 2);
         UPDATE message SET cache_has_attachments = 1 WHERE ROWID IN (4, 5);"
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

struct Fixture {
    chat_db: Connection,
    store: Store,
    _dir: TempDir,
}

impl Fixture {
    fn ingest(&self, names: &Names) -> IngestOutcome {
        self.store.ingest(&self.chat_db, names).expect("ingest")
    }

    fn directory(&self, query: DirectoryQuery<'_>) -> (Vec<String>, i64) {
        let page = self
            .store
            .read(|conn| query::directory_list(conn, &query))
            .expect("directory");
        (guids(&page.chats), page.total)
    }

    fn chat(&self, guid: &str) -> Chat {
        let only = [guid.to_string()];
        self.store
            .read(|conn| {
                query::directory_list(
                    conn,
                    &DirectoryQuery {
                        chat_guids: Some(&only),
                        limit: 10,
                        ..Default::default()
                    },
                )
            })
            .expect("directory")
            .chats
            .pop()
            .expect("chat in directory")
    }

    fn range(&self, chats: &[&str], range: TimeRange, limit: u32) -> Vec<Message> {
        let chats: Vec<String> = chats.iter().map(ToString::to_string).collect();
        self.store
            .read(|conn| query::messages_range(conn, &chats, range, limit))
            .expect("range")
    }

    fn grep(&self, query: &str) -> Vec<String> {
        ids(&self
            .grep_with(query, None, TimeRange::default(), 20)
            .matches)
    }

    fn grep_with(
        &self,
        query: &str,
        chats: Option<&[&str]>,
        range: TimeRange,
        limit: u32,
    ) -> GrepResult {
        let chats: Option<Vec<String>> =
            chats.map(|list| list.iter().map(ToString::to_string).collect());
        self.store
            .read(|conn| {
                query::grep(
                    conn,
                    &GrepQuery {
                        query,
                        chat_guids: chats.as_deref(),
                        range,
                        limit,
                    },
                )
            })
            .expect("grep")
    }

    fn stats(&self, chats: &[&str]) -> Vec<Chat> {
        self.store
            .read(|conn| query::stats(conn, &guids_of(chats)))
            .expect("stats")
    }

    fn message_count(&self) -> i64 {
        self.store.read(query::counts).expect("counts").messages
    }
}

fn empty() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    Fixture {
        chat_db: chat_db(),
        store: Store::open(dir.path().join("overlook.db")).expect("open store"),
        _dir: dir,
    }
}

fn ingested() -> Fixture {
    let fixture = empty();
    fixture.ingest(&names());
    fixture
}

fn guids(chats: &[Chat]) -> Vec<String> {
    chats.iter().map(|chat| chat.chat_guid.clone()).collect()
}

fn ids(messages: &[Message]) -> Vec<String> {
    messages.iter().map(|message| message.id.clone()).collect()
}

#[test]
fn first_ingest_takes_the_whole_history_and_a_rerun_changes_nothing() {
    let fixture = empty();

    let first = fixture.ingest(&names());
    assert_eq!(first.messages_added, 9, "message 6 has nothing to store");
    assert_eq!(first.chats_changed, 6);
    assert!(first.changed());

    let counts = fixture.store.read(query::counts).expect("counts");
    assert_eq!((counts.chats, counts.messages), (6, 9));

    let second = fixture.ingest(&names());
    assert_eq!(second, IngestOutcome::default());
    assert!(!second.changed());
}

#[test]
fn ingest_picks_up_only_what_is_new() {
    let fixture = ingested();
    fixture
        .chat_db
        .execute_batch(&format!(
            "INSERT INTO message (ROWID, guid, text, date, is_from_me, handle_id)
                VALUES (11, 'm11', 'running late', {T0} + 600, 0, 1);
             INSERT INTO chat_message_join (chat_id, message_id, message_date)
                VALUES (1, 11, {T0} + 600);"
        ))
        .unwrap();

    let outcome = fixture.ingest(&names());
    assert_eq!(outcome.messages_added, 1);
    assert_eq!(outcome.chats_changed, 1);
    assert_eq!(fixture.grep("running"), ["m11"]);

    let chat = fixture.chat(ADA_DIRECT);
    assert_eq!(chat.message_count, 4);
    assert_eq!(chat.last_preview.as_deref(), Some("running late"));
    assert_eq!(chat.last_message_at, iso_from_unix_ms(unix_ms(600)));
}

#[test]
fn attachment_only_messages_are_stored_without_a_body() {
    let fixture = ingested();
    let messages = fixture.range(&[BET], TimeRange::default(), 50);

    assert_eq!(ids(&messages), ["m5"]);
    assert_eq!(messages[0].body, None);
    assert_eq!(
        messages[0].attachments[0].mime_type.as_deref(),
        Some("video/quicktime")
    );

    let chat = fixture.chat(BET);
    assert_eq!(chat.last_preview, None);
    assert_eq!(
        chat.last_attachments[0].name.as_deref(),
        Some("IMG_5678.mov")
    );
    assert_eq!(chat.last_from_me, Some(false));
}

#[test]
fn directory_refresh_reports_renames_and_contact_changes() {
    let fixture = ingested();

    fixture
        .chat_db
        .execute(
            "UPDATE chat SET display_name = 'Weeknight Plans' WHERE ROWID = 3",
            [],
        )
        .unwrap();
    let renamed = fixture.ingest(&names());
    assert_eq!((renamed.messages_added, renamed.chats_changed), (0, 1));
    assert!(renamed.changed());
    assert_eq!(
        fixture.chat(WEEKEND).display_name.as_deref(),
        Some("Weeknight Plans")
    );

    let mut updated = names();
    updated.insert("+15551234567".into(), "Ada King".into());
    let recontacted = fixture.ingest(&updated);
    assert_eq!(
        recontacted.chats_changed, 4,
        "both direct chats and both groups she is in"
    );
    assert_eq!(
        fixture.chat(ADA_SMS).contact_name.as_deref(),
        Some("Ada King")
    );
    let sender = &fixture.range(&[ADA_DIRECT], TimeRange::default(), 50)[0];
    assert_eq!(sender.sender_name.as_deref(), Some("Ada King"));
}

#[test]
fn a_chat_deleted_from_messages_leaves_the_store_and_its_indexes() {
    let fixture = ingested();
    assert_eq!(fixture.grep("deals"), ["m7"]);

    fixture
        .chat_db
        .execute("DELETE FROM chat_message_join WHERE chat_id = 6", [])
        .unwrap();
    let outcome = fixture.ingest(&names());

    assert_eq!(outcome.chats_changed, 1);
    assert_eq!(fixture.message_count(), 8);
    assert_eq!(fixture.grep("deals"), Vec::<String>::new());
    assert_eq!(fixture.grep("0%"), Vec::<String>::new());
    raw::open(&fixture.store)
        .execute_batch(include_str!("../src/store/text_index_check.sql"))
        .expect("text indexes");
    let (chats, total) = fixture.directory(DirectoryQuery {
        limit: 200,
        ..Default::default()
    });
    assert_eq!(total, 5);
    assert!(!chats.contains(&BOB.to_string()));
}

#[test]
fn a_replaced_chat_db_rebuilds_the_messages() {
    let mut fixture = ingested();

    fixture.chat_db = common::empty_chat_db();
    fixture
        .chat_db
        .execute_batch(&format!(
            "INSERT INTO handle (ROWID, id) VALUES (1, '+15551234567');
             INSERT INTO chat (ROWID, guid, chat_identifier, style)
                VALUES (1, '{ADA_DIRECT}', '+15551234567', 45);
             INSERT INTO chat_handle_join (chat_id, handle_id) VALUES (1, 1);
             INSERT INTO message (ROWID, guid, text, date, is_from_me, handle_id)
                VALUES (1, 'fresh-1', 'new phone who dis', {T0}, 0, 1);
             INSERT INTO chat_message_join (chat_id, message_id, message_date) VALUES (1, 1, {T0});"
        ))
        .unwrap();

    let outcome = fixture.ingest(&names());
    assert!(outcome.rebuilt);
    assert_eq!(outcome.messages_added, 1);
    let counts = fixture.store.read(query::counts).expect("counts");
    assert_eq!((counts.chats, counts.messages), (1, 1));
    assert_eq!(fixture.grep("Giovanni"), Vec::<String>::new());
    assert_eq!(fixture.grep("phone"), ["fresh-1"]);
}

#[test]
fn deleting_the_newest_message_does_not_rebuild() {
    let fixture = ingested();
    fixture
        .chat_db
        .execute_batch(
            "DELETE FROM chat_message_join WHERE message_id = 10;
             DELETE FROM message WHERE ROWID = 10;",
        )
        .unwrap();

    let outcome = fixture.ingest(&names());
    assert!(!outcome.rebuilt);
    assert_eq!((outcome.messages_added, outcome.chats_changed), (0, 1));
    assert_eq!(fixture.chat(BOOK_CLUB).message_count, 1);
    assert_eq!(fixture.message_count(), 9, "deletions are not picked up");
}

#[test]
fn a_store_too_old_to_upgrade_or_a_corrupt_file_is_rebuilt() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("overlook.db");
    let chat_db = chat_db();

    let store = Store::open(&path).unwrap();
    store.ingest(&chat_db, &names()).unwrap();
    drop(store);

    let old = Connection::open(&path).unwrap();
    old.execute_batch(
        "DROP TABLE __diesel_schema_migrations;
         CREATE TABLE meta (key TEXT PRIMARY KEY, value) WITHOUT ROWID;
         INSERT INTO meta VALUES ('schema_version', 2);",
    )
    .unwrap();
    drop(old);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.read(query::counts).unwrap().messages, 0);
    assert_eq!(store.ingest(&chat_db, &names()).unwrap().messages_added, 9);
    drop(store);

    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
    std::fs::write(&path, b"this is not a sqlite database, not even close").unwrap();
    let store = Store::open(&path).unwrap();
    assert_eq!(store.ingest(&chat_db, &names()).unwrap().messages_added, 9);
}

fn chunk_keys(store: &Store) -> Vec<String> {
    raw::open(store)
        .prepare("SELECT chunk_key FROM embedding_chunk ORDER BY chunk_key")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// Rebuilding would embed every message again.
#[test]
fn a_store_from_before_migrations_is_upgraded_in_place() {
    let fixture = ingested();
    raw::open(&fixture.store)
        .execute(
            "UPDATE embedding_chunk SET model = 'm', embedding = x'0000803f'",
            [],
        )
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("overlook.db");
    legacy::write_version_3(&fixture.store, &path);

    let store = Store::open(&path).unwrap();
    let counts = store.read(query::counts).unwrap();
    assert_eq!((counts.chats, counts.messages), (6, 9));
    assert!(counts.chunks > 0);
    assert_eq!(counts.embedded, counts.chunks, "embeddings survive");
    assert_eq!(
        chunk_keys(&store),
        chunk_keys(&fixture.store),
        "keys are what a fresh build gives"
    );
    let everything = |store: &Store| {
        let page = DirectoryQuery {
            limit: 100,
            ..Default::default()
        };
        store
            .read(|conn| query::directory_list(conn, &page))
            .unwrap()
    };
    assert_eq!(everything(&store), everything(&fixture.store));
    assert_eq!(
        store.ingest(&fixture.chat_db, &names()).unwrap(),
        IngestOutcome::default(),
        "nothing is read or written again"
    );
    let head = store
        .read(|conn| feed::head(conn, "imessage.stats"))
        .unwrap();
    assert_eq!((head.epoch.len(), head.head), (32, 0));
}

/// The migration cannot normalize such a number, so the first ingest does.
#[test]
fn a_group_member_with_a_formatted_number_is_corrected_once_after_the_upgrade() {
    let fixture = empty();
    fixture
        .chat_db
        .execute_batch("UPDATE handle SET id = '(555) 987-6543' WHERE ROWID = 2;")
        .unwrap();
    fixture.ingest(&names());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("overlook.db");
    legacy::write_version_3(&fixture.store, &path);

    let store = Store::open(&path).unwrap();
    let outcome = store.ingest(&fixture.chat_db, &names()).unwrap();
    assert_eq!((outcome.messages_added, outcome.rebuilt), (0, false));
    assert_eq!(outcome.chats_changed, 2, "the two groups with that member");
    assert_eq!(
        store.ingest(&fixture.chat_db, &names()).unwrap(),
        IngestOutcome::default()
    );
}

#[test]
fn an_ingest_with_nothing_new_does_not_wait_for_another_writer() {
    let fixture = ingested();
    let indexer = raw::open(&fixture.store);
    indexer.execute_batch("BEGIN IMMEDIATE;").unwrap();
    assert_eq!(fixture.ingest(&names()), IngestOutcome::default());
    indexer.execute_batch("ROLLBACK;").unwrap();
}

#[test]
fn a_chat_that_changes_its_row_number_keeps_its_messages_and_vectors() {
    let fixture = ingested();
    let pending = fixture
        .store
        .read(|conn| chunk::pending(conn, "m", 100))
        .unwrap();
    let vectors: Vec<_> = pending.iter().map(|c| (c.id, vec![1.0])).collect();
    fixture
        .store
        .write(|conn| chunk::save_embeddings(conn, "m", &vectors))
        .unwrap();
    fixture
        .chat_db
        .execute_batch(
            "UPDATE chat SET ROWID = 60 WHERE ROWID = 6;
             UPDATE chat_message_join SET chat_id = 60 WHERE chat_id = 6;
             UPDATE chat_handle_join SET chat_id = 60 WHERE chat_id = 6;",
        )
        .unwrap();
    assert_eq!(fixture.ingest(&names()), IngestOutcome::default());
    let counts = fixture.store.read(query::counts).unwrap();
    assert_eq!((counts.messages, counts.embedded), (9, counts.chunks));
}

fn everything(fixture: &Fixture) -> (Vec<Chat>, Vec<Message>) {
    let chats = fixture.store.read(query::all_chats).unwrap();
    let guids = guids(&chats);
    let guids: Vec<&str> = guids.iter().map(String::as_str).collect();
    let messages = fixture.range(&guids, TimeRange::default(), 100);
    (chats, messages)
}

#[test]
fn a_chat_that_changes_its_guid_keeps_its_history() {
    let rename = "UPDATE chat SET guid = 'any;-;+15551234567' WHERE ROWID = 1;";
    let new_message = format!(
        "INSERT INTO chat (ROWID, guid, chat_identifier, style) VALUES (7, 'new', '72645', 45);
         INSERT INTO message (ROWID, guid, text, date, handle_id)
            VALUES (11, 'm11', 'your code', {T0} + 900, 1);
         INSERT INTO chat_message_join VALUES (7, 11, {T0} + 900);"
    );
    for changes in [rename.to_owned(), format!("{rename}{new_message}")] {
        let renamed = ingested();
        renamed.chat_db.execute_batch(&changes).unwrap();
        renamed.ingest(&names());

        let fresh = empty();
        fresh.chat_db.execute_batch(&changes).unwrap();
        fresh.ingest(&names());
        let (chats, messages) = everything(&renamed);
        let (mut expected, expected_messages) = everything(&fresh);
        let by_guid = |a: &Chat, b: &Chat| a.chat_guid.cmp(&b.chat_guid);
        let mut chats = chats;
        chats.sort_by(by_guid);
        expected.sort_by(by_guid);
        assert_eq!(chats, expected);
        assert_eq!(messages, expected_messages);
        assert_eq!(chunk_keys(&renamed.store), chunk_keys(&fresh.store));
        assert_eq!(renamed.ingest(&names()), IngestOutcome::default());
    }
}

/// Messages keeps the rows of a deleted chat for a while, outside any chat.
#[test]
fn a_deleted_chat_does_not_start_the_reading_over() {
    let fixture = ingested();
    fixture
        .chat_db
        .execute_batch("DELETE FROM chat_message_join WHERE chat_id = 6;")
        .unwrap();
    fixture.ingest(&names());
    let cursor: i64 = raw::open(&fixture.store)
        .query_row(
            "SELECT cursor ->> 'messageRowId' FROM source_stream",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(cursor, 10);
}

/// As an old app left it when it was quit during its first read.
#[test]
fn messages_an_old_store_has_no_chat_for_come_back_after_the_upgrade() {
    let fixture = ingested();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("overlook.db");
    legacy::write_version_3(&fixture.store, &path);
    Connection::open(&path)
        .unwrap()
        .execute_batch("DELETE FROM chat WHERE id > 1; DELETE FROM chunk;")
        .unwrap();

    let store = Store::open(&path).unwrap();
    assert!(store.read(query::message_count).unwrap() < 9);
    store.ingest(&fixture.chat_db, &names()).unwrap();
    assert_eq!(store.read(query::message_count).unwrap(), 9);
    let upgraded = Fixture { store, ..fixture };
    let fresh = ingested();
    assert_eq!(everything(&upgraded).1, everything(&fresh).1);
}

#[test]
fn a_message_in_two_chats_is_stored_once() {
    let fixture = empty();
    fixture
        .chat_db
        .execute_batch("INSERT INTO chat_message_join VALUES (2, 1, 800000000);")
        .unwrap();
    assert_eq!(fixture.ingest(&names()).messages_added, 9);
    assert_eq!(fixture.message_count(), 9);
}

#[test]
fn chunk_changes_move_the_revision_and_manifests_report_vectors() {
    let fixture = ingested();
    let store = &fixture.store;
    let start = store.read(chunk::revision).unwrap();
    assert!(start > 0, "inserting chunks moved it");

    let manifests = store.read(|conn| chunk::manifests(conn, "m")).unwrap();
    let ada = &manifests[ADA_DIRECT];
    assert!(ada.iter().all(|entry| !entry.embedded));
    assert_eq!(
        store
            .read(|conn| chunk::manifest(conn, ADA_DIRECT, "m"))
            .unwrap(),
        *ada
    );
    assert_eq!(
        store.read(chunk::revision).unwrap(),
        start,
        "reads change nothing"
    );

    let id: i64 = raw::open(store)
        .query_row(
            "SELECT chunk.id FROM embedding_chunk chunk
               JOIN conversation ON conversation.id = source_id
              WHERE external_conversation_id = ?1",
            [ADA_DIRECT],
            |r| r.get(0),
        )
        .unwrap();
    store
        .write(|conn| chunk::save_embeddings(conn, "m", &[(id, vec![0.6, 0.8])]))
        .unwrap();
    let moved = store.read(chunk::revision).unwrap();
    assert!(moved > start);

    let embedded = store
        .read(|conn| chunk::manifest(conn, ADA_DIRECT, "m"))
        .unwrap();
    assert!(embedded.iter().all(|entry| entry.embedded));
    let other_model = store
        .read(|conn| chunk::manifest(conn, ADA_DIRECT, "other"))
        .unwrap();
    assert!(other_model.iter().all(|entry| !entry.embedded));

    let keys: Vec<String> = embedded.iter().map(|entry| entry.key.clone()).collect();
    let chunks = store
        .read(|conn| chunk::keyed_chunks(conn, ADA_DIRECT, &keys, "m"))
        .unwrap();
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].first_message_guid, "m1");
    assert_eq!(chunks[0].last_message_guid, "m2");
    assert_eq!(chunks[0].embedding, Some(vec![0.6, 0.8]));
    let text_only = store
        .read(|conn| chunk::keyed_chunks(conn, ADA_DIRECT, &keys, "other"))
        .unwrap();
    assert_eq!(text_only[0].embedding, None);
    let gone = store
        .read(|conn| chunk::keyed_chunks(conn, ADA_DIRECT, &["gone".into()], "m"))
        .unwrap();
    assert_eq!(gone.len(), 0);

    store
        .write(|conn| chunk::save_embeddings(conn, "m", &[(id, Vec::new())]))
        .unwrap();
    let failed = store
        .read(|conn| chunk::manifest(conn, ADA_DIRECT, "m"))
        .unwrap();
    assert!(
        failed.iter().all(|entry| !entry.embedded),
        "a failed chunk has no vector"
    );
}

#[test]
fn a_store_reopened_at_the_same_version_keeps_its_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("overlook.db");
    let chat_db = chat_db();

    Store::open(&path)
        .unwrap()
        .ingest(&chat_db, &names())
        .unwrap();

    let store = Store::new(&path);
    assert_eq!(store.read(query::counts).unwrap().messages, 9);
    assert_eq!(
        store.ingest(&chat_db, &names()).unwrap(),
        IngestOutcome::default()
    );
}

#[test]
fn a_store_from_a_newer_app_is_refused_and_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("overlook.db");
    let store = Store::open(&path).unwrap();
    store.ingest(&chat_db(), &names()).unwrap();
    drop(store);
    // Left in the write-ahead log, as a crash would: opening for writing would move it to the file.
    let newer = Connection::open(&path).unwrap();
    newer
        .execute_batch(
            "PRAGMA wal_checkpoint(TRUNCATE);
             INSERT INTO __diesel_schema_migrations (version) VALUES ('99990101000000');",
        )
        .unwrap();
    let copy = dir.path().join("newer.db");
    let wal = |path: &Path| PathBuf::from(format!("{}-wal", path.display()));
    std::fs::copy(&path, &copy).unwrap();
    std::fs::copy(wal(&path), wal(&copy)).unwrap();
    drop(newer);

    let bytes = || {
        (
            std::fs::read(&copy).unwrap(),
            std::fs::read(wal(&copy)).unwrap(),
        )
    };
    let before = bytes();
    assert_ne!(before.1.len(), 0);
    let store = Store::new(&copy);
    for _ in 0..2 {
        let error = store.ingest(&chat_db(), &names()).unwrap_err();
        assert!(matches!(error, StoreError::TooNew));
        assert_eq!(
            error.to_string(),
            "Overlook's data on this Mac was made by a newer version of Overlook. \
             Update the app, then try again."
        );
        assert!(matches!(store.read(query::counts), Err(StoreError::TooNew)));
        assert!(matches!(
            Store::open_existing(&copy),
            Err(StoreError::TooNew)
        ));
    }
    drop(store);
    assert_eq!(bytes(), before);
}

#[test]
fn opening_an_existing_store_never_creates_or_replaces_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("overlook.db");
    assert!(Store::open_existing(&path).is_err());
    assert!(!path.exists());

    let other = dir.path().join("other.db");
    Connection::open(&other)
        .unwrap()
        .execute_batch("CREATE TABLE message (text TEXT); INSERT INTO message VALUES ('hi');")
        .unwrap();
    let text = dir.path().join("notes.txt");
    std::fs::write(&text, b"not a database, but long enough to look at").unwrap();
    let older = dir.path().join("older.db");
    legacy::write_version_3(&ingested().store, &older);
    for file in [&other, &text, &older] {
        let before = std::fs::read(file).unwrap();
        assert!(Store::open_existing(file).is_err(), "{}", file.display());
        assert_eq!(std::fs::read(file).unwrap(), before, "{}", file.display());
    }

    Store::open(&path)
        .unwrap()
        .ingest(&chat_db(), &names())
        .unwrap();
    let store = Store::open_existing(&path).unwrap();
    assert_eq!(store.read(query::counts).unwrap().messages, 9);
    store.write(feed::reset).unwrap();
}

#[cfg(unix)]
#[test]
fn the_store_and_its_side_files_are_private() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("overlook.db");
    let store = Store::open(&path).unwrap();
    store.ingest(&chat_db(), &names()).unwrap();
    for name in ["overlook.db", "overlook.db-wal", "overlook.db-shm"] {
        let mode = std::fs::metadata(dir.path().join(name))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{name}");
    }
}

#[cfg(unix)]
#[test]
fn a_link_in_place_of_the_store_is_replaced_and_its_target_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("overlook.db");
    let target = dir.path().join("target.db");
    std::fs::write(&target, b"someone else's file").unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();

    Store::open(&path).unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"someone else's file");
    assert!(!path.is_symlink());
}

#[test]
fn directory_lists_newest_activity_first_with_previews() {
    let fixture = ingested();
    let (chats, total) = fixture.directory(DirectoryQuery {
        limit: 200,
        ..Default::default()
    });

    assert_eq!(total, 6);
    assert_eq!(
        chats,
        [BOOK_CLUB, BOB, ADA_DIRECT, BET, WEEKEND, ADA_SMS],
        "chat.db activity orders the list, including the unstored message 6"
    );

    let direct = fixture.chat(ADA_DIRECT);
    assert!(!direct.is_group);
    assert_eq!(direct.handle, "+15551234567");
    assert_eq!(direct.contact_name.as_deref(), Some("Ada Lovelace"));
    assert_eq!(direct.participants, Vec::<Participant>::new());
    assert_eq!(direct.message_count, 3, "the chat.db count");
    assert_eq!(
        direct.last_preview.as_deref(),
        Some("Dinner at Giovanni's on Friday?")
    );
    assert_eq!(direct.last_from_me, Some(true));
    assert_eq!(direct.last_message_at, iso_from_unix_ms(unix_ms(300)));

    let group = fixture.chat(WEEKEND);
    assert!(group.is_group);
    assert_eq!(group.display_name.as_deref(), Some("Weekend Plans"));
    assert_eq!(group.group_id.as_deref(), Some("B-EPOCH"));
    assert_eq!(group.original_group_id.as_deref(), Some("A-ORIGIN"));
    assert_eq!(group.contact_name, None);
    let members: Vec<(&str, Option<&str>)> = group
        .participants
        .iter()
        .map(|p| (p.handle.as_str(), p.contact_name.as_deref()))
        .collect();
    assert_eq!(
        members,
        [
            ("+15551234567", Some("Ada Lovelace")),
            ("+15559876543", Some("Grace Hopper"))
        ]
    );
    assert_eq!(group.last_preview.as_deref(), Some("here you go:"));
    assert_eq!(
        group.last_attachments[0].uti.as_deref(),
        Some("public.heic")
    );
}

#[test]
fn directory_query_matches_names_and_handles_case_insensitively() {
    let fixture = ingested();
    let search = |query: &'static str| {
        fixture
            .directory(DirectoryQuery {
                query: Some(query),
                limit: 200,
                ..Default::default()
            })
            .0
    };

    assert_eq!(
        search("ADA love"),
        [ADA_DIRECT, BET, WEEKEND, ADA_SMS],
        "direct contact name and group participants"
    );
    assert_eq!(search("weekend"), [WEEKEND]);
    assert_eq!(search("Bob@"), [BOOK_CLUB, BOB]);
    assert_eq!(search("9876543"), [BOOK_CLUB, WEEKEND]);
    assert_eq!(search("chat999"), Vec::<String>::new());
    assert_eq!(search("%"), Vec::<String>::new());
    assert_eq!(search("").len(), 6);
}

#[test]
fn directory_pages_and_filters_by_guid() {
    let fixture = ingested();

    let (first, total) = fixture.directory(DirectoryQuery {
        limit: 2,
        ..Default::default()
    });
    assert_eq!((first, total), (guids_of(&[BOOK_CLUB, BOB]), 6));

    let (last, total) = fixture.directory(DirectoryQuery {
        limit: 5,
        offset: 4,
        ..Default::default()
    });
    assert_eq!((last, total), (guids_of(&[WEEKEND, ADA_SMS]), 6));

    let wanted = guids_of(&[ADA_SMS, WEEKEND, "iMessage;-;nobody"]);
    let (filtered, total) = fixture.directory(DirectoryQuery {
        chat_guids: Some(&wanted),
        limit: 200,
        ..Default::default()
    });
    assert_eq!((filtered, total), (guids_of(&[WEEKEND, ADA_SMS]), 2));

    let (both, total) = fixture.directory(DirectoryQuery {
        query: Some("grace"),
        chat_guids: Some(&wanted),
        limit: 200,
        ..Default::default()
    });
    assert_eq!((both, total), (guids_of(&[WEEKEND]), 1));
}

fn guids_of(guids: &[&str]) -> Vec<String> {
    guids.iter().map(ToString::to_string).collect()
}

#[test]
fn range_without_after_returns_the_newest_chronologically() {
    let fixture = ingested();

    let direct = fixture.range(&[ADA_DIRECT], TimeRange::default(), 50);
    assert_eq!(ids(&direct), ["m1", "m2"]);
    assert_eq!(direct[0].chat_guid, ADA_DIRECT);
    assert_eq!(direct[0].sender_handle.as_deref(), Some("+15551234567"));
    assert_eq!(direct[0].sender_name.as_deref(), Some("Ada Lovelace"));
    assert_eq!(
        Some(direct[0].delivered_at.clone()),
        iso_from_unix_ms(unix_ms(0))
    );
    assert!(direct[1].is_from_me);
    assert_eq!(direct[1].sender_name, None, "own messages carry no name");

    let groups = [WEEKEND, BET, BOOK_CLUB];
    let newest = fixture.range(&groups, TimeRange::default(), 2);
    assert_eq!(ids(&newest), ["m9", "m10"]);
    assert_eq!(newest[0].sender_name, None, "bob is not in Contacts");
    assert_eq!(newest[1].sender_name.as_deref(), Some("Grace Hopper"));

    let up_to = TimeRange {
        after: None,
        before: Some(unix_ms(240)),
    };
    assert_eq!(ids(&fixture.range(&groups, up_to, 50)), ["m3", "m4", "m5"]);
    assert_eq!(ids(&fixture.range(&groups, up_to, 2)), ["m4", "m5"]);
}

#[test]
fn range_with_after_returns_the_oldest_from_there() {
    let fixture = ingested();
    let groups = [WEEKEND, BET, BOOK_CLUB];

    let from = TimeRange {
        after: Some(unix_ms(150)),
        before: None,
    };
    assert_eq!(ids(&fixture.range(&groups, from, 2)), ["m4", "m5"]);
    assert_eq!(
        ids(&fixture.range(&groups, from, 50)),
        ["m4", "m5", "m9", "m10"]
    );

    let inclusive = TimeRange {
        after: Some(unix_ms(120)),
        before: Some(unix_ms(180)),
    };
    assert_eq!(ids(&fixture.range(&groups, inclusive, 50)), ["m3", "m4"]);

    let repeated = fixture.range(&[WEEKEND, WEEKEND], inclusive, 50);
    assert_eq!(ids(&repeated), ["m3", "m4"]);

    let nothing = TimeRange {
        after: Some(unix_ms(10_000)),
        before: None,
    };
    assert_eq!(fixture.range(&groups, nothing, 50), Vec::<Message>::new());
    assert_eq!(
        fixture.range(&["iMessage;-;nobody"], TimeRange::default(), 50),
        Vec::<Message>::new()
    );
}

#[test]
fn grep_matches_substrings_in_any_case() {
    let fixture = ingested();

    assert_eq!(fixture.grep("ovann"), ["m2"], "mid-word");
    assert_eq!(fixture.grep("unbelievable"), ["m9"]);
    assert_eq!(fixture.grep("CHAPTER FIVE"), ["m9"]);
    assert_eq!(fixture.grep("her"), ["m4", "m1"], "newest first");
    assert_eq!(fixture.grep("giovannis"), Vec::<String>::new());
}

#[test]
fn grep_falls_back_to_a_scan_for_short_queries() {
    let fixture = ingested();

    assert_eq!(fixture.grep("ok"), ["m10"]);
    assert_eq!(fixture.grep("OK"), ["m10"]);
    assert_eq!(fixture.grep("?"), ["m3", "m2"]);
    assert_eq!(fixture.grep("0%"), ["m7"]);
    assert_eq!(fixture.grep("%"), ["m7"], "not a wildcard");
    assert_eq!(fixture.grep("_b"), ["m7"], "not a wildcard");
    assert_eq!(fixture.grep("\\"), Vec::<String>::new());
}

#[test]
fn grep_takes_user_text_literally() {
    let fixture = ingested();

    assert_eq!(fixture.grep("100%"), ["m7"]);
    assert_eq!(fixture.grep("a_b"), ["m7"]);
    assert_eq!(fixture.grep("\"deals\""), ["m7"]);
    assert_eq!(fixture.grep("Giovanni's"), ["m2"]);
    assert_eq!(fixture.grep("go: "), Vec::<String>::new());
    assert_eq!(fixture.grep("body:hey OR there"), Vec::<String>::new());
    assert_eq!(fixture.grep("hey*"), Vec::<String>::new());
    assert_eq!(fixture.grep("\"\"\""), Vec::<String>::new());
}

#[test]
fn grep_filters_by_date_and_chat_and_caps_results() {
    let fixture = ingested();
    let run = |chats: Option<&[&str]>, range: TimeRange, limit: u32| {
        ids(&fixture.grep_with("her", chats, range, limit).matches)
    };
    let all = TimeRange::default();

    assert_eq!(run(None, all, 1), ["m4"]);
    assert_eq!(run(Some(&[ADA_DIRECT]), all, 20), ["m1"]);
    assert_eq!(run(Some(&[BOB]), all, 20), Vec::<String>::new());
    assert_eq!(
        run(
            None,
            TimeRange {
                after: None,
                before: Some(unix_ms(100))
            },
            20
        ),
        ["m1"]
    );
    assert_eq!(
        run(
            None,
            TimeRange {
                after: Some(unix_ms(1)),
                before: None
            },
            20
        ),
        ["m4"]
    );

    let short = fixture.grep_with(
        "e",
        Some(&[BOOK_CLUB, BOB]),
        TimeRange {
            after: Some(unix_ms(400)),
            before: None,
        },
        20,
    );
    assert_eq!(ids(&short.matches), ["m9"]);
}

#[test]
fn grep_returns_the_matched_chats_without_previews() {
    let fixture = ingested();
    let result = fixture.grep_with("her", None, TimeRange::default(), 20);

    assert_eq!(guids(&result.chats), [ADA_DIRECT, WEEKEND]);
    for chat in &result.chats {
        assert_eq!(chat.last_preview, None);
        assert_eq!(chat.last_attachments, Vec::<Attachment>::new());
        assert!(chat.last_from_me.is_some());
    }
    assert_eq!(
        result.matches[1].sender_name.as_deref(),
        Some("Ada Lovelace")
    );
}

#[test]
fn stats_never_carry_message_text() {
    let fixture = ingested();
    let chats = fixture.stats(&[ADA_DIRECT, ADA_SMS, WEEKEND, BET, BOB]);
    assert_eq!(chats.len(), 5);

    for chat in &chats {
        let json = serde_json::to_value(chat).unwrap();
        let fields = json.as_object().unwrap();
        assert!(!fields.contains_key("lastPreview"), "{json}");
        assert!(!fields.contains_key("lastAttachments"), "{json}");
        assert!(fields.contains_key("lastFromMe"), "{json}");
        assert!(fields.contains_key("messageCount"), "{json}");
        assert!(fields.contains_key("lastMessageAt"), "{json}");
    }
    let serialized = serde_json::to_string(&chats).unwrap();
    for text in ["Giovanni", "here you go", "deals", "IMG_"] {
        assert!(!serialized.contains(text), "leaked {text}");
    }
}

#[test]
fn chats_and_messages_serialize_to_the_wire_shape() {
    let fixture = ingested();

    let direct = serde_json::to_value(fixture.chat(ADA_DIRECT)).unwrap();
    assert_eq!(
        direct,
        serde_json::json!({
            "chatGuid": ADA_DIRECT,
            "handle": "+15551234567",
            "isGroup": false,
            "participantCount": 1,
            "contactName": "Ada Lovelace",
            "lastMessageAt": iso_from_unix_ms(unix_ms(300)),
            "messageCount": 3,
            "lastFromMe": true,
            "lastPreview": "Dinner at Giovanni's on Friday?",
        })
    );

    let message = &fixture.range(&[WEEKEND], TimeRange::default(), 1)[0];
    assert_eq!(
        serde_json::to_value(message).unwrap(),
        serde_json::json!({
            "id": "m4",
            "chatGuid": WEEKEND,
            "isFromMe": true,
            "body": "here you go:",
            "attachments": [
                {"mimeType": "image/heic", "uti": "public.heic", "name": "IMG_1234.heic"}
            ],
            "deliveredAt": iso_from_unix_ms(unix_ms(180)),
        })
    );
}

#[test]
fn long_previews_are_cut_to_200_characters() {
    let fixture = ingested();
    let long = "é".repeat(450);
    fixture
        .chat_db
        .execute_batch(&format!(
            "INSERT INTO message (ROWID, guid, text, date, is_from_me, handle_id)
                VALUES (12, 'm12', '{long}', {T0} + 900, 0, 3);
             INSERT INTO chat_message_join (chat_id, message_id, message_date)
                VALUES (6, 12, {T0} + 900);"
        ))
        .unwrap();
    fixture.ingest(&names());

    let preview = fixture.chat(BOB).last_preview.expect("preview");
    assert_eq!(preview.chars().count(), 200);
    assert_eq!(
        fixture.grep("ÉÉÉ"),
        ["m12"],
        "case folding is not ASCII-only"
    );
}
