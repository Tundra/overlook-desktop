//! Background auto-update. The server forwards `/download/desktop-latest.json`
//! to the manifest in the newest GitHub release. Updates are minisign-verified
//! by the updater plugin — independent of Apple code signing and notarization.
//! See `docs/data-flow.md`.

use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::Mutex;

use crate::sync::pairing::APP_VERSION;
use crate::{relaunch, tray};

/// Delayed so a login launch settles (network up, sync started) before we
/// touch the update endpoint.
const INITIAL_DELAY: Duration = Duration::from_secs(60);
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Emitted after an update is downloaded and installed while the window is
/// visible. Payload is the new version string; the UI offers a restart.
const UPDATE_READY_EVENT: &str = "update-ready";

/// Emitted when a check the user asked for finds an update. Payload is the new
/// version string; the UI asks whether to install it.
const UPDATE_AVAILABLE_EVENT: &str = "update-available";

/// The version on disk, once it is newer than the one running. Held while
/// installing, so two checks never write the app at the same time.
#[derive(Default)]
pub struct Installed(Mutex<Option<String>>);

pub fn start(app: AppHandle) {
    // Dev builds have no meaningful version and would clobber the running
    // binary; the endpoint is prod-only anyway.
    if tauri::is_dev() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(INITIAL_DELAY).await;
        loop {
            check_in_background(&app).await;
            tokio::time::sleep(CHECK_INTERVAL).await;
        }
    });
}

/// A check the user asked for: every outcome is shown, so the click is never a
/// silent no-op.
pub fn check_now(app: AppHandle) {
    if tauri::is_dev() {
        dialog(
            &app,
            MessageDialogKind::Info,
            "Update checks are disabled in dev builds.",
        );
        return;
    }
    tauri::async_runtime::spawn(async move {
        match find(&app).await {
            Ok(Some(update)) => {
                tray::show_main_window(&app);
                let _ = app.emit(UPDATE_AVAILABLE_EVENT, update.version);
            }
            Ok(None) => dialog(
                &app,
                MessageDialogKind::Info,
                &format!("You're up to date. Overlook {APP_VERSION} is the latest version."),
            ),
            Err(error) => dialog(
                &app,
                MessageDialogKind::Error,
                &format!("Could not check for updates:\n{error}"),
            ),
        }
    });
}

/// Restarts the app when done, so it only returns with an error.
#[tauri::command]
pub async fn install_update(app: AppHandle) -> Result<(), String> {
    if tauri::is_dev() {
        return Err("Updates are disabled in dev builds.".into());
    }
    let update = find(&app)
        .await?
        .ok_or("This update is no longer available.")?;
    install(&app, &update).await?;
    relaunch::restart(&app, true)
}

/// Check, and if an update exists install it immediately. Failures are only
/// logged: the next interval retries, and there is no user to report to.
async fn check_in_background(app: &AppHandle) {
    let update = match find(app).await {
        Ok(Some(update)) => update,
        Ok(None) => return,
        Err(error) => {
            eprintln!("update check failed: {error}");
            return;
        }
    };
    if let Err(error) = install(app, &update).await {
        eprintln!("update install failed: {error}");
        return;
    }

    let window_visible = app
        .get_webview_window("main")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false);

    if window_visible {
        // Don't yank the app out from under the user; let them restart.
        let _ = app.emit(UPDATE_READY_EVENT, update.version);
    } else {
        relaunch::restart(app, false);
    }
}

async fn find(app: &AppHandle) -> Result<Option<Update>, String> {
    let updater = app.updater().map_err(|e| e.to_string())?;
    let mut update = updater.check().await.map_err(|e| e.to_string())?;
    if let Some(update) = &mut update {
        update.timeout = Some(DOWNLOAD_TIMEOUT);
    }
    Ok(update)
}

async fn install(app: &AppHandle, update: &Update) -> Result<(), String> {
    let installed = app.state::<Installed>();
    let mut installed = installed.0.lock().await;
    if installed.as_ref() == Some(&update.version) {
        return Ok(());
    }
    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(|e| e.to_string())?;
    *installed = Some(update.version.clone());
    Ok(())
}

fn dialog(app: &AppHandle, kind: MessageDialogKind, message: &str) {
    app.dialog()
        .message(message)
        .title("Overlook")
        .kind(kind)
        .show(|_| {});
}
