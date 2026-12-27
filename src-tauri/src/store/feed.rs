//! Device feeds: named, revisioned lists the server pulls changes from.
//!
//! The Mac does not track mutations; [`reconcile`] diffs a full snapshot against the stored items.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use rusqlite::{params, Connection, TransactionBehavior};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use super::schema::{META_FEED_EPOCH, META_FEED_REV};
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
    conn: &mut Connection,
    feed: &str,
    snapshot: impl IntoIterator<Item = (String, Value)>,
) -> Result<Reconciled, StoreError> {
    let wanted: BTreeMap<String, String> = snapshot
        .into_iter()
        .map(|(key, value)| (key, canonical_json(&value)))
        .collect();

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let stored: HashMap<String, (String, bool)> = {
        let mut stmt = tx.prepare("SELECT key, hash, removed FROM feed_item WHERE feed = ?1")?;
        let rows = stmt.query_map([feed], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?;
        rows.collect::<Result<_, _>>()?
    };
    let mut rev: i64 = tx.query_row(
        "SELECT value FROM meta WHERE key = ?1",
        [META_FEED_REV],
        |r| r.get(0),
    )?;
    let start = rev;
    let mut tombstoned: Vec<String> = stored
        .iter()
        .filter(|(key, (_, removed))| !removed && !wanted.contains_key(*key))
        .map(|(key, _)| key.clone())
        .collect();
    tombstoned.sort();

    {
        let mut upsert = tx.prepare(
            "INSERT INTO feed_item (feed, key, rev, hash, value, removed)
             VALUES (?1, ?2, ?3, ?4, ?5, 0)
             ON CONFLICT (feed, key) DO UPDATE
                SET rev = excluded.rev, hash = excluded.hash, value = excluded.value, removed = 0",
        )?;
        for (key, json) in &wanted {
            let hash = item_hash(json);
            if matches!(stored.get(key), Some((stored_hash, false)) if *stored_hash == hash) {
                continue;
            }
            rev += 1;
            upsert.execute(params![feed, key, rev, hash, json])?;
        }

        let mut tombstone = tx.prepare(
            "UPDATE feed_item SET rev = ?3, value = NULL, removed = 1 WHERE feed = ?1 AND key = ?2",
        )?;
        for key in &tombstoned {
            rev += 1;
            tombstone.execute(params![feed, key, rev])?;
        }
    }

    if rev == start {
        return Ok(Reconciled::default());
    }
    tx.execute(
        "UPDATE meta SET value = ?2 WHERE key = ?1",
        params![META_FEED_REV, rev],
    )?;
    tx.commit()?;
    Ok(Reconciled {
        moved: true,
        tombstoned,
    })
}

/// For a new account: what the feeds held for the last one is not sent again, even as removals.
pub fn reset(conn: &mut Connection) -> Result<(), StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute("DELETE FROM feed_item", [])?;
    tx.execute(
        "UPDATE meta SET value = lower(hex(randomblob(16))) WHERE key = ?1",
        [META_FEED_EPOCH],
    )?;
    tx.execute("UPDATE meta SET value = 0 WHERE key = ?1", [META_FEED_REV])?;
    tx.commit()?;
    Ok(())
}

pub fn head(conn: &Connection, feed: &str) -> Result<FeedHead, StoreError> {
    Ok(FeedHead {
        epoch: epoch(conn)?,
        head: conn.query_row(
            "SELECT COALESCE(MAX(rev), 0) FROM feed_item WHERE feed = ?1",
            [feed],
            |r| r.get(0),
        )?,
    })
}

/// Items with `rev > since`, oldest first; the digest comes with the page that reaches head.
pub fn changes(
    conn: &Connection,
    feed: &str,
    since: i64,
    limit: u32,
) -> Result<FeedPage, StoreError> {
    // One read transaction, so head, items and digest come from the same snapshot.
    let tx = conn.unchecked_transaction()?;
    let FeedHead { epoch, head } = head(&tx, feed)?;
    let items = {
        let mut stmt = tx.prepare(
            "SELECT key, rev, hash, value, removed FROM feed_item
              WHERE feed = ?1 AND rev > ?2 ORDER BY rev LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![feed, since, limit], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, bool>(4)?,
            ))
        })?;
        let mut items = Vec::new();
        for row in rows {
            let (key, rev, hash, value, removed) = row?;
            items.push(FeedItem {
                key,
                rev,
                hash,
                value: value
                    .filter(|_| !removed)
                    .map(|json| serde_json::from_str(&json))
                    .transpose()?,
                removed,
            });
        }
        items
    };
    let reached_head = items.last().map_or(true, |item| item.rev >= head);
    let digest = if reached_head {
        Some(digest(&tx, feed)?)
    } else {
        None
    };
    tx.finish()?;
    Ok(FeedPage {
        epoch,
        head,
        items,
        digest,
    })
}

/// SHA-256 over `key \t hash \n` of every live item in bytewise key order.
pub fn digest(conn: &Connection, feed: &str) -> Result<FeedDigest, StoreError> {
    let mut stmt =
        conn.prepare("SELECT key, hash FROM feed_item WHERE feed = ?1 AND removed = 0")?;
    let mut live = stmt
        .query_map([feed], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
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

pub fn epoch(conn: &Connection) -> Result<String, StoreError> {
    Ok(conn.query_row(
        "SELECT value FROM meta WHERE key = ?1",
        [META_FEED_EPOCH],
        |r| r.get(0),
    )?)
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
