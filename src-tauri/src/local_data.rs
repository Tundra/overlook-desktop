//! The files the app keeps on this Mac: how big they are, deleting them, and backing them up.

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
use time::macros::format_description;

use crate::activity::ActivityLog;
use crate::data_dir::DataDir;
use crate::embed::supervisor::IndexRuntime;
use crate::state::StateStore;
use crate::store::{backup, Store};
use crate::{chatdb, link, platform, private_fs, sync};

/// Replacing or deleting the store takes turns with reading Messages into it and with backups.
#[derive(Default)]
pub struct StoreTurn {
    ingest: Mutex<()>,
    backup: Mutex<()>,
}

impl StoreTurn {
    pub fn ingest(&self) -> MutexGuard<'_, ()> {
        self.ingest.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs beside ingest, which a long copy would hold up.
    pub fn backup(&self) -> MutexGuard<'_, ()> {
        self.backup.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn change(&self) -> (MutexGuard<'_, ()>, MutexGuard<'_, ()>) {
        (self.backup(), self.ingest())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalDataStatus {
    /// `None` when the database is there but can't be read, which must not look like no database.
    pub messages: Option<i64>,
    pub database_bytes: u64,
    pub model_bytes: u64,
}

pub fn status(store: &Store, data: &DataDir) -> LocalDataStatus {
    let model_bytes = fs::read_dir(data.models()).map_or(0, |entries| {
        entries
            .flatten()
            .filter_map(|entry| entry.metadata().ok())
            .map(|meta| meta.len())
            .sum()
    });
    let without_messages = LocalDataStatus {
        messages: Some(0),
        model_bytes,
        ..LocalDataStatus::default()
    };
    // Reading a store that is not there would create it.
    if !store.path().exists() {
        return without_messages;
    }
    let count = store.read(|conn| {
        let messages: i64 = conn.query_row("SELECT count(*) FROM message", [], |r| r.get(0))?;
        Ok(messages)
    });
    let messages = match count {
        Ok(0) => return without_messages,
        Ok(messages) => Some(messages),
        Err(_) => None,
    };
    let database_bytes = ["", "-wal", "-shm"]
        .iter()
        .filter_map(|suffix| fs::metadata(private_fs::with_suffix(store.path(), suffix)).ok())
        .map(|meta| meta.len())
        .sum();
    LocalDataStatus {
        messages,
        database_bytes,
        model_bytes,
    }
}

/// What the user ticked.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Removal {
    /// With the log of what AI asked, which quotes searches.
    pub database: bool,
    pub model: bool,
}

impl Removal {
    pub fn is_empty(self) -> bool {
        self == Self::default()
    }

    pub fn is_everything(self) -> bool {
        self.database && self.model
    }

    /// Everything, if what is not ticked is not on this Mac either.
    #[must_use]
    pub fn with_missing(self, status: &LocalDataStatus) -> Self {
        let everything = Self {
            database: self.database || status.messages == Some(0),
            model: self.model || status.model_bytes == 0,
        };
        if everything.is_everything() {
            everything
        } else {
            self
        }
    }
}

/// The caller holds the [`StoreTurn`] and has stopped the indexer.
pub fn remove_files(
    store: &Store,
    activity: &ActivityLog,
    data: &DataDir,
    removal: Removal,
) -> Result<(), String> {
    if removal.database {
        store.delete().map_err(|e| e.to_string())?;
        activity.clear().map_err(|e| e.to_string())?;
    }
    if removal.model {
        match fs::remove_dir_all(data.models()) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(error.to_string());
            }
            _ => {}
        }
    }
    Ok(())
}

/// Blocking. Sign out first, or the next sync builds the database again.
pub fn remove(app: &AppHandle, removal: Removal) -> Result<(), String> {
    if removal.is_empty() {
        return Ok(());
    }
    let turn = app.state::<StoreTurn>();
    let _turn = turn.change();
    let runtime = app.state::<IndexRuntime>();
    let _hold = runtime.hold()?;
    remove_files(
        &app.state::<Arc<Store>>(),
        &app.state::<ActivityLog>(),
        &app.state::<DataDir>(),
        removal,
    )
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// [`LocalDataStatus`] with where the files are, as shown to the user.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalDataReport {
    #[serde(flatten)]
    status: LocalDataStatus,
    database_path: String,
    model_path: String,
}

