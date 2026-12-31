#[cfg(target_os = "macos")]
mod access_guide;
pub mod activity;
pub mod addressbook;
pub mod autostart;
pub mod chatdb;
pub mod data_dir;
pub mod embed;
pub mod feeds;
pub mod link;
pub mod local_data;
pub mod people;
pub mod permissions;
pub mod platform;
pub mod private_fs;
pub mod relaunch;
pub mod rules;
pub mod server;
pub mod sources;
pub mod state;
pub mod store;
pub mod sync;
pub mod tray;
pub mod tray_indicator;
pub mod uninstall;
pub mod updates;

use std::sync::Arc;
#[cfg(target_os = "macos")]
use std::time::Duration;

use activity::{ActivityEntry, ActivityLog};
use chatdb::{Conversation, DbStatus, Message};
use data_dir::DataDir;
use embed::supervisor::{IndexRuntime, IndexStatus};
#[cfg(target_os = "macos")]
use permissions::AccessState;
use permissions::PermissionStatus;
use relaunch::Launch;
use serde::Serialize;
use state::{AiVisibility, StateStore};
use sync::api::AccountInfo;
use sync::pairing::{PairingInfo, PairingSession};
use sync::SyncStatus;
use tauri::window::Color;
#[cfg(target_os = "macos")]
use tauri::RunEvent;
use tauri::{App, AppHandle, Emitter, Manager, Theme, WindowEvent};

/// Tauri commands must return a serializable error, so surface the message.
/// `ChatDbError`'s `Display` text is written to be shown to a human as-is.
type CommandResult<T> = Result<T, String>;

/// How often the background watcher re-probes Full Disk Access. Cheap (one
/// `open(2)`), and fast enough that a revoked grant is reported while the user
/// still remembers flipping the switch.
#[cfg(target_os = "macos")]
const PERMISSION_POLL: Duration = Duration::from_secs(3);

/// Emitted whenever the Full Disk Access state changes. Payload is
/// `PermissionStatus`.
#[cfg(target_os = "macos")]
const PERMISSION_EVENT: &str = "permission-changed";

/// Emitted as the drag guide moves on: `dropped`, `refused` or `closed`.
#[cfg(target_os = "macos")]
const ACCESS_GUIDE_EVENT: &str = "access-guide";

/// Emitted when the launch-time account backfill lands. Payload is `AccountInfo`.
const ACCOUNT_EVENT: &str = "account-changed";

#[cfg(not(target_os = "macos"))]
const IMESSAGE_UNSUPPORTED: &str = "iMessage is only available on macOS";

#[derive(Debug, Clone, Serialize)]
struct Capabilities {
    os: &'static str,
    imessage: bool,
    /// False in dev builds, which have no app to remove.
    uninstall: bool,
}

#[tauri::command]
fn capabilities() -> Capabilities {
    Capabilities {
        os: if cfg!(target_os = "macos") {
            "macos"
        } else if cfg!(target_os = "windows") {
            "windows"
        } else {
            "linux"
        },
        imessage: cfg!(target_os = "macos"),
        uninstall: uninstall::available(),
    }
}

#[tauri::command(async)]
fn db_status() -> DbStatus {
    #[cfg(target_os = "macos")]
    {
        chatdb::queries::status(&chatdb::resolve_db_path())
    }
    #[cfg(not(target_os = "macos"))]
    {
        DbStatus {
            path: String::new(),
            accessible: false,
            message_count: 0,
            chat_count: 0,
            error: Some(IMESSAGE_UNSUPPORTED.into()),
        }
    }
}

/// Probe Full Disk Access, then fill in the one field `permissions` cannot know
/// on its own.
fn current_permission_status() -> PermissionStatus {
    let mut status = permissions::check(&chatdb::resolve_db_path());
    // Under `tauri dev` the Vite server belongs to the CLI, not to us. Relaunching
    // the binary makes the CLI exit and take the dev server with it, so the fresh
    // window loads a dead `devUrl` and renders blank. Packaged builds serve the
    // frontend from the bundle and restart cleanly.
    status.can_restart = !tauri::is_dev();
    status
}

#[tauri::command]
fn permission_status() -> PermissionStatus {
    current_permission_status()
}

/// Returns whether the drag guide was opened with it.
#[tauri::command]
fn open_full_disk_access_settings(app: AppHandle) -> CommandResult<bool> {
    // Probe first: macOS only lists an app under Full Disk Access once it has
    // actually attempted a protected read, so this makes the entry more likely
    // to already be there when System Settings opens.
    let _ = permissions::check(&chatdb::resolve_db_path());
    permissions::open_settings()?;
    Ok(show_access_guide(&app))
}

