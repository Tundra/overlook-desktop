//! Deleting, backing up and restoring what the app keeps on this Mac.

use std::fs;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use overlook_lib::activity::{ActivityEntry, ActivityLog};
use overlook_lib::addressbook::Names;
use overlook_lib::data_dir::DataDir;
use overlook_lib::local_data::{remove_files, status, LocalDataStatus, Removal};
use overlook_lib::state::StateStore;
use overlook_lib::store::backup::{self, BackupError};
use overlook_lib::store::{chunk, feed, query, Store, StoreError};
use rusqlite::Connection;
use tempfile::TempDir;

mod common;
mod legacy;
mod raw;

const ADA: &str = "iMessage;-;+15551234567";
const FEED: &str = "imessage.stats";

fn add_messages(chat_db: &Connection, prefix: &str, count: i64) {
    for i in 1..=count {
        chat_db
            .execute(
                "INSERT INTO message (guid, text, date, handle_id, is_from_me)
                 VALUES (?1, ?2, ?3, 1, ?4)",
                rusqlite::params![
                    format!("{prefix}{i}"),
                    format!("dinner {prefix}{i}"),
                    700_000_000 + i * 60,
                    i % 2 == 0
                ],
            )
            .expect("message");
        chat_db
            .execute(
                "INSERT INTO chat_message_join VALUES (1, last_insert_rowid(), ?1)",
                [700_000_000 + i * 60],
            )
            .expect("join");
    }
}

fn chat_db(prefix: &str, count: i64) -> Connection {
    let conn = common::empty_chat_db();
    conn.execute_batch(&format!(
        "INSERT INTO handle (ROWID, id) VALUES (1, '+15551234567');
         INSERT INTO chat (ROWID, guid, chat_identifier, style) VALUES (1, '{ADA}', '+15551234567', 45);
         INSERT INTO chat_handle_join VALUES (1, 1);"
    ))
    .expect("seed");
    add_messages(&conn, prefix, count);
    conn
}

struct Mac {
    store: Arc<Store>,
    chat_db: Connection,
    data: DataDir,
    dir: TempDir,
}

fn mac(prefix: &str, count: i64) -> Mac {
    let dir = tempfile::tempdir().expect("dir");
    let data = DataDir::under(dir.path());
    data.prepare().expect("prepare");
    let store = Arc::new(Store::open(data.store()).expect("store"));
    let chat_db = chat_db(prefix, count);
    store.ingest(&chat_db, &Names::new()).expect("ingest");
    Mac {
        store,
        chat_db,
        data,
        dir,
    }
}

impl Mac {
    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn messages(&self) -> i64 {
        self.store.read(query::message_count).expect("messages")
    }

    fn back_up(&self) -> PathBuf {
        let to = self.file("saved.overlookbackup");
        backup::write(&self.store, &to).expect("backup");
        to
    }

    fn embed_all(&self) {
        raw::open(&self.store)
            .execute(
                "UPDATE embedding_chunk SET embedding = zeroblob(1024), model = 'm'",
                [],
            )
            .expect("embed");
    }
}

fn count(store: &Store, table: &str) -> i64 {
    raw::open(store)
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .expect("count")
}

fn matches(store: &Store, table: &str, column: &str, word: &str) -> i64 {
    raw::open(store)
        .query_row(
            &format!("SELECT count(*) FROM {table} WHERE {column} MATCH ?1"),
            [word],
            |r| r.get(0),
        )
        .expect("search")
}

#[test]
fn a_backup_brings_back_messages_search_and_vectors() {
    let mac = mac("a", 40);
    mac.embed_all();
    let before = (mac.messages(), count(&mac.store, "embedding_chunk"));
    let head = |store: &Store| store.read(|conn| feed::head(conn, FEED)).expect("head");
    let epoch = head(&mac.store).epoch;
    let saved = mac.back_up();

    mac.store.delete().expect("delete");
    assert!(!mac.data.store().exists());
    assert_eq!(mac.messages(), 0);

    backup::restore(&mac.store, &saved, &mac.chat_db).expect("restore");
    assert_eq!(
        (mac.messages(), count(&mac.store, "embedding_chunk")),
        before
    );
    assert_eq!(
        matches(&mac.store, "conversation_message_trigram", "body", "dinner"),
        40
    );
    assert!(matches(&mac.store, "embedding_chunk_words", "content", "dinner") > 0);
    let progress = mac.store.read(chunk::progress).expect("progress");
    assert_eq!(progress.embedded, before.1);
    assert_ne!(head(&mac.store).epoch, epoch, "the server must start over");
    assert!(saved.exists());
}

