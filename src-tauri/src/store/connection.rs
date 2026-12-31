//! Connections to the store. Neither kind creates a missing file.

use std::path::Path;
use std::time::Duration;

use diesel::connection::SimpleConnection;
use diesel::sqlite::SqliteConnection;
use diesel::{Connection, ConnectionError};

use super::{StoreError, BUSY_TIMEOUT};

pub(super) fn open_reader(path: &Path) -> Result<SqliteConnection, StoreError> {
    let mut conn = open(path, "ro", BUSY_TIMEOUT)?;
    conn.batch_execute("PRAGMA query_only = ON")?;
    Ok(conn)
}

pub(super) fn open_writer(path: &Path) -> Result<SqliteConnection, StoreError> {
    let mut conn = open(path, "rw", BUSY_TIMEOUT)?;
    conn.batch_execute(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;",
    )?;
    Ok(conn)
}

pub(super) fn open(
    path: &Path,
    mode: &str,
    busy_timeout: Duration,
) -> Result<SqliteConnection, StoreError> {
    let mut conn = SqliteConnection::establish(&url(path, mode)?)?;
    conn.batch_execute(&format!(
        "PRAGMA busy_timeout = {}",
        busy_timeout.as_millis()
    ))?;
    Ok(conn)
}

fn url(path: &Path, mode: &str) -> Result<String, ConnectionError> {
    let path = path
        .to_str()
        .ok_or_else(|| ConnectionError::BadConnection("the path is not valid text".into()))?;
    let escaped = path
        .replace('%', "%25")
        .replace('?', "%3f")
        .replace('#', "%23");
    Ok(format!("file:{escaped}?mode={mode}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    #[test]
    fn a_reader_cannot_write_and_neither_kind_creates_a_file() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("100% odd? name #1.db");
        assert!(open_reader(&path).is_err());
        assert!(open_writer(&path).is_err());
        assert!(!path.exists());

        drop(Store::open(&path).expect("store"));
        assert!(path.exists());
        let mut reader = open_reader(&path).expect("reader");
        for sql in [
            "UPDATE store_state SET feed_rev = 9",
            "PRAGMA query_only = OFF; UPDATE store_state SET feed_rev = 9",
        ] {
            assert!(reader.batch_execute(sql).is_err(), "{sql}");
        }
        open_writer(&path)
            .expect("writer")
            .batch_execute("UPDATE store_state SET feed_rev = 9")
            .expect("write");
    }
}