#[cfg(target_os = "macos")]
fn show_access_guide(app: &AppHandle) -> bool {
    let Some(bundle) = permissions::draggable_app() else {
        return false;
    };
    let handle = app.clone();
    app.run_on_main_thread(move || {
        let on_progress = move |progress| report_access_guide(&handle, progress);
        access_guide::show(&bundle, Box::new(on_progress));
    })
    .is_ok()
}

#[cfg(not(target_os = "macos"))]
fn show_access_guide(_app: &AppHandle) -> bool {
    false
}

/// The user moved on from the screen that opened the guide.
#[tauri::command]
fn close_access_guide(app: AppHandle) {
    #[cfg(target_os = "macos")]
    let _ = app.run_on_main_thread(|| {
        access_guide::hide();
    });
    #[cfg(not(target_os = "macos"))]
    let _ = app;
}

#[cfg(target_os = "macos")]
fn report_access_guide(app: &AppHandle, progress: access_guide::Progress) {
    use access_guide::Progress;

    let step = match progress {
        Progress::Dropped => "dropped",
        Progress::Refused => "refused",
        Progress::Dismissed | Progress::SettingsClosed => "closed",
    };
    let _ = app.emit(ACCESS_GUIDE_EVENT, step);
    // They came from this window, and it now shows what to do next.
    if progress == Progress::SettingsClosed {
        tray::show_main_window(app);
    }
}

/// Relaunch. Granting Full Disk Access generally does not reach an already
/// running process — TCC binds the decision at launch — so this is the last step
/// of onboarding.
#[tauri::command(async)]
fn restart_app(app: AppHandle) -> CommandResult<()> {
    if tauri::is_dev() {
        return Err(
            "Restart is unavailable under `tauri dev` — relaunching the binary \
            leaves the Vite dev server behind and the new window loads nothing. Quit the \
            app and run `bun run app` again."
                .into(),
        );
    }

    relaunch::restart(&app, true)
}

#[tauri::command(async)]
fn list_conversations(limit: Option<u32>) -> CommandResult<Vec<Conversation>> {
    #[cfg(target_os = "macos")]
    {
        let conn = chatdb::connect().map_err(|e| e.to_string())?;
        chatdb::queries::list_conversations(&conn, limit.unwrap_or(200), &addressbook::names())
            .map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = limit;
        Err(IMESSAGE_UNSUPPORTED.into())
    }
}

#[tauri::command(async)]
fn list_messages(
    chat_id: i64,
    limit: Option<u32>,
    offset: Option<u32>,
) -> CommandResult<Vec<Message>> {
    #[cfg(target_os = "macos")]
    {
        let conn = chatdb::connect().map_err(|e| e.to_string())?;
        chatdb::queries::list_messages(
            &conn,
            chat_id,
            limit.unwrap_or(100),
            offset.unwrap_or(0),
            &addressbook::names(),
        )
        .map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (chat_id, limit, offset);
        Err(IMESSAGE_UNSUPPORTED.into())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct BridgeStatus {
    paired: bool,
    server_url: Option<String>,
    device_id: Option<String>,
    hostname: String,
    account: Option<AccountInfo>,
    cloud_storage: bool,
    pause_indexing_on_battery: bool,
    ai_paused: bool,
    ai_visibility: AiVisibility,
    ai_visibility_chosen: bool,
    sync: SyncStatus,
}

fn bridge_status_snapshot(app: &AppHandle) -> BridgeStatus {
    let state = app.state::<StateStore>().get();
    BridgeStatus {
        paired: state.is_paired(),
        server_url: state.server_url,
        device_id: state.device_id,
        hostname: gethostname::gethostname().to_string_lossy().to_string(),
        account: state.account,
        cloud_storage: state.cloud_storage,
        pause_indexing_on_battery: state.pause_indexing_on_battery,
        ai_paused: state.ai_paused,
        ai_visibility: state.ai_visibility,
        ai_visibility_chosen: state.ai_visibility_chosen,
        sync: sync::current_status(app),
    }
}

#[tauri::command]
fn bridge_status(app: AppHandle) -> BridgeStatus {
    bridge_status_snapshot(&app)
}

#[tauri::command]
async fn pairing_start(app: AppHandle, server_url: String) -> CommandResult<PairingInfo> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || sync::pairing::start(&handle, &server_url))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn pairing_wait(app: AppHandle) -> CommandResult<BridgeStatus> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        sync::pairing::wait(&handle)?;
        // Before the window shows its switches: the account's settings replace the ones here.
        let _ = sync::push_access(&handle);
        Ok::<_, String>(())
    })
    .await
    .map_err(|e| e.to_string())??;
    autostart::enable_after_pairing(&app);
    sync::set_status(&app, |s| {
        s.revoked = false;
        s.error = None;
    });
    sync::request_sync(&app);
    // Also reconnects. Signing in may have reset the pause the menu bar shows.
    link::show_ai_paused(&app, app.state::<StateStore>().get().ai_paused);
    Ok(bridge_status_snapshot(&app))
}

