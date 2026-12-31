//! Creates and upgrades the store with an ordered list of migrations, built into the app.

use std::path::Path;

use diesel::connection::SimpleConnection;
use diesel::migration::{Migration, MigrationSource};
use diesel::sql_types::{BigInt, Text};
use diesel::sqlite::{Sqlite, SqliteConnection};
use diesel::RunQueryDsl;
use diesel_migrations::{embed_migrations, EmbeddedMigrations, MigrationHarness};
use rusqlite::{ErrorCode, OpenFlags};

use super::connection;
use super::{legacy, StoreError, BUSY_TIMEOUT, UPGRADE_TIMEOUT};

const EMBEDDED: EmbeddedMigrations = embed_migrations!();

/// Diesel's own table.
const APPLIED: &str = "__diesel_schema_migrations";

/// Oldest first.
pub(super) type Migrations = Vec<Box<dyn Migration<Sqlite>>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Version {
    Current,
    Outdated,
    /// Lists a migration this app does not know. Diesel does not check for that.
    TooNew,
}

pub(super) fn embedded() -> Result<Migrations, StoreError> {
    load(&EMBEDDED)
}

fn load(source: &impl MigrationSource<Sqlite>) -> Result<Migrations, StoreError> {
    let mut migrations = source.migrations().map_err(StoreError::Migration)?;
    migrations.sort_by_cached_key(|migration| name(migration.as_ref()));
    Ok(migrations)
}

fn name(migration: &dyn Migration<Sqlite>) -> String {
    migration.name().version().to_string()
}

/// `None` when it can't be upgraded. Only reads: a writer could already change a newer store's file.
pub(super) fn version(path: &Path, migrations: &Migrations) -> Result<Option<Version>, StoreError> {
    let conn = rusqlite::Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    if !is_tracked(&conn)? {
        return Ok(legacy::version(&conn)?.map(|_| Version::Outdated));
    }
    let applied = conn
        .prepare(&format!("SELECT version FROM {APPLIED}"))?
        .query_map([], |r| r.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    Ok(Some(compare(&applied, migrations)))
}

fn compare(applied: &[String], migrations: &Migrations) -> Version {
    let known: Vec<String> = migrations.iter().map(|m| name(m.as_ref())).collect();
    if applied.iter().any(|version| !known.contains(version)) {
        Version::TooNew
    } else if known.iter().any(|version| !applied.contains(version)) {
        Version::Outdated
    } else {
        Version::Current
    }
}

pub(super) fn is_tracked(conn: &rusqlite::Connection) -> rusqlite::Result<bool> {
    has_table(conn, APPLIED)
}

pub(super) fn has_table(conn: &rusqlite::Connection, table: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [table],
        |r| r.get(0),
    )
}

/// Runs what the database at `path` is missing. All of it or nothing.
pub(super) fn run(path: &Path, migrations: &Migrations) -> Result<(), StoreError> {
    upgrade(path, migrations).map_err(|error| match (error.sqlite_code(), error) {
        // Not the migration's fault: one passes by itself, the other means a rebuild.
        (
            Some(
                ErrorCode::DatabaseBusy
                | ErrorCode::DatabaseLocked
                | ErrorCode::DatabaseCorrupt
                | ErrorCode::NotADatabase,
            ),
            error,
        ) => error,
        (_, StoreError::Query(error)) => StoreError::Migration(error.into()),
        (_, StoreError::Sqlite(error)) => StoreError::Migration(error.into()),
        (_, error) => error,
    })
}

fn upgrade(path: &Path, migrations: &Migrations) -> Result<(), StoreError> {
    let is_legacy = legacy::upgrade(path)?;
    let mut conn = connection::open(path, "rw", UPGRADE_TIMEOUT)?;
    // Off so that a migration can rebuild a table others point at. It can't change in a transaction.
    conn.batch_execute("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = OFF;")?;
    // The write lock comes first, so two processes opening an old store at once migrate it once.
    conn.immediate_transaction(|conn| apply(conn, migrations, is_legacy))?;
    // Only disk space is at stake, so it does not wait for long.
    let _ = conn
        .batch_execute("PRAGMA busy_timeout = 1000")
        .map_err(StoreError::from)
        .and_then(|()| reclaim(&mut conn));
    Ok(())
}