#[test]
fn a_restored_store_catches_up_and_keeps_messages_deleted_since() {
    let mac = mac("a", 40);
    let saved = mac.back_up();
    add_messages(&mac.chat_db, "later", 5);
    mac.chat_db
        .execute_batch("DELETE FROM message WHERE guid = 'a3'; DELETE FROM chat_message_join WHERE message_id = 3;")
        .expect("delete one");
    mac.store.delete().expect("delete");

    backup::restore(&mac.store, &saved, &mac.chat_db).expect("restore");
    mac.store
        .ingest(&mac.chat_db, &Names::new())
        .expect("ingest");
    assert_eq!(mac.messages(), 45);
    assert_eq!(
        matches(&mac.store, "conversation_message_trigram", "body", "later5"),
        1
    );
    assert_eq!(
        matches(
            &mac.store,
            "conversation_message_trigram",
            "body",
            "\"dinner a3\""
        ),
        11
    );
}

/// Gives message `n` the row number `top - n`.
fn renumber(chat_db: &Connection, top: i64) {
    chat_db
        .execute_batch(&format!(
            "UPDATE message SET ROWID = -ROWID;
             UPDATE message SET ROWID = {top} + ROWID;
             UPDATE chat_message_join SET message_id = {top} - message_id;
             UPDATE sqlite_sequence SET seq = {top} WHERE name = 'message';"
        ))
        .expect("renumber");
}

/// The same messages under other row numbers, as on another Mac of the same person.
#[test]
fn a_backup_works_on_a_mac_that_numbers_the_messages_differently() {
    for (old_top, new_top) in [(41, 1000), (1000, 41)] {
        let old = mac("old", 0);
        add_messages(&old.chat_db, "a", 40);
        renumber(&old.chat_db, old_top);
        old.store
            .ingest(&old.chat_db, &Names::new())
            .expect("ingest");
        old.embed_all();
        let new = mac("new", 0);
        add_messages(&new.chat_db, "a", 40);
        renumber(&new.chat_db, new_top);
        add_messages(&new.chat_db, "later", 5);

        backup::restore(&new.store, &old.back_up(), &new.chat_db).expect("restore");
        let outcome = new
            .store
            .ingest(&new.chat_db, &Names::new())
            .expect("ingest");
        assert_eq!((outcome.messages_added, outcome.rebuilt), (5, false));
        assert_eq!(new.messages(), 45);
    }
}

/// Two people who write to each other have the same guids for those messages.
#[test]
fn a_backup_from_the_other_side_of_a_chat_is_refused() {
    let mine = mac("a", 40);
    let theirs = mac("a", 40);
    theirs
        .chat_db
        .execute_batch("UPDATE message SET is_from_me = NOT is_from_me;")
        .expect("other side");
    let refused = backup::restore(&theirs.store, &mine.back_up(), &theirs.chat_db);
    assert!(matches!(refused, Err(BackupError::OtherHistory)));
}

/// Almost every message is from someone else, so most look the same on both Macs.
#[test]
fn a_backup_from_someone_else_in_a_busy_group_is_refused() {
    let member = |sends: i64| {
        let mac = mac("a", 0);
        add_messages(&mac.chat_db, "a", 200);
        mac.chat_db
            .execute("UPDATE message SET is_from_me = (ROWID % 50 = ?1)", [sends])
            .expect("sender");
        mac.store
            .ingest(&mac.chat_db, &Names::new())
            .expect("ingest");
        mac
    };
    let (mine, theirs) = (member(1), member(2));
    let saved = mine.back_up();
    let refused = backup::restore(&theirs.store, &saved, &theirs.chat_db);
    assert!(matches!(refused, Err(BackupError::OtherHistory)));
    backup::restore(&mine.store, &saved, &mine.chat_db).expect("the owner's own");
}

