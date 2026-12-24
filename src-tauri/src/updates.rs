//! Background auto-update against the static manifest the server hosts
//! (`/download/desktop-latest.json`). Updates are minisign-verified by the
//! updater plugin — independent of Apple code signing and notarization.
//! See `docs/data-flow.md`.

use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
use tauri_plugin_updater::UpdaterExt;

/// Delayed so a login launch settles (network up, sync started) before we
/// touch the update endpoint.
const INITIAL_DELAY: Duration = Duration::from_secs(60);
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

/// Emitted after an update is downloaded and installed while the window is
/// visible. Payload is the new version string; the UI offers a restart.
pub const UPDATE_READY_EVENT: &str = "update-ready";

pub fn start(app: AppHandle) {
    // Dev builds have no meaningful version and would clobber the running
    // binary; the endpoint is prod-only anyway.
    if tauri::is_dev() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(INITIAL_DELAY).await;
        loop {
            check(&app, false).await;
            tokio::time::sleep(CHECK_INTERVAL).await;
        }
    });
}

/// Tray-triggered check: unlike the background loop, every outcome is
/// surfaced in a dialog so the click is never a silent no-op.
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
        check(&app, true).await;
    });
}

/// Check, and if an update exists install it immediately. Background-loop
/// failures are only logged: the next interval retries, and there is no user
/// to report to.
async fn check(app: &AppHandle, interactive: bool) {
    let update = match app.updater() {
        Ok(updater) => updater.check().await,
        Err(error) => Err(error),
    };
    let update = match update {
        Ok(Some(update)) => update,
        Ok(None) => {
            if interactive {
                let version = app.package_info().version.to_string();
                dialog(
                    app,
                    MessageDialogKind::Info,
                    &format!("You're up to date — Overlook {version} is the latest version."),
                );
            }
            return;
        }
        Err(error) => {
            eprintln!("update check failed: {error}");
            if interactive {
                dialog(
                    app,
                    MessageDialogKind::Error,
                    &format!("Could not check for updates:\n{error}"),
                );
            }
            return;
        }
    };

    if let Err(error) = update.download_and_install(|_, _| {}, || {}).await {
        eprintln!("update install failed: {error}");
        if interactive {
            dialog(
                app,
                MessageDialogKind::Error,
                &format!("Could not install version {}:\n{error}", update.version),
            );
        }
        return;
    }

    let window_visible = app
        .get_webview_window("main")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false);

    if window_visible {
        // Don't yank the app out from under the user; let them restart.
        let _ = app.emit(UPDATE_READY_EVENT, update.version.clone());
    } else {
        app.restart();
    }
}

fn dialog(app: &AppHandle, kind: MessageDialogKind, message: &str) {
    app.dialog()
        .message(message)
        .title("Overlook")
        .kind(kind)
        .show(|_| {});
}
