//! Device feeds: named, revisioned lists the server pulls changes from.
//!
//! The Mac does not track mutations; [`reconcile`] diffs a full snapshot against the stored items.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use diesel::prelude::*;
use diesel::sqlite::SqliteConnection;
use diesel::upsert::excluded;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use super::schema::{source_feed_item, store_state};
use super::sql::new_epoch;
use super::StoreError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FeedHead {
    pub epoch: String,
    pub head: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FeedItem {
    pub key: String,
    pub rev: i64,
    pub hash: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FeedDigest {
    pub count: i64,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FeedPage {
    pub epoch: String,
    pub head: i64,
    pub items: Vec<FeedItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<FeedDigest>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reconciled {
    /// Whether the feed's head moved.
    pub moved: bool,
    /// Keys that were live and are now tombstones, sorted.
    pub tombstoned: Vec<String>,
}

/// A key listed twice keeps its last value.
pub fn reconcile(
    conn: &mut SqliteConnection,
    feed: &str,
    snapshot: impl IntoIterator<Item = (String, Value)>,
) -> Result<Reconciled, StoreError> {
    let wanted: BTreeMap<String, String> = snapshot
        .into_iter()
        .map(|(key, value)| (key, canonical_json(&value)))
        .collect();
    conn.immediate_transaction(|tx| apply(tx, feed, &wanted))
}

fn apply(
    tx: &mut SqliteConnection,
    feed: &str,
    wanted: &BTreeMap<String, String>,
) -> Result<Reconciled, StoreError> {
    let stored: HashMap<String, (String, bool)> = source_feed_item::table
        .filter(source_feed_item::feed.eq(feed))
        .select((
            source_feed_item::key,
            (source_feed_item::hash, source_feed_item::removed),
        ))
        .load(tx)?
        .into_iter()
        .collect();
    let start: i64 = store_state::table.select(store_state::feed_rev).first(tx)?;
    let mut rev = start;
    let mut tombstoned: Vec<String> = stored
        .iter()
        .filter(|(key, (_, removed))| !removed && !wanted.contains_key(*key))
        .map(|(key, _)| key.clone())
        .collect();
    tombstoned.sort();

    for (key, json) in wanted {
        let hash = item_hash(json);
        if matches!(stored.get(key), Some((stored_hash, false)) if *stored_hash == hash) {
            continue;
        }
        rev += 1;
        diesel::insert_into(source_feed_item::table)
            .values((
                source_feed_item::feed.eq(feed),
                source_feed_item::key.eq(key),
                source_feed_item::rev.eq(rev),
                source_feed_item::hash.eq(hash),
                source_feed_item::value.eq(json),
                source_feed_item::removed.eq(false),
            ))
            .on_conflict((source_feed_item::feed, source_feed_item::key))
            .do_update()
            .set((
                source_feed_item::rev.eq(excluded(source_feed_item::rev)),
                source_feed_item::hash.eq(excluded(source_feed_item::hash)),
                source_feed_item::value.eq(excluded(source_feed_item::value)),
                source_feed_item::removed.eq(false),
            ))
            .execute(tx)?;
    }
    for key in &tombstoned {
        rev += 1;
        diesel::update(source_feed_item::table.find((feed, key)))
            .set((
                source_feed_item::rev.eq(rev),
                source_feed_item::value.eq(None::<String>),
                source_feed_item::removed.eq(true),
            ))
            .execute(tx)?;
    }

    if rev == start {
        return Ok(Reconciled::default());
    }
    diesel::update(store_state::table)
        .set(store_state::feed_rev.eq(rev))
        .execute(tx)?;
    Ok(Reconciled {
        moved: true,
        tombstoned,
    })
}

/// For a new account: what the feeds held for the last one is not sent again, even as removals.
pub fn reset(conn: &mut SqliteConnection) -> Result<(), StoreError> {
    conn.immediate_transaction(|tx| {
        diesel::delete(source_feed_item::table).execute(tx)?;
        diesel::update(store_state::table)
            .set((
                store_state::feed_epoch.eq(new_epoch()),
                store_state::feed_rev.eq(0),
            ))
            .execute(tx)?;
        Ok(())
    })
}

pub fn head(conn: &mut SqliteConnection, feed: &str) -> Result<FeedHead, StoreError> {
    let head: Option<i64> = source_feed_item::table
        .filter(source_feed_item::feed.eq(feed))
        .select(diesel::dsl::max(source_feed_item::rev))
        .first(conn)?;
    Ok(FeedHead {
        epoch: epoch(conn)?,
        head: head.unwrap_or(0),
    })
}

/// Items with `rev > since`, oldest first; the digest comes with the page that reaches head.
pub fn changes(
    conn: &mut SqliteConnection,
    feed: &str,
    since: i64,
    limit: u32,
) -> Result<FeedPage, StoreError> {
    type Row = (String, i64, String, Option<String>, bool);
    // One read transaction, so head, items and digest come from the same snapshot.
    conn.transaction(|tx| {
        let FeedHead { epoch, head } = head(tx, feed)?;
        let rows: Vec<Row> = source_feed_item::table
            .filter(source_feed_item::feed.eq(feed))
            .filter(source_feed_item::rev.gt(since))
            .order(source_feed_item::rev)
            .limit(limit.into())
            .select((
                source_feed_item::key,
                source_feed_item::rev,
                source_feed_item::hash,
                source_feed_item::value,
                source_feed_item::removed,
            ))
            .load(tx)?;
        let items = rows
            .into_iter()
            .map(|(key, rev, hash, value, removed)| {
                Ok(FeedItem {
                    key,
                    rev,
                    hash,
                    value: value
                        .filter(|_| !removed)
                        .map(|json| serde_json::from_str(&json))
                        .transpose()?,
                    removed,
                })
            })
            .collect::<Result<Vec<_>, StoreError>>()?;
        let reached_head = items.last().map_or(true, |item| item.rev >= head);
        let digest = reached_head.then(|| digest(tx, feed)).transpose()?;
        Ok(FeedPage {
            epoch,
            head,
            items,
            digest,
        })
    })
}

/// SHA-256 over `key \t hash \n` of every live item in bytewise key order.
pub fn digest(conn: &mut SqliteConnection, feed: &str) -> Result<FeedDigest, StoreError> {
    let mut live: Vec<(String, String)> = source_feed_item::table
        .filter(source_feed_item::feed.eq(feed))
        .filter(source_feed_item::removed.eq(false))
        .select((source_feed_item::key, source_feed_item::hash))
        .load(conn)?;
    live.sort_unstable_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut hasher = Sha256::new();
    for (key, hash) in &live {
        hasher.update(key.as_bytes());
        hasher.update(b"\t");
        hasher.update(hash.as_bytes());
        hasher.update(b"\n");
    }
    Ok(FeedDigest {
        count: i64::try_from(live.len()).unwrap_or(i64::MAX),
        hash: hex(&hasher.finalize()),
    })
}

pub fn epoch(conn: &mut SqliteConnection) -> Result<String, StoreError> {
    Ok(store_state::table
        .select(store_state::feed_epoch)
        .first(conn)?)
}

pub fn item_hash(json: &str) -> String {
    hex(&Sha256::digest(json.as_bytes()))
}

/// Object keys sorted bytewise at every level, no whitespace: the same value always hashes the same.
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_unstable_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
            out.push('{');
            for (i, (key, item)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                write_canonical(item, out);
            }
            out.push('}');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

pub(super) fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_json_sorts_keys_at_every_level() {
        let a = json!({"b": 1, "a": {"z": [true, null], "y": "\"q\""}});
        let b: Value =
            serde_json::from_str(r#"{"a":{"y":"\"q\"","z":[true,null]},"b":1}"#).unwrap();
        assert_eq!(
            canonical_json(&a),
            r#"{"a":{"y":"\"q\"","z":[true,null]},"b":1}"#
        );
        assert_eq!(canonical_json(&a), canonical_json(&b));
    }

    #[test]
    fn item_hash_is_lowercase_hex_sha256() {
        assert_eq!(
            item_hash(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }
}