#[test]
fn a_backup_without_a_sent_message_is_refused() {
    let mac = mac("a", 0);
    add_messages(&mac.chat_db, "a", 40);
    mac.chat_db
        .execute_batch("UPDATE message SET is_from_me = 0;")
        .expect("received");
    mac.store
        .ingest(&mac.chat_db, &Names::new())
        .expect("ingest");
    let refused = backup::restore(&mac.store, &mac.back_up(), &mac.chat_db);
    assert!(matches!(refused, Err(BackupError::OtherHistory)));
}

#[test]
fn a_backup_newer_than_messages_is_restored() {
    let mac = mac("a", 40);
    let newer = self::mac("a", 60);
    backup::restore(&mac.store, &newer.back_up(), &mac.chat_db).expect("restore");
    mac.store
        .ingest(&mac.chat_db, &Names::new())
        .expect("ingest");
    assert_eq!(mac.messages(), 60);
}

#[test]
fn a_backup_is_private_and_overwrites_only_when_complete() {
    use std::os::unix::fs::PermissionsExt;
    let mac = mac("a", 3);
    let to = mac.file("saved.overlookbackup");
    fs::write(&to, b"an older backup").expect("older");
    backup::write(&mac.store, &to).expect("backup");
    assert_eq!(
        fs::metadata(&to).expect("meta").permissions().mode() & 0o777,
        0o600
    );
    assert!(!mac.file("saved.overlookbackup.partial").exists());

    let nowhere = mac.file("missing folder").join("x.overlookbackup");
    assert!(backup::write(&mac.store, &nowhere).is_err());
}

#[test]
fn a_backup_holds_what_is_still_in_the_write_ahead_log() {
    let mac = mac("a", 3);
    let wal = mac.data.store().with_extension("db-wal");
    assert!(fs::metadata(wal).expect("wal").len() > 0);
    let saved = mac.back_up();
    let copy = Connection::open(saved).expect("open");
    let messages: i64 = copy
        .query_row("SELECT count(*) FROM conversation_message", [], |r| {
            r.get(0)
        })
        .expect("count");
    assert_eq!(messages, 3);
}

#[test]
fn a_refused_backup_leaves_the_store_alone() {
    let mac = mac("a", 40);
    let other = self::mac("b", 40);
    let empty = self::mac("a", 0);
    let garbage = mac.file("garbage");
    fs::write(&garbage, vec![7_u8; 8192]).expect("garbage");
    let truncated = mac.file("truncated");
    let whole = fs::read(mac.back_up()).expect("read");
    fs::write(&truncated, &whole[..whole.len() / 2]).expect("truncated");
    let newer = mac.file("newer");
    fs::copy(mac.back_up(), &newer).expect("copy");
    Connection::open(&newer)
        .expect("open")
        .execute(
            "INSERT INTO __diesel_schema_migrations (version) VALUES ('99990101000000')",
            [],
        )
        .expect("version");

    let refuse = |from: &PathBuf| backup::restore(&mac.store, from, &mac.chat_db).unwrap_err();
    assert!(matches!(refuse(&garbage), BackupError::NotABackup));
    assert!(matches!(refuse(&truncated), BackupError::NotABackup));
    assert!(matches!(refuse(&newer), BackupError::TooNew));
    assert!(matches!(
        refuse(&other.back_up()),
        BackupError::OtherHistory
    ));
    assert!(matches!(refuse(&empty.back_up()), BackupError::Empty));

    assert_eq!(mac.messages(), 40);
    let left: Vec<_> = fs::read_dir(mac.data.store().parent().expect("folder"))
        .expect("list")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("restoring"))
        .collect();
    assert_eq!(left, Vec::<String>::new());
}

#[test]
fn a_backup_from_an_app_without_migrations_is_upgraded() {
    let mac = mac("a", 40);
    let older = mac.file("older");
    legacy::write_version_3(&mac.store, &older);
    mac.store.delete().expect("delete");

    backup::restore(&mac.store, &older, &mac.chat_db).expect("restore");
    assert_eq!(mac.messages(), 40);
}