fn apply(
    conn: &mut SqliteConnection,
    migrations: &Migrations,
    is_legacy: bool,
) -> Result<(), StoreError> {
    let mut applied: Vec<String> = conn
        .applied_migrations()
        .map_err(StoreError::Migration)?
        .iter()
        .map(ToString::to_string)
        .collect();
    if let (true, true, Some(baseline)) = (is_legacy, applied.is_empty(), migrations.first()) {
        let baseline = name(baseline.as_ref());
        diesel::sql_query(format!("INSERT INTO {APPLIED} (version) VALUES (?)"))
            .bind::<Text, _>(&baseline)
            .execute(conn)?;
        applied.push(baseline);
    }
    if compare(&applied, migrations) == Version::TooNew {
        return Err(StoreError::TooNew);
    }
    for migration in migrations {
        if !applied.contains(&name(migration.as_ref())) {
            conn.run_migration(migration.as_ref())
                .map_err(StoreError::Migration)?;
        }
    }
    if count(conn, "SELECT count(*) FROM pragma_foreign_key_check")? > 0 {
        return Err(StoreError::Migration(
            "a row points at a missing row".into(),
        ));
    }
    Ok(())
}

/// A migration that rebuilds tables leaves their old pages in the file.
fn reclaim(conn: &mut SqliteConnection) -> Result<(), StoreError> {
    let free = count(conn, "SELECT freelist_count FROM pragma_freelist_count")?;
    let pages = count(conn, "SELECT page_count FROM pragma_page_count")?;
    if free * 5 > pages {
        conn.batch_execute("VACUUM")?;
    }
    conn.batch_execute("PRAGMA wal_checkpoint(TRUNCATE)")?;
    Ok(())
}

