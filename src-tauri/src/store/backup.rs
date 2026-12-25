//! One-file backups of the store, and putting one back.

use std::fs::{self, File};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension};

use super::ingest::message_sequence;
use super::schema::{META_FEED_EPOCH, META_WATERMARK, SCHEMA_VERSION};
use super::{open_current, open_reader, remove_files, schema_version, Store, StoreError};
use crate::private_fs;

pub const EXTENSION: &str = "overlookbackup";

/// Enough to tell two Messages databases apart without reading every row.
const SAMPLE: usize = 500;

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("This file isn't an Overlook backup, or it is damaged.")]
    NotABackup,
    #[error(
        "This backup was made by a newer version of Overlook. Update the app, then try again."
    )]
    TooNew,
    #[error("This backup is empty.")]
    Empty,
    #[error("This backup is from a different Messages history, so it can't be used on this Mac. Overlook builds a new index here instead.")]
    OtherHistory,
    #[error("Not enough free disk space.")]
    DiskFull,
    #[error("{0}")]
    Store(#[from] StoreError),
}

impl From<rusqlite::Error> for BackupError {
    fn from(error: rusqlite::Error) -> Self {
        if error.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull) {
            return Self::DiskFull;
        }
        Self::Store(error.into())
    }
}

impl From<std::io::Error> for BackupError {
    fn from(error: std::io::Error) -> Self {
        Self::Store(error.into())
    }
}

/// Writes a consistent copy to `to`, replacing what is there only once the copy is complete.
pub fn write(store: &Store, to: &Path) -> Result<(), BackupError> {
    let partial = private_fs::with_suffix(to, ".partial");
    let written = copy_into(store, &partial).and_then(|()| Ok(fs::rename(&partial, to)?));
    if written.is_err() {
        let _ = private_fs::remove(&partial);
    }
    written
}

fn copy_into(store: &Store, partial: &Path) -> Result<(), BackupError> {
    // Created here, because SQLite would make it readable by other accounts.
    let file = private_fs::recreate(partial)?;
    // Its own connection, so a long copy holds up neither the link nor ingest.
    let conn = open_reader(store.path())?;
    // Still opened read-only; `query_only` would also forbid writing the copy.
    conn.pragma_update(None, "query_only", false)?;
    conn.execute("VACUUM INTO ?1", [partial.to_string_lossy()])?;
    file.sync_all()?;
    Ok(())
}

/// Replaces the store with the backup at `from`, which is only read. Everything is checked on a
/// copy first, so a refused backup leaves the store as it was. The indexer must be stopped.
pub fn restore(store: &Store, from: &Path, chat_db: &Connection) -> Result<(), BackupError> {
    let incoming = incoming(store.path());
    let restored = prepare(from, &incoming, chat_db).and_then(|()| {
        store.while_closed(|path| {
            for suffix in ["-wal", "-shm"] {
                private_fs::remove(&private_fs::with_suffix(path, suffix))?;
            }
            Ok(fs::rename(&incoming, path)?)
        })?;
        Ok(())
    });
    let _ = remove_files(&incoming);
    restored
}

/// Where a backup is checked. A crash can leave it behind.
pub(super) fn incoming(store: &Path) -> PathBuf {
    private_fs::with_suffix(store, ".restoring")
}

fn prepare(from: &Path, incoming: &Path, chat_db: &Connection) -> Result<(), BackupError> {
    remove_files(incoming)?;
    std::io::copy(
        &mut File::open(from)?,
        &mut private_fs::create_new(incoming)?,
    )?;

    match open_reader(incoming).and_then(|conn| schema_version(&conn)) {
        Ok(Some(version)) if version > SCHEMA_VERSION => return Err(BackupError::TooNew),
        Ok(Some(_)) => {}
        _ => return Err(BackupError::NotABackup),
    }
    let conn = open_current(incoming)?.ok_or(BackupError::NotABackup)?;
    let intact: String = conn
        .query_row("PRAGMA quick_check(1)", [], |r| r.get(0))
        .map_err(|_| BackupError::NotABackup)?;
    if intact != "ok" {
        return Err(BackupError::NotABackup);
    }
    check_history(&conn, chat_db)?;

    // The server's position belongs to the store being replaced; a new epoch makes it start over.
    conn.execute(
        "UPDATE meta SET value = lower(hex(randomblob(16))) WHERE key = ?1",
        [META_FEED_EPOCH],
    )?;
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    Ok(())
}

/// The store names messages by their row in chat.db, so it only fits the history it was built from.
fn check_history(backup: &Connection, chat_db: &Connection) -> Result<(), BackupError> {
    let watermark: i64 = backup.query_row(
        "SELECT value FROM meta WHERE key = ?1",
        [META_WATERMARK],
        |r| r.get(0),
    )?;
    if message_sequence(chat_db).is_some_and(|sequence| sequence < watermark) {
        return Err(BackupError::OtherHistory);
    }

    let mut sample = backup.prepare("SELECT id, guid FROM message ORDER BY random() LIMIT ?1")?;
    let sampled: Vec<(i64, String)> = sample
        .query_map([i64::try_from(SAMPLE).unwrap_or(i64::MAX)], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<Result<_, _>>()?;
    if sampled.is_empty() {
        return Err(BackupError::Empty);
    }
    let mut lookup = chat_db.prepare("SELECT guid FROM message WHERE ROWID = ?1")?;
    let (mut same, mut different) = (0_usize, 0_usize);
    for (id, guid) in &sampled {
        // One deleted from Messages since says nothing either way.
        let Some(current) = lookup
            .query_row([id], |r| r.get::<_, Option<String>>(0))
            .optional()?
        else {
            continue;
        };
        if current.as_ref() == Some(guid) {
            same += 1;
        } else {
            different += 1;
        }
    }
    if same == 0 || different * 10 > same {
        return Err(BackupError::OtherHistory);
    }
    Ok(())
}
