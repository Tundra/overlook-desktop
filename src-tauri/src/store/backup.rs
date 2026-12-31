//! One-file backups of the store, and putting one back.

use std::fs::{self, File};
use std::path::{Path, PathBuf};

use diesel::connection::SimpleConnection;
use diesel::prelude::*;
use diesel::sql_types::Text;
use diesel::sqlite::SqliteConnection;
use rusqlite::{ErrorCode, OptionalExtension as _};

use super::ingest::{imessage_stream, save_cursor};
use super::query::message_count;
use super::schema::{conversation, conversation_message, store_state};
use super::sql::{new_epoch, random};
use super::{migrate, open_current, open_reader, remove_files, Store, StoreError};
use crate::private_fs;
use crate::sources::imessage::{Cursor, CHANNEL};
use crate::sources::SenderType;

pub const EXTENSION: &str = "overlookbackup";

/// Enough to tell two Messages databases apart without reading every row.
const SAMPLE: i64 = 500;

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
    Store(StoreError),
}

impl From<StoreError> for BackupError {
    fn from(error: StoreError) -> Self {
        match error.sqlite_code() {
            Some(ErrorCode::DiskFull) => Self::DiskFull,
            _ => Self::Store(error),
        }
    }
}

impl From<diesel::result::Error> for BackupError {
    fn from(error: diesel::result::Error) -> Self {
        StoreError::from(error).into()
    }
}

impl From<rusqlite::Error> for BackupError {
    fn from(error: rusqlite::Error) -> Self {
        StoreError::from(error).into()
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
    let mut conn = open_reader(store.path())?;
    // Still opened read-only; `query_only` would also forbid writing the copy.
    conn.batch_execute("PRAGMA query_only = OFF")?;
    diesel::sql_query("VACUUM INTO ?")
        .bind::<Text, _>(partial.to_string_lossy())
        .execute(&mut conn)?;
    file.sync_all()?;
    Ok(())
}

/// Replaces the store with the backup at `from`, which is only read. Everything is checked on a
/// copy first, so a refused backup leaves the store as it was. The indexer must be stopped.
pub fn restore(
    store: &Store,
    from: &Path,
    chat_db: &rusqlite::Connection,
) -> Result<(), BackupError> {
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

fn prepare(
    from: &Path,
    incoming: &Path,
    chat_db: &rusqlite::Connection,
) -> Result<(), BackupError> {
    remove_files(incoming)?;
    std::io::copy(
        &mut File::open(from)?,
        &mut private_fs::create_new(incoming)?,
    )?;

    let mut conn = match open_current(incoming, &migrate::embedded()?) {
        Err(StoreError::TooNew) => return Err(BackupError::TooNew),
        opened => opened?.ok_or(BackupError::NotABackup)?,
    };
    let intact: String = diesel::dsl::sql::<Text>("PRAGMA quick_check(1)")
        .get_result(&mut conn)
        .map_err(|_| BackupError::NotABackup)?;
    if intact != "ok" {
        return Err(BackupError::NotABackup);
    }
    check_history(&mut conn, chat_db)?;

    // The server's position belongs to the store being replaced; a new epoch makes it start over.
    diesel::update(store_state::table)
        .set(store_state::feed_epoch.eq(new_epoch()))
        .execute(&mut conn)?;
    // The backup's position is a row number, which another Mac gives to another message.
    let stream = imessage_stream(&mut conn)?;
    save_cursor(&mut conn, stream.id, Cursor::default())?;
    conn.batch_execute("PRAGMA wal_checkpoint(TRUNCATE)")?;
    Ok(())
}

/// People who share a chat have the same guids, so only messages the owner sent tell them apart.
fn check_history(
    backup: &mut SqliteConnection,
    chat_db: &rusqlite::Connection,
) -> Result<(), BackupError> {
    if message_count(backup)? == 0 {
        return Err(BackupError::Empty);
    }
    let sent: Vec<String> = conversation_message::table
        .inner_join(conversation::table)
        .filter(conversation::channel.eq(CHANNEL))
        .filter(conversation_message::sender_type.eq(SenderType::Me.as_str()))
        .order(random())
        .limit(SAMPLE)
        .select(conversation_message::external_message_id)
        .load(backup)?;
    let mut lookup = chat_db.prepare("SELECT is_from_me FROM message WHERE guid = ?1")?;
    let (mut same, mut different) = (0_usize, 0_usize);
    for guid in &sent {
        // One deleted from Messages since says nothing either way.
        let Some(is_from_me) = lookup
            .query_row([guid], |r| r.get::<_, Option<bool>>(0))
            .optional()?
        else {
            continue;
        };
        if is_from_me.unwrap_or(false) {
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
