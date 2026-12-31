use overlook_lib::store::Store;
use rusqlite::Connection;

/// A second connection to a store, for SQL the store itself has no use for.
pub fn open(store: &Store) -> Connection {
    Connection::open(store.path()).expect("open store")
}