#[test]
fn deleting_waits_for_a_reader_and_nothing_old_comes_back() {
    let mac = mac("a", 40);
    let (reading, started) = mpsc::channel();
    let (finish, finished) = mpsc::channel::<()>();
    let store = mac.store.clone();
    let reader = std::thread::spawn(move || {
        store.read(|conn| {
            reading.send(()).expect("started");
            finished.recv().expect("finish");
            query::message_count(conn)
        })
    });
    started.recv().expect("reading");
    let store = mac.store.clone();
    let deleting = std::thread::spawn(move || store.delete());
    std::thread::sleep(Duration::from_millis(100));
    assert!(!deleting.is_finished());
    finish.send(()).expect("finish");
    assert_eq!(reader.join().expect("reader").expect("read"), 40);
    deleting.join().expect("deleter").expect("delete");
    assert_eq!(mac.messages(), 0);
}

#[test]
fn each_part_is_deleted_only_when_ticked() {
    let removal = |database, model| Removal { database, model };
    for (removal, database_left, model_left) in [
        (removal(false, false), true, true),
        (removal(true, false), false, true),
        (removal(false, true), true, false),
        (removal(true, true), false, false),
    ] {
        let mac = mac("a", 4);
        fs::write(mac.data.model(), b"model").expect_err("no folder yet");
        fs::create_dir_all(mac.data.models()).expect("models");
        fs::write(mac.data.model(), b"model").expect("model");
        let activity = ActivityLog::load(mac.data.activity());
        activity.record(ActivityEntry::now("grep", Some("dinner".into()), 1));

        let before = status(&mac.store, &mac.data);
        assert_eq!((before.messages, before.model_bytes), (Some(4), 5));
        assert!(before.database_bytes > 0);

        mac.store.set_sealed(removal.database);
        remove_files(&mac.store, &activity, &mac.data, removal).expect("remove");
        assert_eq!(mac.data.store().exists(), database_left);
        assert_eq!(mac.data.activity().exists(), database_left);
        assert_eq!(activity.newest_first().is_empty(), !database_left);
        assert_eq!(mac.data.models().exists(), model_left);
        let after = status(&mac.store, &mac.data);
        assert_eq!(after.messages, Some(if database_left { 4 } else { 0 }));
        assert_eq!(after.model_bytes > 0, model_left);
        if removal.is_everything() {
            let nothing = LocalDataStatus {
                messages: Some(0),
                ..LocalDataStatus::default()
            };
            assert_eq!(after, nothing);
        }
    }
}

#[test]
fn nothing_is_written_again_once_the_app_is_being_removed() {
    let mac = mac("a", 4);
    let state = StateStore::load(mac.data.state());
    state.update(|s| s.ai_paused = true);
    mac.store.set_sealed(true);
    mac.store.delete().expect("delete");
    state.remove().expect("remove");

    state.update(|s| s.ai_paused = false);
    let ingest = mac.store.ingest(&mac.chat_db, &Names::new());
    assert!(matches!(ingest, Err(StoreError::Sealed)));
    mac.data.remove_if_empty();
    assert!(!mac.data.state().parent().expect("folder").exists());
}

#[test]
fn a_database_that_cannot_be_read_is_not_reported_as_missing() {
    let mac = mac("a", 4);
    mac.store.set_sealed(true);
    let unreadable = status(&mac.store, &mac.data);
    assert_eq!(unreadable.messages, None);
    assert!(unreadable.database_bytes > 0);
}

#[test]
fn everything_goes_only_if_the_rest_is_ticked_or_missing() {
    let ticked = |database, model| Removal { database, model };
    let on_mac = |messages, model_bytes| LocalDataStatus {
        messages,
        model_bytes,
        ..LocalDataStatus::default()
    };
    let nothing_left = on_mac(Some(0), 0);
    assert!(ticked(false, false)
        .with_missing(&nothing_left)
        .is_everything());
    assert!(ticked(true, false)
        .with_missing(&on_mac(Some(4), 0))
        .is_everything());
    for (removal, status) in [
        (ticked(false, false), on_mac(Some(4), 0)),
        (ticked(false, false), on_mac(Some(0), 5)),
        (ticked(false, true), on_mac(None, 5)),
        (ticked(true, false), on_mac(Some(4), 5)),
    ] {
        assert_eq!(removal.with_missing(&status), removal);
    }
}
