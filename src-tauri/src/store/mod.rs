//! The local message store: a derived SQLite index of chat.db that the device
//! link answers from.
//!
//! Nothing here depends on Tauri, so tests and headless binaries can drive it.

pub mod backup;
pub mod chunk;
mod connection;
pub mod feed;
pub mod ingest;
mod legacy;
mod migrate;
pub mod query;
mod schema;
mod sql;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use diesel::connection::SimpleConnection;
use diesel::sqlite::SqliteConnection;
use rusqlite::{ffi, ErrorCode};

use crate::addressbook::Names;
use crate::chatdb::ChatDbError;
use crate::private_fs;
use connection::{open_reader, open_writer};
pub use ingest::IngestOutcome;
use migrate::{Migrations, Version};

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
/// While another process upgrades a large store.
const UPGRADE_TIMEOUT: Duration = Duration::from_secs(60);
/// A failed upgrade copies the whole store before it gives up.
const UPGRADE_RETRY: Duration = Duration::from_secs(60);
/// A first ingest of a large history is the longest thing to wait for.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("local store: {0}")]
    Query(#[from] diesel::result::Error),
    #[error("local store: {0}")]
    Connection(#[from] diesel::ConnectionError),
    #[error("local store: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("local store: {0}")]
    Io(#[from] std::io::Error),
    #[error("local store: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    ChatDb(#[from] ChatDbError),
    #[error("local store: not a store of this app version")]
    NotAStore,
    #[error("Overlook's data on this Mac was made by a newer version of Overlook. Update the app, then try again.")]
    TooNew,
    #[error("local store: {0}")]
    Migration(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("Overlook is still reading your messages. Try again in a minute.")]
    Busy,
    #[error("local store: removed")]
    Sealed,
}

impl StoreError {
    /// Why SQLite failed. Diesel keeps SQLite's message but not its code.
    pub fn sqlite_code(&self) -> Option<ErrorCode> {
        let message = match self {
            Self::Sqlite(error) => return error.sqlite_error_code(),
            Self::Query(error) => error.to_string(),
            Self::Migration(error) => error.to_string(),
            _ => return None,
        };
        [
            ffi::SQLITE_BUSY,
            ffi::SQLITE_LOCKED,
            ffi::SQLITE_CORRUPT,
            ffi::SQLITE_NOTADB,
            ffi::SQLITE_FULL,
        ]
        .into_iter()
        .find(|code| message.contains(ffi::code_to_str(*code)))
        .map(|code| ffi::Error::new(code).code)
    }
}

/// WAL lets the link read from one connection while ingest writes on the other.
struct Connections {
    writer: Mutex<SqliteConnection>,
    reader: Mutex<SqliteConnection>,
}

pub struct Store {
    path: PathBuf,
    connections: Mutex<Option<Arc<Connections>>>,
    /// When the last upgrade failed, and why.
    failed_upgrade: Mutex<Option<(Instant, String)>>,
    /// The app is being uninstalled: opening would create the file again.
    sealed: AtomicBool,
}

impl Store {
    /// Opens on first use, so a failed open is retried instead of needing a restart.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            connections: Mutex::new(None),
            failed_upgrade: Mutex::new(None),
            sealed: AtomicBool::new(false),
        }
    }

    pub fn open(path: impl Into<PathBuf>) -> Result<Self, StoreError> {
        let store = Self::new(path);
        store.connections()?;
        Ok(store)
    }

    /// Never creates, replaces or upgrades: anything but a current store is an error.
    pub fn open_existing(path: impl Into<PathBuf>) -> Result<Self, StoreError> {
        let store = Self::new(path);
        match migrate::version(&store.path, &migrate::embedded()?)? {
            Some(Version::Current) => {}
            Some(Version::TooNew) => return Err(StoreError::TooNew),
            Some(Version::Outdated) | None => return Err(StoreError::NotAStore),
        }
        let writer = open_writer(&store.path)?;
        *lock(&store.connections) = Some(Arc::new(Connections {
            writer: Mutex::new(writer),
            reader: Mutex::new(open_reader(&store.path)?),
        }));
        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// One pass over chat.db; see [`ingest`].
    pub fn ingest(
        &self,
        chat_db: &rusqlite::Connection,
        names: &Names,
    ) -> Result<IngestOutcome, StoreError> {
        let connections = self.connections()?;
        let mut writer = lock(&connections.writer);
        ingest::run(&mut writer, chat_db, names)
    }

    /// For the indexer: writes that are not part of ingest.
    pub fn write<T>(
        &self,
        change: impl FnOnce(&mut SqliteConnection) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let connections = self.connections()?;
        let mut writer = lock(&connections.writer);
        change(&mut writer)
    }

    pub fn read<T>(
        &self,
        query: impl FnOnce(&mut SqliteConnection) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let connections = self.connections()?;
        let mut reader = lock(&connections.reader);
        query(&mut reader)
    }

    /// Runs `change` on the file while nothing in this process has it open; everyone else waits.
    /// The indexer is another process: stop it first.
    pub fn while_closed<T>(
        &self,
        change: impl FnOnce(&Path) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let mut slot = lock(&self.connections);
        if let Some(connections) = slot.take() {
            let deadline = Instant::now() + CLOSE_TIMEOUT;
            // Closing late would make SQLite delete the write-ahead log of the file that replaced it.
            while Arc::strong_count(&connections) > 1 {
                if Instant::now() > deadline {
                    *slot = Some(connections);
                    return Err(StoreError::Busy);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            // Closing doesn't always do this, and `change` may drop the write-ahead log.
            let _ = lock(&connections.writer).batch_execute("PRAGMA wal_checkpoint(TRUNCATE)");
        }
        *lock(&self.failed_upgrade) = None;
        change(&self.path)
    }

    pub fn delete(&self) -> Result<(), StoreError> {
        self.while_closed(|path| {
            remove_files(&backup::incoming(path))?;
            remove_files(path)
        })
    }

    /// While sealed, nothing opens the file.
    pub fn set_sealed(&self, sealed: bool) {
        self.sealed.store(sealed, Ordering::Relaxed);
    }

    fn connections(&self) -> Result<Arc<Connections>, StoreError> {
        self.connections_at(Instant::now())
    }

    fn connections_at(&self, now: Instant) -> Result<Arc<Connections>, StoreError> {
        let mut slot = lock(&self.connections);
        if self.sealed.load(Ordering::Relaxed) {
            return Err(StoreError::Sealed);
        }
        if let Some(connections) = slot.as_ref() {
            return Ok(connections.clone());
        }
        let mut failed = lock(&self.failed_upgrade);
        if let Some((at, reason)) = failed.as_ref() {
            if now.saturating_duration_since(*at) < UPGRADE_RETRY {
                return Err(StoreError::Migration(reason.clone().into()));
            }
        }
        let opened = open_connections(&self.path);
        *failed = match &opened {
            Err(StoreError::Migration(reason)) => Some((Instant::now(), reason.to_string())),
            _ => None,
        };
        let connections = Arc::new(opened?);
        *slot = Some(connections.clone());
        Ok(connections)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn open_connections(path: &Path) -> Result<Connections, StoreError> {
    if let Some(parent) = path.parent() {
        private_fs::create_dir(parent)?;
    }
    let migrations = migrate::embedded()?;
    let writer = if let Some(current) = open_current(path, &migrations)? {
        current
    } else {
        remove_files(path)?;
        create(path, &migrations)?
    };

    Ok(Connections {
        writer: Mutex::new(writer),
        reader: Mutex::new(open_reader(path)?),
    })
}

/// `None` when the file is missing, a link, not a database, or not a store that can be upgraded.
fn open_current(
    path: &Path,
    migrations: &Migrations,
) -> Result<Option<SqliteConnection>, StoreError> {
    if !path.exists() || path.is_symlink() {
        return Ok(None);
    }
    match open_migrated(path, migrations) {
        Err(error)
            if matches!(
                error.sqlite_code(),
                Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt)
            ) =>
        {
            Ok(None)
        }
        opened => opened,
    }
}

fn open_migrated(
    path: &Path,
    migrations: &Migrations,
) -> Result<Option<SqliteConnection>, StoreError> {
    match migrate::version(path, migrations)? {
        Some(Version::Current) => {}
        Some(Version::Outdated) => migrate::run(path, migrations)?,
        Some(Version::TooNew) => return Err(StoreError::TooNew),
        None => return Ok(None),
    }
    Ok(Some(open_writer(path)?))
}

fn create(path: &Path, migrations: &Migrations) -> Result<SqliteConnection, StoreError> {
    // SQLite gives `-wal` and `-shm` the mode of the database file.
    match private_fs::create_new(path) {
        Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => return Err(error.into()),
        _ => {}
    }
    migrate::run(path, migrations)?;
    open_writer(path)
}

fn remove_files(path: &Path) -> Result<(), StoreError> {
    for suffix in ["", "-wal", "-shm"] {
        private_fs::remove(&private_fs::with_suffix(path, suffix))?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod testing {
    use rusqlite::{params, Connection};

    use super::Store;

    pub const TEXT_INDEX_CHECK: &str = include_str!("text_index_check.sql");

    /// A second connection, for SQL the store itself has no use for.
    pub fn raw(store: &Store) -> Connection {
        Connection::open(store.path()).expect("open")
    }

    /// A pending chunk whose only message is at `at`.
    pub fn add_chunk(conn: &Connection, at: i64, content: &str) {
        conn.execute(
            "INSERT OR IGNORE INTO conversation
                (id, channel, external_account_id, external_conversation_id, last_activity_at)
             VALUES (1, 'imessage', 1, 'chat', 0)",
            [],
        )
        .expect("conversation");
        conn.execute(
            "INSERT INTO embedding_chunk (source_id, chunk_key, first_message_id, last_message_id,
                                          span_start_at, span_end_at, content)
             VALUES (1, '', ?1, ?1, ?1, ?1, ?2)",
            params![at, content],
        )
        .expect("chunk");
    }
}
