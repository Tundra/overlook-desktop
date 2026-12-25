//! Launch-at-login. Enabled automatically on first pairing — that is the
//! moment the user has asked for continuous syncing — but never re-enabled
//! once the user has switched it off.

use tauri::{AppHandle, Manager};
use tauri_plugin_autostart::ManagerExt;

use crate::state::StateStore;

/// Under `tauri dev` the launch-agent plist would point at the ephemeral,
/// terminal-launched dev binary, so autostart is a packaged-build concern only.
fn available() -> bool {
    !tauri::is_dev()
}

pub fn enable_after_pairing(app: &AppHandle) {
    if !available() || app.state::<StateStore>().get().autostart_declined {
        return;
    }
    let _ = app.autolaunch().enable();
}

#[cfg(target_os = "macos")]
const LEGACY_PLIST_NAME: &str = "iMessage Reader.plist";

/// The LaunchAgent plist hardcodes the executable path, so renaming the binary
/// (0.6.6) or moving the bundle leaves an entry that reports enabled and never
/// launches. Rewrite it whenever it no longer points at this executable.
#[cfg(target_os = "macos")]
pub fn repair_stale_launch_agent(app: &AppHandle) {
    if !available() {
        return;
    }
    let Some(home) = dirs::home_dir() else {
        return;
    };
    let launch_agents = home.join("Library/LaunchAgents");
    let launcher = app.autolaunch();

    // The plist is named after the product, so the 0.8.0 rename from "iMessage Reader" orphaned it.
    let legacy = launch_agents.join(LEGACY_PLIST_NAME);
    if legacy.exists() {
        let _ = std::fs::remove_file(&legacy);
        let _ = launcher.enable();
        return;
    }

    if !launcher.is_enabled().unwrap_or(false) {
        return;
    }
    let Ok(exe) = std::env::current_exe().and_then(|p| p.canonicalize()) else {
        return;
    };
    let plist = launch_agents.join(format!("{}.plist", app.package_info().name));
    let Ok(contents) = std::fs::read_to_string(plist) else {
        return;
    };
    if !contents.contains(&format!("<string>{}</string>", exe.display())) {
        let _ = launcher.disable();
        let _ = launcher.enable();
    }
}

/// For uninstalling. Does not count as the user declining it.
pub fn remove(app: &AppHandle) {
    let _ = app.autolaunch().disable();
}

#[tauri::command]
pub fn autostart_status(app: AppHandle) -> Option<bool> {
    if !available() {
        return None;
    }
    Some(app.autolaunch().is_enabled().unwrap_or(false))
}

#[tauri::command]
pub fn set_autostart(app: AppHandle, enabled: bool) -> Result<(), String> {
    if !available() {
        return Err("autostart is unavailable under `tauri dev`".into());
    }
    let launcher = app.autolaunch();
    let result = if enabled {
        launcher.enable()
    } else {
        launcher.disable()
    };
    result.map_err(|e| e.to_string())?;
    app.state::<StateStore>()
        .update(|s| s.autostart_declined = !enabled);
    Ok(())
}
