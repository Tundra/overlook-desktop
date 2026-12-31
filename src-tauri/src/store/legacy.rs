//! Stores from before migrations, up to the version that the baseline migration creates.

use std::path::Path;

use rusqlite::types::Value;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};

use super::chunk::chunk_key;
use super::{migrate, UPGRADE_TIMEOUT};

const OLDEST: i64 = 3;
const LAST: i64 = 5;

const SCHEMA_VERSION: &str = "schema_version";

pub(super) const FEED_SCHEMA: &str = "
CREATE TABLE feed_item (
    feed TEXT NOT NULL,
    key TEXT NOT NULL,
    rev INTEGER NOT NULL,
    hash TEXT NOT NULL,
    value TEXT,
    removed INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (feed, key)
) WITHOUT ROWID;
CREATE INDEX feed_item_rev ON feed_item(feed, rev);
";

pub(super) const CHUNK_KEY_SCHEMA: &str = "
ALTER TABLE chunk ADD COLUMN key TEXT NOT NULL DEFAULT '';
CREATE INDEX chunk_key ON chunk(chat_guid, key);
";

pub(super) const CHUNK_REV_TRIGGERS: &str = "
CREATE TRIGGER chunk_rev_insert AFTER INSERT ON chunk BEGIN
    UPDATE meta SET value = value + 1 WHERE key = 'chunk_rev';
END;
CREATE TRIGGER chunk_rev_delete AFTER DELETE ON chunk BEGIN
    UPDATE meta SET value = value + 1 WHERE key = 'chunk_rev';
END;
CREATE TRIGGER chunk_rev_embed AFTER UPDATE OF model, embedding ON chunk BEGIN
    UPDATE meta SET value = value + 1 WHERE key = 'chunk_rev';
END;
";

/// The version of an untracked store that can be brought up to date.
pub(super) fn version(conn: &Connection) -> rusqlite::Result<Option<i64>> {
    if migrate::is_tracked(conn)? || !migrate::has_table(conn, "meta")? {
        return Ok(None);
    }
    let value: Option<Value> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            [SCHEMA_VERSION],
            |r| r.get(0),
        )
        .optional()?;
    Ok(match value {
        Some(Value::Integer(version)) if (OLDEST..=LAST).contains(&version) => Some(version),
        _ => None,
    })
}

/// Returns whether it is a legacy store. Immediate, so two processes at once upgrade it once.
pub(super) fn upgrade(path: &Path) -> rusqlite::Result<bool> {
    let mut conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(UPGRADE_TIMEOUT)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(from) = version(&tx)? else {
        return Ok(false);
    };
    if from < 4 {
        tx.execute_batch(FEED_SCHEMA)?;
        tx.execute(
            "INSERT OR IGNORE INTO meta (key, value)
             VALUES ('feed_epoch', lower(hex(randomblob(16)))), ('feed_rev', 0)",
            [],
        )?;
    }
    if from < 5 {
        tx.execute_batch(CHUNK_KEY_SCHEMA)?;
        fill_keys(&tx)?;
        tx.execute_batch(CHUNK_REV_TRIGGERS)?;
        tx.execute(
            "INSERT OR IGNORE INTO meta (key, value) VALUES ('chunk_rev', 0)",
            [],
        )?;
    }
    tx.execute(
        "UPDATE meta SET value = ?2 WHERE key = ?1",
        rusqlite::params![SCHEMA_VERSION, LAST],
    )?;
    tx.commit()?;
    Ok(true)
}

/// For a store upgraded to version 5, whose chunks have no key yet.
pub(super) fn fill_keys(tx: &Connection) -> Result<(), rusqlite::Error> {
    let keyed: Vec<(i64, String)> = {
        let mut stmt = tx.prepare(
            "SELECT chunk.id, COALESCE(first.guid, ''), COALESCE(last.guid, ''), chunk.content
               FROM chunk
               LEFT JOIN message first ON first.id = chunk.first_message_id
               LEFT JOIN message last ON last.id = chunk.last_message_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get(0)?,
                chunk_key(
                    &r.get::<_, String>(1)?,
                    &r.get::<_, String>(2)?,
                    &r.get::<_, String>(3)?,
                ),
            ))
        })?;
        rows.collect::<Result<_, _>>()?
    };
    let mut update = tx.prepare("UPDATE chunk SET key = ?2 WHERE id = ?1")?;
    for (id, key) in keyed {
        update.execute(rusqlite::params![id, key])?;
    }
    Ok(())
}
