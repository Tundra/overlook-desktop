//! Restarting the app, and what the launch after it should show. Tauri passes the old arguments on,
//! so an app started at login would come back hidden.

use tauri::{AppHandle, Manager, State};

use crate::state::{AgentState, Relaunch, StateStore};
use crate::sync::pairing::APP_VERSION;

/// An older record is from a restart that never finished.
const RELAUNCH_WINDOW_SECS: i64 = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub show_window: bool,
    /// Set when the user restarted into a new version.
    updated_to: Option<String>,
}

impl Launch {
    pub fn begin(store: &StateStore, starts_hidden: bool) -> Self {
        let relaunch = store.get().relaunch;
        if relaunch.is_some() {
            store.update(|s| s.relaunch = None);
        }
        let recent = relaunch.filter(|r| (0..=RELAUNCH_WINDOW_SECS).contains(&(now() - r.at)));
        Self::after(recent, starts_hidden, APP_VERSION)
    }

    fn after(relaunch: Option<Relaunch>, starts_hidden: bool, version: &str) -> Self {
        let Some(relaunch) = relaunch else {
            return Self {
                show_window: !starts_hidden,
                updated_to: None,
            };
        };
        let updated = relaunch.show_window && relaunch.from_version != version;
        Self {
            show_window: relaunch.show_window,
            updated_to: updated.then(|| version.to_owned()),
        }
    }
}

fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

/// The user's restart wins if a background one comes at the same time.
fn record(state: &mut AgentState, show_window: bool) {
    let already_shown = state.relaunch.as_ref().is_some_and(|r| r.show_window);
    state.relaunch = Some(Relaunch {
        show_window: show_window || already_shown,
        from_version: APP_VERSION.to_owned(),
        at: now(),
    });
}

/// Call off the main thread: there Tauri keeps the single-instance socket open, and the new
/// process could quit because it finds the old one.
pub fn restart(app: &AppHandle, show_window: bool) -> ! {
    app.state::<StateStore>().update(|s| record(s, show_window));
    app.restart()
}

#[tauri::command]
pub fn updated_version(launch: State<'_, Launch>) -> Option<String> {
    launch.updated_to.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relaunch(show_window: bool) -> Relaunch {
        Relaunch {
            show_window,
            from_version: "1.0.0".into(),
            at: now(),
        }
    }

    #[test]
    fn a_plain_launch_follows_its_arguments() {
        assert!(Launch::after(None, false, "1.0.0").show_window);
        assert!(!Launch::after(None, true, "1.0.0").show_window);
    }

    #[test]
    fn a_restart_by_the_user_shows_the_window_and_the_new_version() {
        let launch = Launch::after(Some(relaunch(true)), true, "1.1.0");
        assert!(launch.show_window);
        assert_eq!(launch.updated_to.as_deref(), Some("1.1.0"));
        assert_eq!(
            Launch::after(Some(relaunch(true)), true, "1.0.0").updated_to,
            None
        );
    }

    #[test]
    fn a_background_update_stays_in_the_background() {
        let launch = Launch::after(Some(relaunch(false)), false, "1.1.0");
        assert_eq!((launch.show_window, launch.updated_to), (false, None));
    }

    #[test]
    fn only_the_next_launch_sees_the_restart() {
        let dir = tempfile::tempdir().expect("dir");
        let store = StateStore::load(dir.path().join("state.json"));
        store.update(|s| s.relaunch = Some(relaunch(true)));
        let store = StateStore::load(dir.path().join("state.json"));
        assert!(Launch::begin(&store, true).show_window);
        let store = StateStore::load(dir.path().join("state.json"));
        assert!(!Launch::begin(&store, true).show_window);
    }

    #[test]
    fn a_restart_that_never_finished_does_not_hide_a_later_launch() {
        let dir = tempfile::tempdir().expect("dir");
        let store = StateStore::load(dir.path().join("state.json"));
        store.update(|s| {
            s.relaunch = Some(Relaunch {
                at: now() - RELAUNCH_WINDOW_SECS - 1,
                ..relaunch(false)
            });
        });
        assert!(Launch::begin(&store, false).show_window);
    }

    #[test]
    fn a_background_restart_does_not_hide_one_by_the_user() {
        let mut state = AgentState::default();
        record(&mut state, true);
        record(&mut state, false);
        assert!(state.relaunch.is_some_and(|r| r.show_window));
    }

    #[test]
    fn a_record_from_another_version_does_not_reset_the_state() {
        let state: AgentState =
            serde_json::from_str(r#"{"deviceToken":"t","relaunch":{"unknown":1}}"#).expect("state");
        assert_eq!(state.device_token.as_deref(), Some("t"));
    }
}
