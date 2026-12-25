//! Menu-bar residence: the app keeps syncing with the window closed, so the
//! tray is the only always-visible surface and the only way to actually quit.

use std::sync::{Mutex, PoisonError};

use tauri::image::Image;
use tauri::menu::{MenuBuilder, MenuItem, MenuItemBuilder, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Manager, Wry};

use crate::embed::supervisor::IndexStatus;
use crate::state::StateStore;
use crate::{link, sync, tray_indicator, uninstall, updates};

const TRAY_ID: &str = "main";
/// Larger than the menu bar needs, so the ring stays sharp on a Retina display.
const ICON: Image<'_> = tauri::include_image!("./icons/tray.png");

struct IndexIndicator {
    status_item: MenuItem<Wry>,
    /// The line and ring last shown; redrawing the icon every tick would be wasteful.
    shown: Mutex<Option<(String, Option<u8>)>>,
}

struct AiPauseItem(MenuItem<Wry>);

/// Reflects the search index in the menu bar: a ring on the icon, the tooltip and a menu line.
pub fn show_index_status(app: &AppHandle, status: &IndexStatus) {
    let Some(indicator) = app.try_state::<IndexIndicator>() else {
        return;
    };
    let next = (
        tray_indicator::status_line(status),
        tray_indicator::ring_percent(status),
    );
    let mut shown = indicator
        .shown
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if shown.as_ref() == Some(&next) {
        return;
    }
    let (line, ring) = &next;
    let _ = indicator.status_item.set_text(line);
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let ai_paused = app.state::<StateStore>().get().ai_paused;
        let _ = tray.set_tooltip(Some(tray_indicator::tooltip(line, ai_paused)));
        if shown.as_ref().map(|(_, ring)| ring) != Some(ring) {
            let icon = match ring {
                Some(percent) => Image::new_owned(
                    tray_indicator::with_ring(ICON.rgba(), ICON.width(), ICON.height(), *percent),
                    ICON.width(),
                    ICON.height(),
                ),
                None => ICON,
            };
            let _ = tray.set_icon_with_as_template(Some(icon), true);
        }
    }
    *shown = Some(next);
}

pub fn show_ai_paused(app: &AppHandle, paused: bool) {
    if let Some(item) = app.try_state::<AiPauseItem>() {
        let _ = item.0.set_text(tray_indicator::ai_pause_label(paused));
    }
    let line = app.try_state::<IndexIndicator>().and_then(|indicator| {
        let shown = indicator
            .shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        shown.as_ref().map(|(line, _)| line.clone())
    });
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let tooltip = match line {
            Some(line) => tray_indicator::tooltip(&line, paused),
            None if paused => "Overlook: AI access paused".into(),
            None => "Overlook".into(),
        };
        let _ = tray.set_tooltip(Some(tooltip));
    }
}

pub fn show_main_window(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Regular);
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// Close-to-tray: the window hides and the dock icon goes away (`Accessory`),
/// leaving the tray icon as the only evidence the agent is still running.
pub fn hide_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Accessory);
}

pub fn init(app: &App) -> tauri::Result<()> {
    let status_item = MenuItemBuilder::with_id("index-status", "Overlook")
        .enabled(false)
        .build(app)?;
    let ai_paused = app.state::<StateStore>().get().ai_paused;
    let ai_pause_item =
        MenuItemBuilder::with_id("ai-pause", tray_indicator::ai_pause_label(ai_paused))
            .build(app)?;
    let menu = MenuBuilder::new(app)
        .items(&[
            &status_item,
            &PredefinedMenuItem::separator(app)?,
            &MenuItemBuilder::with_id("open", "Open").build(app)?,
            &MenuItemBuilder::with_id("sync", "Sync Now").build(app)?,
            &ai_pause_item,
            &MenuItemBuilder::with_id("update", "Check for Updates").build(app)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItemBuilder::with_id("uninstall", "Uninstall Overlook…")
                .enabled(uninstall::available())
                .build(app)?,
            &MenuItemBuilder::with_id("quit", "Quit & Stop Syncing").build(app)?,
        ])
        .build()?;

    app.manage(IndexIndicator {
        status_item,
        shown: Mutex::new(None),
    });
    app.manage(AiPauseItem(ai_pause_item));

    TrayIconBuilder::with_id(TRAY_ID)
        .icon(ICON)
        .icon_as_template(true)
        .tooltip(if ai_paused {
            "Overlook: AI access paused"
        } else {
            "Overlook"
        })
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_main_window(app),
            "sync" => sync::request_sync(app),
            "ai-pause" => {
                let paused = app.state::<StateStore>().get().ai_paused;
                link::set_ai_paused(app, !paused);
            }
            "update" => updates::check_now(app.clone()),
            "uninstall" => uninstall::request(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        })
        .build(app)?;

    Ok(())
}
