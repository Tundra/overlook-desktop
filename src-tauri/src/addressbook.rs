//! Handle -> contact-name lookup from the macOS AddressBook databases.
//!
//! Read-only, best-effort: any failure (no Full Disk Access to the file, schema
//! drift, missing db) degrades to an empty map — directory entries then show
//! bare handles, but sync never fails because of names.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OpenFlags};

use crate::chatdb::handle;

/// Normalized handle -> display name.
pub type Names = HashMap<String, String>;

/// Contacts change rarely, and every conversation/message query wants the map.
const CACHE_TTL: Duration = Duration::from_secs(60);

const PHONE_QUERY: &str = "SELECT p.ZFULLNUMBER, r.ZFIRSTNAME, r.ZLASTNAME, r.ZORGANIZATION
   FROM ZABCDPHONENUMBER p
   JOIN ZABCDRECORD r ON r.Z_PK = p.ZOWNER
  WHERE p.ZFULLNUMBER IS NOT NULL";

const EMAIL_QUERY: &str = "SELECT e.ZADDRESS, r.ZFIRSTNAME, r.ZLASTNAME, r.ZORGANIZATION
   FROM ZABCDEMAILADDRESS e
   JOIN ZABCDRECORD r ON r.Z_PK = e.ZOWNER
  WHERE e.ZADDRESS IS NOT NULL";

/// All AddressBook database files: the main one plus per-source (iCloud etc.).
fn db_paths() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let root = home.join("Library/Application Support/AddressBook");

    let mut paths = vec![root.join("AddressBook-v22.abcddb")];
    if let Ok(sources) = std::fs::read_dir(root.join("Sources")) {
        for entry in sources.flatten() {
            paths.push(entry.path().join("AddressBook-v22.abcddb"));
        }
    }
    paths.into_iter().filter(|p| p.is_file()).collect()
}

fn full_name(
    first: Option<String>,
    last: Option<String>,
    organization: Option<String>,
) -> Option<String> {
    let joined = [first, last]
        .into_iter()
        .flatten()
        .map(|part| part.trim().to_string())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if !joined.is_empty() {
        return Some(joined);
    }
    organization
        .map(|org| org.trim().to_string())
        .filter(|org| !org.is_empty())
}

fn collect(conn: &Connection, query: &str, names: &mut HashMap<String, String>) {
    let Ok(mut stmt) = conn.prepare(query) else {
        return;
    };
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, Option<String>>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, Option<String>>(3)?,
        ))
    });
    let Ok(rows) = rows else {
        return;
    };
    for row in rows.flatten() {
        let (value, first, last, organization) = row;
        let Some(value) = value else { continue };
        let Some(name) = full_name(first, last, organization) else {
            continue;
        };
        names.entry(handle::normalize(&value)).or_insert(name);
    }
}

/// Cached [`handle_names`], so opening a conversation does not re-scan the
/// AddressBook. A rename shows up within [`CACHE_TTL`].
pub fn names() -> Arc<Names> {
    type Cache = OnceLock<Mutex<Option<(Instant, Arc<Names>)>>>;
    static CACHE: Cache = OnceLock::new();

    let mut slot = CACHE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    if let Some((read_at, cached)) = slot.as_ref() {
        if read_at.elapsed() < CACHE_TTL {
            return cached.clone();
        }
    }

    let fresh = Arc::new(handle_names());
    *slot = Some((Instant::now(), fresh.clone()));
    fresh
}

/// Normalized handle -> display name, merged across all AddressBook sources.
pub fn handle_names() -> Names {
    let mut names = HashMap::new();
    for path in db_paths() {
        let Ok(conn) = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY) else {
            continue;
        };
        if conn.pragma_update(None, "query_only", true).is_err() {
            continue;
        }
        collect(&conn, PHONE_QUERY, &mut names);
        collect(&conn, EMAIL_QUERY, &mut names);
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_person_name_over_organization() {
        assert_eq!(
            full_name(
                Some("Ada".into()),
                Some("Lovelace".into()),
                Some("Acme".into())
            ),
            Some("Ada Lovelace".into())
        );
        assert_eq!(
            full_name(None, None, Some("Acme".into())),
            Some("Acme".into())
        );
        assert_eq!(full_name(Some("  ".into()), None, None), None);
    }

    #[test]
    fn reads_names_from_a_synthetic_addressbook() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("AddressBook-v22.abcddb");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE ZABCDRECORD (Z_PK INTEGER PRIMARY KEY, ZFIRSTNAME TEXT, ZLASTNAME TEXT, ZORGANIZATION TEXT);
             CREATE TABLE ZABCDPHONENUMBER (Z_PK INTEGER PRIMARY KEY, ZOWNER INTEGER, ZFULLNUMBER TEXT);
             CREATE TABLE ZABCDEMAILADDRESS (Z_PK INTEGER PRIMARY KEY, ZOWNER INTEGER, ZADDRESS TEXT);
             INSERT INTO ZABCDRECORD VALUES (1, 'Ada', 'Lovelace', NULL);
             INSERT INTO ZABCDPHONENUMBER VALUES (1, 1, '(555) 123-4567');
             INSERT INTO ZABCDEMAILADDRESS VALUES (1, 1, 'Ada@Example.com');",
        )
        .unwrap();
        drop(conn);

        let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let mut names = HashMap::new();
        collect(&conn, PHONE_QUERY, &mut names);
        collect(&conn, EMAIL_QUERY, &mut names);

        assert_eq!(
            names.get("+15551234567").map(String::as_str),
            Some("Ada Lovelace")
        );
        assert_eq!(
            names.get("ada@example.com").map(String::as_str),
            Some("Ada Lovelace")
        );
    }
}