#[tauri::command]
fn pairing_cancel(app: AppHandle) -> bool {
    app.state::<PairingSession>().cancel()
}

#[tauri::command]
fn sync_now(app: AppHandle) {
    sync::request_sync(&app);
}

#[tauri::command]
async fn set_cloud_storage(app: AppHandle, enabled: bool) -> CommandResult<BridgeStatus> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        sync::access::set_cloud_storage(&handle.state::<StateStore>(), enabled);
        let _ = sync::push_access(&handle);
        // After the push, so the first upload after turning it on is not refused.
        link::reconnect(&handle);
        if enabled {
            sync::request_sync(&handle);
        }
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(bridge_status_snapshot(&app))
}

#[tauri::command]
fn set_pause_indexing_on_battery(app: AppHandle, enabled: bool) -> BridgeStatus {
    app.state::<StateStore>()
        .update(|s| s.pause_indexing_on_battery = enabled);
    bridge_status_snapshot(&app)
}

#[tauri::command]
fn set_ai_paused(app: AppHandle, paused: bool) -> BridgeStatus {
    link::set_ai_paused(&app, paused);
    sync::push_access_soon(&app);
    bridge_status_snapshot(&app)
}

#[tauri::command]
fn set_ai_visibility(app: AppHandle, visibility: String) -> CommandResult<BridgeStatus> {
    let visibility = AiVisibility::parse(&visibility)
        .ok_or_else(|| format!("unknown AI visibility {visibility:?}"))?;
    app.state::<StateStore>()
        .update(|s| state::choose_ai_visibility(s, visibility));
    Ok(bridge_status_snapshot(&app))
}

/// Newest first.
#[tauri::command]
fn get_ai_activity(app: AppHandle) -> Vec<ActivityEntry> {
    app.state::<ActivityLog>().newest_first()
}

#[tauri::command]
async fn device_sources(app: AppHandle) -> CommandResult<serde_json::Value> {
    let state = app.state::<StateStore>().get();
    let (Some(server_url), Some(token)) = (state.server_url, state.device_token) else {
        return Err("not signed in".into());
    };
    let result = tauri::async_runtime::spawn_blocking(move || {
        sync::api::ServerClient::new(&server_url)?.sources(&token)
    })
    .await
    .map_err(|e| e.to_string())?;
    if matches!(&result, Err(error) if error == sync::api::REVOKED_ERROR) {
        sync::set_status(&app, |s| s.revoked = true);
    }
    result
}

#[tauri::command]
fn open_url(url: String) -> CommandResult<()> {
    if !platform::is_external_url(&url) {
        return Err("only web and email links can be opened".into());
    }
    platform::open_url(&url)
}

#[tauri::command]
fn index_status(app: AppHandle) -> IndexStatus {
    embed::supervisor::current_status(&app)
}

/// Surface the tray update-check path (with its dialogs) to the settings page.
#[tauri::command]
fn check_for_updates(app: AppHandle) {
    updates::check_now(app);
}

/// The webview is white until the page paints, which flashes on a dark desktop.
fn paint_dark_background(app: &App) {
    if let Some(window) = app.get_webview_window("main") {
        if matches!(window.theme(), Ok(Theme::Dark)) {
            let _ = window.set_background_color(Some(Color(0x14, 0x18, 0x21, 0xff)));
        }
    }
}

/// The account is stored at pairing; this recovers installs that paired before
/// `/api/device/me` existed. A 401 means the token was revoked server-side.
fn fetch_account_if_missing(app: AppHandle) {
    std::thread::spawn(move || {
        let state = app.state::<StateStore>().get();
        if state.account.is_some() {
            return;
        }
        let (Some(server_url), Some(token)) = (state.server_url, state.device_token) else {
            return;
        };
        let Ok(client) = sync::api::ServerClient::new(&server_url) else {
            return;
        };
        match client.me(&token) {
            Ok(account) => {
                app.state::<StateStore>()
                    .update(|s| s.account = Some(account.clone()));
                let _ = app.emit(ACCOUNT_EVENT, account);
            }
            Err(error) if error == sync::api::REVOKED_ERROR => {
                sync::set_status(&app, |s| s.revoked = true);
            }
            Err(_) => {}
        }
    });
}

