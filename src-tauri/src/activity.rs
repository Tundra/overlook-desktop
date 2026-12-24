//! "Recent AI access": what the server asked this Mac over the device link.
//! Kept on this Mac only, outside `overlook.db` (a rebuildable index), and never uploaded.

use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

pub const CAPACITY: usize = 200;
/// Not a request: the server changed who counts as added.
pub const PEOPLE_UPDATED: &str = "people.updated";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityEntry {
    /// Unix milliseconds.
    pub time: i64,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    pub result_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<usize>,
}

impl ActivityEntry {
    pub fn now(method: &str, query: Option<String>, result_count: usize) -> Self {
        Self {
            time: now_unix_ms(),
            method: method.to_owned(),
            query,
            result_count,
            added: None,
            removed: None,
        }
    }

    /// Counts only: which handles changed stays off the log.
    pub fn people_updated(added: usize, removed: usize) -> Self {
        Self {
            added: Some(added),
            removed: Some(removed),
            ..Self::now(PEOPLE_UPDATED, None, 0)
        }
    }
}

pub struct ActivityLog {
    path: PathBuf,
    /// Oldest first.
    entries: Mutex<VecDeque<ActivityEntry>>,
}

impl ActivityLog {
    pub fn load(path: PathBuf) -> Self {
        let mut entries: VecDeque<ActivityEntry> = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        while entries.len() > CAPACITY {
            entries.pop_front();
        }
        Self {
            path,
            entries: Mutex::new(entries),
        }
    }

    pub fn record(&self, entry: ActivityEntry) {
        let mut entries = self.lock();
        entries.push_back(entry);
        while entries.len() > CAPACITY {
            entries.pop_front();
        }
        // Written under the lock, so two replies cannot rename an older list over a newer one.
        if let Ok(bytes) = serde_json::to_vec(&*entries) {
            self.persist(&bytes);
        }
    }

    pub fn newest_first(&self) -> Vec<ActivityEntry> {
        self.lock().iter().rev().cloned().collect()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<ActivityEntry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn persist(&self, bytes: &[u8]) {
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let tmp = self.path.with_extension("json.tmp");
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(&tmp, &self.path);
        }
    }
}

#[allow(clippy::cast_possible_truncation)]
fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}