fn count(conn: &mut SqliteConnection, sql: &str) -> Result<i64, StoreError> {
    Ok(diesel::dsl::sql::<BigInt>(sql).get_result(conn)?)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Barrier;
    use std::time::Instant;

    use diesel::Connection as _;
    use diesel_migrations::FileBasedMigrations;
    use rusqlite::Connection;
    use tempfile::TempDir;

    use super::super::chunk::chunk_key;
    use super::super::testing::TEXT_INDEX_CHECK;
    use super::super::{legacy, open_current, Store, UPGRADE_RETRY};
    use super::*;

    const VERSION_3: &str = include_str!("legacy/version_3.sql");

    const ROWS: &str = r#"
        INSERT INTO chat (id, guid, handle, handle_norm, is_group, participants, search_text,
                          message_count, last_message_at)
        VALUES (7, 'chat', '(555) 123-4567', '+15551234567', 0, '[]', '', 2, 2000),
               (9, 'group', 'chat9', NULL, 1,
                '[{"handle":"5559876543"},{"handle":"Bob@Example.com","contactName":"Bob"}]',
                '', 0, 3000);
        UPDATE chat SET contact_name = 'Ada' WHERE id = 7;
        UPDATE chat SET display_name = 'Trip', group_id = 'now', original_group_id = 'then'
         WHERE id = 9;
        INSERT INTO contact_name VALUES ('+15551234567', 'Ada');
        INSERT INTO chunk_dirty VALUES ('group', 2500);
        UPDATE meta SET value = 102 WHERE key = 'watermark';
        INSERT INTO message (id, guid, chat_guid, is_from_me, body, delivered_at)
        VALUES (101, 'g-101', 'chat', 0, 'lunch on thursday', 1000),
               (102, 'g-102', 'chat', 1, NULL, 2000);
        INSERT INTO chunk (chat_guid, first_message_id, last_message_id, span_start_at,
                           span_end_at, content, model, embedding)
        VALUES ('chat', 101, 102, 1000, 2000, 'lunch window', 'm', x'0000803f');
        UPDATE message SET attachments = '[{"name":"a.heic"}]' WHERE id = 102;
        UPDATE sqlite_sequence SET seq = 50 WHERE name = 'chunk';"#;

    fn legacy_store(path: &Path, version: i64) {
        let conn = Connection::open(path).expect("open");
        conn.pragma_update(None, "journal_mode", "WAL")
            .expect("journal");
        conn.execute_batch(VERSION_3).expect("version 3");
        conn.execute_batch(ROWS).expect("rows");
        if version >= 4 {
            conn.execute_batch(legacy::FEED_SCHEMA).expect("feed");
            conn.execute_batch(
                "INSERT INTO meta (key, value) VALUES ('feed_epoch', 'epoch'), ('feed_rev', 3);
                 INSERT INTO feed_item (feed, key, rev, hash) VALUES ('f', 'k', 3, 'h');",
            )
            .expect("feed rows");
        }
        if version >= 5 {
            conn.execute_batch(legacy::CHUNK_KEY_SCHEMA).expect("keys");
            legacy::fill_keys(&conn).expect("fill");
            conn.execute_batch(legacy::CHUNK_REV_TRIGGERS)
                .expect("triggers");
            conn.execute("INSERT INTO meta (key, value) VALUES ('chunk_rev', 9)", [])
                .expect("revision");
        }
        conn.execute(
            "UPDATE meta SET value = ?1 WHERE key = 'schema_version'",
            [version],
        )
        .expect("version");
    }

    fn schema(conn: &Connection) -> Vec<(String, String, String)> {
        conn.prepare("SELECT type, name, coalesce(sql, '') FROM sqlite_master ORDER BY type, name")
            .expect("prepare")
            .query_map([], |r| {
                let sql: String = r.get(2)?;
                Ok((r.get(0)?, r.get(1)?, sql.split_whitespace().collect()))
            })
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("rows")
    }

    fn text(conn: &Connection, sql: &str) -> String {
        conn.query_row(sql, [], |r| r.get(0)).expect(sql)
    }

    fn count(conn: &Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |r| r.get(0)).expect(sql)
    }

    fn assert_sound(conn: &Connection) {
        assert_eq!(text(conn, "PRAGMA integrity_check"), "ok");
        assert!(!conn
            .prepare("PRAGMA foreign_key_check")
            .expect("prepare")
            .exists([])
            .expect("foreign keys"));
    }

    /// Every row as one line of JSON values.
    fn rows(conn: &Connection, sql: &str) -> Vec<String> {
        conn.prepare(sql)
            .expect(sql)
            .query_map([], |r| r.get(0))
            .expect(sql)
            .collect::<Result<_, _>>()
            .expect(sql)
    }

    fn with_extra(dir: &TempDir, version: &str, sql: &str) -> Migrations {
        let folder = dir.path().join("migrations");
        let extra = folder.join(format!("{version}_extra"));
        std::fs::create_dir_all(&extra).expect("folder");
        std::fs::write(extra.join("up.sql"), sql).expect("sql");
        let mut migrations = embedded().expect("embedded");
        migrations.extend(
            load(&FileBasedMigrations::from_path(&folder).expect("source")).expect("extra"),
        );
        migrations
    }

    fn store_at(dir: &TempDir, version: i64) -> PathBuf {
        let path = dir.path().join(format!("version-{version}.db"));
        legacy_store(&path, version);
        path
    }

    fn assert_rows_survived(conn: &Connection) {
        assert_eq!(
            rows(
                conn,
                "SELECT json_array(id, channel, external_account_id, external_conversation_id,
                                   is_group, message_count, participant_count,
                                   last_activity_at, json(metadata))
                   FROM conversation ORDER BY id"
            ),
            [
                r#"[7,"imessage",1,"chat",0,2,1,2000,{"chatIdentifier":"(555) 123-4567"}]"#,
                concat!(
                    r#"[9,"imessage",1,"group",1,0,2,3000,{"chatIdentifier":"chat9","#,
                    r#""name":"Trip","groupId":"now","originalGroupId":"then"}]"#
                ),
            ]
        );
        assert_eq!(
            rows(
                conn,
                "SELECT json_array(conversation_id, position, kind, value, value_norm, name)
                   FROM conversation_participant ORDER BY conversation_id, position"
            ),
            [
                r#"[7,0,"phone","(555) 123-4567","+15551234567","Ada"]"#,
                r#"[9,0,"phone","5559876543","+15559876543",null]"#,
                r#"[9,1,"email","Bob@Example.com","bob@example.com","Bob"]"#,
            ]
        );
        assert_eq!(
            rows(
                conn,
                "SELECT json_array(id, conversation_id, external_message_id, sender_type, body,
                                   delivered_at, json(metadata))
                   FROM conversation_message ORDER BY id"
            ),
            [
                r#"[101,7,"g-101","contact","lunch on thursday",1000,null]"#,
                r#"[102,7,"g-102","self",null,2000,{"attachments":[{"name":"a.heic"}]}]"#,
            ]
        );
        assert_eq!(
            rows(
                conn,
                "SELECT json_array(id, source_id, chunk_key, first_message_id, last_message_id,
                                   content, model, hex(embedding))
                   FROM embedding_chunk"
            ),
            [format!(
                r#"[1,7,"{}",101,102,"lunch window","m","0000803F"]"#,
                chunk_key("g-101", "g-102", "lunch window")
            )]
        );
        assert_eq!(
            rows(
                conn,
                "SELECT json_array(source_kind, source_id, since) FROM embedding_job"
            ),
            [r#"["conversation",9,2500]"#]
        );
    }

    #[test]
    fn legacy_stores_end_up_like_a_new_install_and_keep_their_rows() {
        let dir = tempfile::tempdir().expect("dir");
        let fresh = dir.path().join("fresh.db");
        Store::open(&fresh).expect("fresh");
        let fresh = Connection::open(&fresh).expect("open");
        assert_sound(&fresh);
        fresh.execute_batch(TEXT_INDEX_CHECK).expect("text indexes");

        for from in 3..=5 {
            let path = store_at(&dir, from);
            drop(Store::open(&path).expect("upgrade"));
            let conn = Connection::open(&path).expect("open");

            assert_eq!(schema(&conn), schema(&fresh), "from version {from}");
            assert_sound(&conn);
            conn.execute_batch(TEXT_INDEX_CHECK).expect("text indexes");
            assert_rows_survived(&conn);
            assert_eq!(
                text(&conn, "SELECT cursor FROM source_stream"),
                r#"{"messageRowId":102}"#
            );
            assert_eq!(
                count(
                    &conn,
                    "SELECT rowid FROM conversation_message_trigram WHERE body MATCH 'thursday'"
                ),
                101
            );
            assert_eq!(
                count(
                    &conn,
                    "SELECT seq FROM sqlite_sequence WHERE name = 'embedding_chunk'"
                ),
                50,
                "chunk ids are not used again"
            );
            let epoch = text(&conn, "SELECT feed_epoch FROM store_state");
            assert_eq!(epoch == "epoch", from >= 4, "from version {from}");
            assert_eq!(
                count(&conn, "SELECT count(*) FROM source_feed_item"),
                i64::from(from >= 4)
            );
            assert_eq!(
                count(&conn, "SELECT chunk_rev FROM store_state"),
                if from == 5 { 9 } else { 0 }
            );
        }
    }

    #[test]
    fn a_guid_stored_twice_is_kept_once_and_its_windows_are_rebuilt() {
        let dir = tempfile::tempdir().expect("dir");
        let path = store_at(&dir, 5);
        Connection::open(&path)
            .expect("open")
            .execute_batch(
                "INSERT INTO message (id, guid, chat_guid, is_from_me, body, delivered_at)
                 VALUES (103, 'g-101', 'chat', 0, 'lunch on thursday', 1500),
                        (104, 'g-101', 'group', 0, 'same guid, other chat', 1600);",
            )
            .expect("again");

        drop(Store::open(&path).expect("upgrade"));
        let conn = Connection::open(&path).expect("open");
        assert_sound(&conn);
        conn.execute_batch(TEXT_INDEX_CHECK).expect("text indexes");
        assert_eq!(
            rows(
                &conn,
                "SELECT json_array(id, conversation_id) FROM conversation_message ORDER BY id"
            ),
            ["[101,7]", "[102,7]", "[104,9]"]
        );
        assert_eq!(
            rows(
                &conn,
                "SELECT json_array(source_id, since) FROM embedding_job ORDER BY source_id"
            ),
            ["[7,1500]", "[9,2500]"]
        );
    }

    #[test]
    fn messages_without_a_chat_are_read_again() {
        let dir = tempfile::tempdir().expect("dir");
        for (first, cursor) in [(103, 102), (90, 89), (0, 0)] {
            let path = dir.path().join(format!("{first}.db"));
            legacy_store(&path, 5);
            Connection::open(&path)
                .expect("open")
                .execute_batch(&format!(
                    "INSERT INTO message (id, guid, chat_guid, is_from_me, body, delivered_at)
                     VALUES ({first}, 'x', 'no chat', 0, 'x', 1), (105, 'y', 'no chat', 0, 'y', 2);
                     UPDATE meta SET value = 105 WHERE key = 'watermark';"
                ))
                .expect("no chat");

            drop(Store::open(&path).expect("upgrade"));
            let conn = Connection::open(&path).expect("open");
            assert_eq!(
                count(&conn, "SELECT cursor ->> 'messageRowId' FROM source_stream"),
                cursor
            );
            assert_eq!(count(&conn, "SELECT count(*) FROM conversation_message"), 2);
        }
    }

    #[test]
    fn processes_opening_an_old_store_at_once_upgrade_it_once() {
        for round in 0..10 {
            let dir = tempfile::tempdir().expect("dir");
            let path = store_at(&dir, 3 + round % 3);
            let sql = "CREATE TABLE extra (id INTEGER); INSERT INTO extra VALUES (1);";
            let start = Barrier::new(4);
            std::thread::scope(|scope| {
                for _ in 0..4 {
                    scope.spawn(|| {
                        let migrations = with_extra(&dir, "99990101000000", sql);
                        start.wait();
                        open_current(&path, &migrations)
                            .expect("open")
                            .expect("a store");
                    });
                }
            });
            let conn = Connection::open(&path).expect("open");
            assert_eq!(count(&conn, "SELECT count(*) FROM extra"), 1);
            assert_eq!(count(&conn, "SELECT count(*) FROM conversation_message"), 2);
            assert_eq!(count(&conn, &format!("SELECT count(*) FROM {APPLIED}")), 3);
        }
    }

    #[test]
    fn a_migration_that_fails_half_way_changes_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let path = store_at(&dir, 5);
        let before = schema(&Connection::open(&path).expect("open"));

        let broken = with_extra(
            &dir,
            "99990101000000",
            "CREATE TABLE half_done (id INTEGER);
             DELETE FROM conversation_message;
             ALTER TABLE missing ADD COLUMN x;",
        );
        let Err(error) = open_current(&path, &broken) else {
            panic!("it must fail");
        };
        assert!(matches!(error, StoreError::Migration(_)), "{error}");

        let conn = Connection::open(&path).expect("open");
        assert_eq!(schema(&conn), before);
        assert_eq!(count(&conn, "SELECT count(*) FROM message"), 2);
        assert_sound(&conn);
        drop(conn);

        assert!(open_current(&path, &embedded().expect("embedded"))
            .expect("open")
            .is_some());
    }

    #[test]
    fn an_older_store_whose_migration_fails_is_left_at_the_last_legacy_version() {
        let dir = tempfile::tempdir().expect("dir");
        let expected = schema(&Connection::open(store_at(&dir, 5)).expect("open"));
        let broken = with_extra(&dir, "99990101000000", "ALTER TABLE missing ADD COLUMN x;");
        for from in 3..=4 {
            let path = store_at(&dir, from);
            assert!(matches!(
                open_current(&path, &broken),
                Err(StoreError::Migration(_))
            ));

            let conn = Connection::open(&path).expect("open");
            assert_eq!(schema(&conn), expected, "from version {from}");
            assert_eq!(
                count(&conn, "SELECT value FROM meta WHERE key = 'schema_version'"),
                5
            );
            assert_sound(&conn);
            drop(conn);

            drop(Store::open(&path).expect("opens again"));
            assert_rows_survived(&Connection::open(&path).expect("open"));
        }
    }

    #[test]
    fn a_failed_upgrade_is_not_tried_again_at_once() {
        let dir = tempfile::tempdir().expect("dir");
        let path = store_at(&dir, 5);
        let conn = Connection::open(&path).expect("open");
        conn.execute_batch("CREATE TABLE source_account (id INTEGER);")
            .expect("in the way");
        let store = Store::new(&path);
        let start = Instant::now();
        let failure = |at| match store.connections_at(at) {
            Err(StoreError::Migration(reason)) => reason.to_string(),
            _ => panic!("a failed upgrade"),
        };
        let first = failure(start);

        conn.execute_batch("DROP TABLE source_account;")
            .expect("out of the way");
        assert_eq!(
            failure(start + UPGRADE_RETRY),
            first,
            "the wait starts when the attempt ends"
        );
        assert!(store.connections_at(Instant::now() + UPGRADE_RETRY).is_ok());
    }

    #[test]
    fn a_failed_upgrade_is_forgotten_when_the_store_is_deleted() {
        let dir = tempfile::tempdir().expect("dir");
        let path = store_at(&dir, 5);
        Connection::open(&path)
            .expect("open")
            .execute_batch("CREATE TABLE source_account (id INTEGER);")
            .expect("in the way");
        let store = Store::new(&path);
        assert!(store.connections().is_err());
        store.delete().expect("delete");
        assert!(store.connections().is_ok());
    }

    #[test]
    fn the_text_index_check_notices_a_stale_row() {
        let dir = tempfile::tempdir().expect("dir");
        for (trigger, delete) in [
            ("conversation_message_fts_delete", "conversation_message"),
            ("embedding_chunk_fts_delete", "embedding_chunk"),
        ] {
            let path = dir.path().join(format!("{delete}.db"));
            legacy_store(&path, 5);
            drop(Store::open(&path).expect("upgrade"));
            let conn = Connection::open(&path).expect("open");
            conn.execute_batch(&format!("DROP TRIGGER {trigger}; DELETE FROM {delete};"))
                .expect("stale");
            assert!(conn.execute_batch(TEXT_INDEX_CHECK).is_err(), "{delete}");
        }
    }

    #[test]
    fn a_migration_that_leaves_a_row_without_its_parent_changes_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let path = store_at(&dir, 5);
        let orphans = with_extra(
            &dir,
            "99990101000000",
            "DELETE FROM conversation WHERE id = 7;",
        );
        assert!(matches!(
            open_current(&path, &orphans),
            Err(StoreError::Migration(_))
        ));
        let conn = Connection::open(&path).expect("open");
        assert_eq!(count(&conn, "SELECT count(*) FROM chat"), 2);
    }

    #[test]
    fn damage_found_by_a_migration_counts_as_a_damaged_store() {
        let dir = tempfile::tempdir().expect("dir");
        let path = store_at(&dir, 5);
        let conn = Connection::open(&path).expect("open");
        conn.execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20000)
             INSERT INTO chunk_dirty SELECT i, 0 FROM n;
             PRAGMA wal_checkpoint(TRUNCATE);",
        )
        .expect("fill");
        let size = count(&conn, "PRAGMA page_size");
        let page = count(
            &conn,
            "SELECT rootpage FROM sqlite_master WHERE name = 'chunk_dirty'",
        );
        drop(conn);
        let mut bytes = std::fs::read(&path).expect("read");
        let start = usize::try_from((page - 1) * size).expect("offset");
        bytes[start..start + 64].fill(0xff);
        std::fs::write(&path, bytes).expect("write");

        assert!(open_current(&path, &embedded().expect("embedded"))
            .expect("open")
            .is_none());
    }

    #[test]
    fn diesel_and_rusqlite_share_one_sqlite() {
        let mut conn = SqliteConnection::establish(":memory:").expect("open");
        let theirs: String = diesel::select(diesel::dsl::sql::<Text>("sqlite_source_id()"))
            .get_result(&mut conn)
            .expect("version");
        let ours = Connection::open_in_memory().expect("open");
        assert_eq!(theirs, text(&ours, "SELECT sqlite_source_id()"));
    }
}
