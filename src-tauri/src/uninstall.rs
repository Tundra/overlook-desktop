//! Removes the app from its own settings. macOS tells an app nothing when it is dragged to the
//! Trash, so this is the only way that can also clean up.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};

use crate::activity::ActivityLog;
use crate::data_dir::DataDir;
use crate::embed::supervisor::IndexRuntime;
use crate::local_data::{self, Removal, StoreTurn};
use crate::state::StateStore;
use crate::store::Store;
use crate::{autostart, tray};

/// The menu bar asks the window to show its uninstall dialog.
const REQUESTED_EVENT: &str = "uninstall-requested";

pub fn request(app: &AppHandle) {
    tray::show_main_window(app);
    let _ = app.emit(REQUESTED_EVENT, ());
}

/// `None` for a bare binary, as under `tauri dev`.
fn bundle() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?.canonicalize().ok()?;
    bundle_of(&executable)
}

fn bundle_of(executable: &Path) -> Option<PathBuf> {
    executable
        .ancestors()
        .find(|path| path.extension().is_some_and(|extension| extension == "app"))
        .map(Path::to_path_buf)
}

pub fn available() -> bool {
    cfg!(target_os = "macos") && !tauri::is_dev() && bundle().is_some()
}

/// Quits the app when done, so it only returns with an error.
#[tauri::command]
pub async fn uninstall(
    app: AppHandle,
    delete_database: bool,
    delete_model: bool,
) -> Result<(), String> {
    if !available() {
        return Err("This build of Overlook can't uninstall itself.".into());
    }
    let removal = Removal {
        database: delete_database,
        model: delete_model,
    };
    tauri::async_runtime::spawn_blocking(move || run(&app, removal))
        .await
        .map_err(|e| e.to_string())?
}

fn run(app: &AppHandle, removal: Removal) -> Result<(), String> {
    let signed_out = local_data::unpair(app).map_or(true, |(server_url, token)| {
        local_data::unregister(&server_url, &token)
    });

    let turn = app.state::<StoreTurn>();
    let _turn = turn.change();
    let runtime = app.state::<IndexRuntime>();
    let _hold = runtime.hold()?;
    let removal = removal.with_missing(&local_data::status(
        &app.state::<Arc<Store>>(),
        &app.state::<DataDir>(),
    ));
    remove_data(app, removal)?;
    autostart::remove(app);

    let trashed = bundle().is_some_and(|path| move_to_trash(&path).is_ok());
    if let Some(note) = closing_note(signed_out, trashed) {
        app.dialog()
            .message(note)
            .title("Overlook")
            .kind(MessageDialogKind::Info)
            .blocking_show();
    }
    if !trashed {
        let _ = crate::permissions::reveal_grant_target();
    }
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
    if removal.is_everything() {
        remove_library_files(&app.config().identifier);
    }
    std::process::exit(0);
}

/// Sealed first: whatever is still running must not write the files again.
fn remove_data(app: &AppHandle, removal: Removal) -> Result<(), String> {
    let store = app.state::<Arc<Store>>();
    let data = app.state::<DataDir>();
    store.set_sealed(removal.database);
    let removed = local_data::remove_files(&store, &app.state::<ActivityLog>(), &data, removal)
        .and_then(|()| {
            if removal.is_everything() {
                data.remove_leftover().map_err(|e| e.to_string())?;
                app.state::<StateStore>()
                    .remove()
                    .map_err(|e| e.to_string())?;
                data.remove_if_empty();
            }
            Ok(())
        });
    if removed.is_err() {
        store.set_sealed(false);
    }
    removed
}

fn closing_note(signed_out: bool, trashed: bool) -> Option<String> {
    let mut notes = Vec::new();
    if !trashed {
        notes.push("macOS didn't let Overlook move itself to the Trash. Drag it there from the Finder window that opens next.");
    }
    if !signed_out {
        notes.push("Overlook couldn't reach its server, so your account still lists this Mac. You can remove it in Settings on overlook.sh.");
    }
    (!notes.is_empty()).then(|| notes.join("\n\n"))
}

#[cfg(target_os = "macos")]
fn move_to_trash(path: &Path) -> Result<(), String> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|e| e.localizedDescription().to_string())
}

#[cfg(not(target_os = "macos"))]
fn move_to_trash(_path: &Path) -> Result<(), String> {
    Err("only macOS has an app to move".into())
}

/// What macOS and the web view keep for the app outside its data folder.
fn remove_library_files(identifier: &str) {
    // Through `defaults`, because macOS would write its cached preferences back.
    let _ = Command::new("defaults")
        .args(["delete", identifier])
        .output();
    let Some(library) = dirs::home_dir().map(|home| home.join("Library")) else {
        return;
    };
    for path in library_files(&library, identifier) {
        let _ = if path.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
    }
}

fn library_files(library: &Path, identifier: &str) -> [PathBuf; 5] {
    [
        library.join("Caches").join(identifier),
        library.join("WebKit").join(identifier),
        library.join("HTTPStorages").join(identifier),
        library
            .join("Saved Application State")
            .join(format!("{identifier}.savedState")),
        library
            .join("Preferences")
            .join(format!("{identifier}.plist")),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_bundle_around_the_executable() {
        let installed = Path::new("/Applications/Overlook.app/Contents/MacOS/crm-desktop");
        assert_eq!(
            bundle_of(installed),
            Some(PathBuf::from("/Applications/Overlook.app"))
        );
        assert_eq!(bundle_of(Path::new("/src/target/debug/crm-desktop")), None);
    }

    #[test]
    fn every_library_path_is_the_apps_own() {
        let library = Path::new("/Users/ada/Library");
        for path in library_files(library, "com.example.app") {
            assert!(path.starts_with(library));
            let name = path.file_name().expect("name").to_string_lossy();
            assert!(name.starts_with("com.example.app"), "{name}");
        }
    }

    #[test]
    fn says_only_what_is_left_to_do() {
        assert_eq!(closing_note(true, true), None);
        assert!(closing_note(false, true).is_some_and(|note| !note.contains("Trash")));
        assert!(closing_note(true, false).is_some_and(|note| !note.contains("server")));
    }
}
