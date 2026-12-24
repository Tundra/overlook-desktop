//! The local message store: a derived SQLite index of chat.db that the device
//! link answers from.
//!
//! Nothing here depends on Tauri, so tests and headless binaries can drive it.

pub mod chunk;
pub mod feed;
pub mod ingest;
pub mod query;
mod schema;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rusqlite::types::Value;
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, TransactionBehavior};

use crate::addressbook::Names;
use crate::chatdb::ChatDbError;
pub use ingest::IngestOutcome;
use schema::{
    CHUNK_KEY_SCHEMA, CHUNK_REV_TRIGGERS, FEED_SCHEMA, META_CHUNK_REV, META_FEED_EPOCH,
    META_FEED_REV, META_SCHEMA_VERSION, META_WATERMARK, SCHEMA, SCHEMA_VERSION, UPGRADABLE_FROM,
};

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("local store: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("local store: {0}")]
    Io(#[from] std::io::Error),
    #[error("local store: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    ChatDb(#[from] ChatDbError),
}

/// WAL lets the link read from one connection while ingest writes on the other.
struct Connections {
    writer: Mutex<Connection>,
    reader: Mutex<Connection>,
}

pub struct Store {
    path: PathBuf,
    connections: Mutex<Option<Arc<Connections>>>,
}

impl Store {
    /// Opens on first use, so a failed open is retried instead of needing a restart.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            connections: Mutex::new(None),
        }
    }

    pub fn open(path: impl Into<PathBuf>) -> Result<Self, StoreError> {
        let store = Self::new(path);
        store.connections()?;
        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// One pass over chat.db; see [`ingest`].
    pub fn ingest(&self, chat_db: &Connection, names: &Names) -> Result<IngestOutcome, StoreError> {
        let connections = self.connections()?;
        let mut writer = lock(&connections.writer);
        ingest::run(&mut writer, chat_db, names)
    }

    /// For the indexer: writes that are not part of ingest.
    pub fn write<T>(
        &self,
        change: impl FnOnce(&mut Connection) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let connections = self.connections()?;
        let mut writer = lock(&connections.writer);
        change(&mut writer)
    }

    pub fn read<T>(
        &self,
        query: impl FnOnce(&Connection) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let connections = self.connections()?;
        let reader = lock(&connections.reader);
        query(&reader)
    }

    fn connections(&self) -> Result<Arc<Connections>, StoreError> {
        let mut slot = lock(&self.connections);
        if let Some(connections) = slot.as_ref() {
            return Ok(connections.clone());
        }
        let connections = Arc::new(open_connections(&self.path)?);
        *slot = Some(connections.clone());
        Ok(connections)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn open_connections(path: &Path) -> Result<Connections, StoreError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let writer = if let Some(current) = open_current(path)? {
        current
    } else {
        remove_files(path)?;
        create(path)?
    };

    let reader = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    reader.busy_timeout(BUSY_TIMEOUT)?;
    reader.pragma_update(None, "query_only", true)?;

    Ok(Connections {
        writer: Mutex::new(writer),
        reader: Mutex::new(reader),
    })
}

/// `None` when the file is missing, not a database, or from a schema version it cannot upgrade.
fn open_current(path: &Path) -> Result<Option<Connection>, StoreError> {
    if !path.exists() {
        return Ok(None);
    }
    let opened = open_writer(path).and_then(|mut conn| {
        let version = match schema_version(&conn)? {
            Some(version) if (UPGRADABLE_FROM..SCHEMA_VERSION).contains(&version) => {
                upgrade(&mut conn)?
            }
            version => version,
        };
        Ok((conn, version))
    });
    match opened {
        Ok((conn, Some(SCHEMA_VERSION))) => Ok(Some(conn)),
        Ok(_) => Ok(None),
        Err(rusqlite::Error::SqliteFailure(error, _))
            if matches!(
                error.code,
                ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

/// Returns the version the store is at afterwards. Immediate, so the indexer and the app opening
/// an old store at once upgrade it once.
fn upgrade(conn: &mut Connection) -> rusqlite::Result<Option<i64>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(from) = schema_version(&tx)? else {
        return Ok(None);
    };
    if !(UPGRADABLE_FROM..SCHEMA_VERSION).contains(&from) {
        return Ok(Some(from));
    }
    if from < 4 {
        tx.execute_batch(FEED_SCHEMA)?;
        tx.execute(
            "INSERT OR IGNORE INTO meta (key, value) VALUES (?1, lower(hex(randomblob(16)))), (?2, 0)",
            rusqlite::params![META_FEED_EPOCH, META_FEED_REV],
        )?;
    }
    if from < 5 {
        tx.execute_batch(CHUNK_KEY_SCHEMA)?;
        chunk::fill_keys(&tx)?;
        tx.execute_batch(CHUNK_REV_TRIGGERS)?;
        tx.execute(
            "INSERT OR IGNORE INTO meta (key, value) VALUES (?1, 0)",
            [META_CHUNK_REV],
        )?;
    }
    tx.execute(
        "UPDATE meta SET value = ?2 WHERE key = ?1",
        rusqlite::params![META_SCHEMA_VERSION, SCHEMA_VERSION],
    )?;
    tx.commit()?;
    Ok(Some(SCHEMA_VERSION))
}

fn create(path: &Path) -> rusqlite::Result<Connection> {
    let mut conn = open_writer(path)?;
    let tx = conn.transaction()?;
    tx.execute_batch(SCHEMA)?;
    tx.execute_batch(FEED_SCHEMA)?;
    tx.execute_batch(CHUNK_KEY_SCHEMA)?;
    tx.execute_batch(CHUNK_REV_TRIGGERS)?;
    tx.execute(
        "INSERT INTO meta (key, value) VALUES
            (?1, ?2), (?3, 0), (?4, lower(hex(randomblob(16)))), (?5, 0), (?6, 0)",
        rusqlite::params![
            META_SCHEMA_VERSION,
            SCHEMA_VERSION,
            META_WATERMARK,
            META_FEED_EPOCH,
            META_FEED_REV,
            META_CHUNK_REV
        ],
    )?;
    tx.commit()?;
    Ok(conn)
}

fn open_writer(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    Ok(conn)
}

fn schema_version(conn: &Connection) -> rusqlite::Result<Option<i64>> {
    let has_meta: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'meta')",
        [],
        |r| r.get(0),
    )?;
    if !has_meta {
        return Ok(None);
    }
    let value: Option<Value> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            [META_SCHEMA_VERSION],
            |r| r.get(0),
        )
        .optional()?;
    Ok(match value {
        Some(Value::Integer(version)) => Some(version),
        _ => None,
    })
}

fn remove_files(path: &Path) -> Result<(), StoreError> {
    for suffix in ["", "-wal", "-shm"] {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        match fs::remove_file(PathBuf::from(file)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}