/// Poll Full Disk Access and emit on every transition, so the UI can open
/// onboarding the moment access is lost and dismiss it the moment it returns.
#[cfg(target_os = "macos")]
fn watch_permission(app: AppHandle) {
    std::thread::spawn(move || {
        let mut previous = current_permission_status().state;

        loop {
            std::thread::sleep(PERMISSION_POLL);

            let status = current_permission_status();
            if status.state == previous {
                continue;
            }

            // Losing access mid-session is the one transition the user has no
            // reason to be watching the window for, so ask for their attention.
            // Everything else just updates the UI in place.
            if status.state == AccessState::Denied {
                tray::show_main_window(&app);
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.request_user_attention(Some(tauri::UserAttentionType::Critical));
                }
            }

            if status.state != AccessState::Denied {
                finish_access_guide(&app);
            }

            previous = status.state;
            let _ = app.emit(PERMISSION_EVENT, status);
        }
    });
}

/// Access arrived, so bring the user back from System Settings.
#[cfg(target_os = "macos")]
fn finish_access_guide(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if access_guide::hide() {
            tray::show_main_window(&handle);
        }
    });
}

/// Returns whether this launch shows the window.
fn manage_state(app: &App) -> CommandResult<bool> {
    let data = DataDir::locate()?;
    if let Err(error) = data.prepare() {
        eprintln!("could not make the data folder private: {error}");
    }
    let state = StateStore::load(data.state());
    let launch = Launch::begin(&state, std::env::args().any(|arg| arg == "--hidden"));
    let show_window = launch.show_window;
    app.manage(launch);
    app.manage(state);
    app.manage(Arc::new(store::Store::new(data.store())));
    app.manage(ActivityLog::load(data.activity()));
    app.manage(data);
    app.manage(local_data::StoreTurn::default());
    app.manage(PairingSession::default());
    app.manage(sync::SyncRuntime::default());
    app.manage(link::LinkRuntime::default());
    app.manage(IndexRuntime::default());
    app.manage(updates::Installed::default());
    Ok(show_window)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // The indexer and the query helper are this same executable, started by the app.
    if let Some(code) = embed::child::run_if_requested() {
        embed::signals::exit_child(code);
    }

    let mut builder = tauri::Builder::default();

    // The single-instance socket is keyed on the bundle identifier, which dev
    // shares with the packaged app — registering it in dev makes `tauri dev`
    // silently exit into the installed copy instead of launching.
    if !tauri::is_dev() {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            tray::show_main_window(app);
        }));
    }

    let app = builder
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--hidden"]),
        ))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let show_window = manage_state(app)?;

            tray::init(app)?;

            // The window is configured hidden.
            if show_window {
                paint_dark_background(app);
                tray::show_main_window(app.handle());
            } else {
                tray::hide_main_window(app.handle());
            }

            #[cfg(target_os = "macos")]
            autostart::repair_stale_launch_agent(app.handle());

            #[cfg(target_os = "macos")]
            watch_permission(app.handle().clone());
            fetch_account_if_missing(app.handle().clone());
            sync::start(app.handle().clone());
            link::start(app.handle().clone());
            embed::supervisor::start(app.handle().clone());
            updates::start(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                tray::hide_main_window(window.app_handle());
            }
        })
        .invoke_handler(tauri::generate_handler![
            capabilities,
            db_status,
            permission_status,
            open_full_disk_access_settings,
            close_access_guide,
            restart_app,
            check_for_updates,
            updates::install_update,
            relaunch::updated_version,
            list_conversations,
            list_messages,
            bridge_status,
            pairing_start,
            pairing_wait,
            pairing_cancel,
            local_data::sign_out,
            local_data::local_data_status,
            local_data::reveal_local_data,
            local_data::back_up_data,
            local_data::restore_data,
            uninstall::uninstall,
            sync_now,
            index_status,
            set_cloud_storage,
            set_pause_indexing_on_battery,
            set_ai_paused,
            set_ai_visibility,
            people::hidden_chats,
            people::set_chat_hidden_from_ai,
            people::set_person_hidden_from_ai,
            get_ai_activity,
            device_sources,
            open_url,
            people::list_people,
            people::add_person,
            autostart::autostart_status,
            autostart::set_autostart
        ])
        .build(tauri::generate_context!())
        .expect("error while running tauri application");
    #[cfg(target_os = "macos")]
    app.run(on_run_event);
    #[cfg(not(target_os = "macos"))]
    app.run(|_, _| {});
}

/// Opening the app again in Finder while only the menu bar icon shows.
#[cfg(target_os = "macos")]
fn on_run_event(app: &AppHandle, event: RunEvent) {
    if let RunEvent::Reopen { .. } = event {
        tray::show_main_window(app);
    }
}