#[tauri::command(async)]
pub fn local_data_status(app: AppHandle) -> LocalDataReport {
    let data = app.state::<DataDir>();
    let home = dirs::home_dir();
    let shown = |path: &Path| platform::with_tilde(path, home.as_deref());
    LocalDataReport {
        status: status(&app.state::<Arc<Store>>(), &data),
        database_path: shown(&data.store()),
        model_path: shown(&data.models()),
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LocalFile {
    Database,
    Model,
}

#[tauri::command(async)]
pub fn reveal_local_data(app: AppHandle, file: LocalFile) -> Result<(), String> {
    let data = app.state::<DataDir>();
    platform::reveal_in_finder(&match file {
        LocalFile::Database => data.store(),
        LocalFile::Model => data.models(),
    })
}

/// Asks where to save. `None` when the user cancelled, otherwise the file's name.
#[tauri::command]
pub async fn back_up_data(app: AppHandle) -> Result<Option<String>, String> {
    blocking(move || {
        let Some(path) = app
            .dialog()
            .file()
            .set_title("Back up your message database")
            .set_file_name(default_name())
            .add_filter("Overlook backup", &[backup::EXTENSION])
            .blocking_save_file()
        else {
            return Ok(None);
        };
        let path = path.into_path().map_err(|e| e.to_string())?;
        let turn = app.state::<StoreTurn>();
        let _turn = turn.backup();
        backup::write(&app.state::<Arc<Store>>(), &path).map_err(|e| e.to_string())?;
        Ok(path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned()))
    })
    .await
}

fn default_name() -> String {
    let now = time::OffsetDateTime::now_utc();
    let date = now
        .format(format_description!("[year]-[month]-[day]"))
        .unwrap_or_default();
    format!("Overlook {date}.{}", backup::EXTENSION)
}

/// Asks for a backup and puts it in place of the store. False when the user cancelled.
#[tauri::command]
pub async fn restore_data(app: AppHandle) -> Result<bool, String> {
    blocking(move || {
        let Some(path) = app
            .dialog()
            .file()
            .set_title("Choose an Overlook backup")
            .add_filter("Overlook backup", &[backup::EXTENSION])
            .blocking_pick_file()
        else {
            return Ok(false);
        };
        restore(&app, &path.into_path().map_err(|e| e.to_string())?)?;
        Ok(true)
    })
    .await
}

fn restore(app: &AppHandle, from: &Path) -> Result<(), String> {
    let chat_db = chatdb::connect().map_err(|e| e.to_string())?;
    {
        let turn = app.state::<StoreTurn>();
        let _turn = turn.change();
        let runtime = app.state::<IndexRuntime>();
        let _hold = runtime.hold()?;
        backup::restore(&app.state::<Arc<Store>>(), from, &chat_db).map_err(|e| e.to_string())?;
        sync::forget_chunk_uploads(app);
    }
    // The feeds have a new epoch, which the server learns from the next `hello`.
    link::reconnect(app);
    sync::request_sync(app);
    Ok(())
}

/// Signs this Mac out at once, then deletes what was ticked. The window is on the sign-in screen by
/// then, so a failure gets its own message.
#[tauri::command]
pub async fn sign_out(
    app: AppHandle,
    delete_database: bool,
    delete_model: bool,
) -> Result<(), String> {
    let credentials = unpair(&app);
    // Best effort, so the server doesn't list a Mac that is gone.
    if let Some((server_url, token)) = credentials {
        std::thread::spawn(move || unregister(&server_url, &token));
    }
    let removal = Removal {
        database: delete_database,
        model: delete_model,
    };
    blocking(move || {
        if let Err(error) = remove(&app, removal) {
            app.dialog()
                .message(format!(
                    "You are signed out, but Overlook couldn't delete its files.\n\n{error}"
                ))
                .title("Overlook")
                .kind(MessageDialogKind::Error)
                .show(|_| {});
        }
        Ok(())
    })
    .await
}

/// Forgets the account on this Mac and returns what is needed to tell the server.
pub fn unpair(app: &AppHandle) -> Option<(String, String)> {
    let store = app.state::<StateStore>();
    let state = store.get();
    store.update(|s| *s = crate::state::unpaired(s));
    sync::request_sync(app);
    link::reconnect(app);
    state.server_url.zip(state.device_token)
}

/// Whether the server knows this Mac is gone.
pub fn unregister(server_url: &str, token: &str) -> bool {
    sync::api::ServerClient::new(server_url)
        .and_then(|client| client.unregister(token))
        .is_ok()
}
