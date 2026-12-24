//! Read-only access to the macOS Messages database (`chat.db`).
//!
//! Everything here is strictly read-only: we open with `SQLITE_OPEN_READ_ONLY`
//! *and* set `PRAGMA query_only`, so a bug cannot corrupt the user's live
//! message store.

pub mod handle;
pub mod models;
pub mod queries;
pub mod sync_queries;
pub mod time;
pub mod typedstream;

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};

pub use models::{Conversation, DbStatus, Message};

/// Override the database location. Point this at a copied fixture during
/// development to avoid the Full Disk Access dance entirely.
pub const DB_PATH_ENV: &str = "CHAT_DB_PATH";

#[derive(Debug, thiserror::Error)]
pub enum ChatDbError {
    #[error("chat.db not found at {0}")]
    NotFound(String),

    #[error(
        "Could not open {0}.\n\nThis is almost always macOS Full Disk Access. \
Grant it in System Settings > Privacy & Security > Full Disk Access, then \
restart this app.\n\nTo develop without granting access, copy the database \
and set {1}:\n  cp ~/Library/Messages/chat.db* desktop/fixtures/\n  \
{1}=desktop/fixtures/chat.db"
    )]
    AccessDenied(String, &'static str),

    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

/// Resolve the database path: `CHAT_DB_PATH` if set, else the real location.
pub fn resolve_db_path() -> PathBuf {
    if let Ok(raw) = std::env::var(DB_PATH_ENV) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    dirs::home_dir()
        .unwrap_or_default()
        .join("Library/Messages/chat.db")
}

/// Open the database read-only.
///
/// Note: `chat.db` runs in WAL mode. When copying it to a fixture you must copy
/// `chat.db-wal` and `chat.db-shm` too, or recent messages silently go missing.
pub fn open(path: &Path) -> Result<Connection, ChatDbError> {
    // Not `Path::exists()`: under TCC, `stat(2)` on a protected path fails with
    // `EPERM`, which `exists()` flattens into `false` — reporting "not found"
    // for a database that is really there, just denied.
    if let Err(err) = std::fs::metadata(path) {
        return Err(match err.kind() {
            std::io::ErrorKind::NotFound => ChatDbError::NotFound(path.display().to_string()),
            _ => ChatDbError::AccessDenied(path.display().to_string(), DB_PATH_ENV),
        });
    }

    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(
        |err| match err {
            rusqlite::Error::SqliteFailure(e, _)
                if e.code == rusqlite::ErrorCode::CannotOpen
                    || e.code == rusqlite::ErrorCode::PermissionDenied =>
            {
                ChatDbError::AccessDenied(path.display().to_string(), DB_PATH_ENV)
            }
            other => ChatDbError::Sqlite(other),
        },
    )?;

    // Belt and braces alongside the read-only open flag.
    conn.pragma_update(None, "query_only", true)?;
    Ok(conn)
}

/// Open the database at the resolved path.
pub fn connect() -> Result<Connection, ChatDbError> {
    open(&resolve_db_path())
}
