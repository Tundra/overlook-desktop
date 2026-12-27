//! macOS Full Disk Access (FDA) detection and onboarding helpers.
//!
//! `~/Library/Messages/` sits behind TCC. Unlike Contacts or Photos there is no
//! API to *request* Full Disk Access — macOS never prompts. All an app can do is
//! detect the state, walk the user to the right System Settings pane, and notice
//! when the grant is taken away again. That is what this module is.
//!
//! Two details drive the design:
//!
//! 1. **Denied looks like missing.** Without FDA, `stat(2)` on a protected path
//!    fails with `EPERM`, so a naive `Path::exists()` reports "file not found"
//!    for a database that is really there. We inspect the `io::ErrorKind`
//!    instead, and fall back to a second probe to tell "FDA granted but Messages
//!    was never used" apart from "FDA denied".
//! 2. **The grant usually needs a relaunch.** TCC evaluates the responsible
//!    process at launch, which is why System Settings offers "Quit & Reopen"
//!    when you flip the switch. We keep polling in case the running process does
//!    pick it up, and offer a restart button once the user has been there.

#[cfg(target_os = "macos")]
use std::io::ErrorKind;
use std::path::Path;
#[cfg(target_os = "macos")]
use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::process::Command;

use serde::Serialize;

/// Readable only with Full Disk Access. Used to distinguish "FDA is granted but
/// this Mac has no `chat.db`" from "FDA is denied", since both otherwise
/// present as an unreadable path.
#[cfg(target_os = "macos")]
const TCC_DB: &str = "Library/Application Support/com.apple.TCC/TCC.db";

/// System Settings deep links, newest pane identifier first. Sonoma and Ventura
/// renamed the pane; the older identifier still resolves on some versions, so we
/// try each in turn and keep the first that `open` accepts.
#[cfg(target_os = "macos")]
const SETTINGS_URLS: [&str; 2] = [
    "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_AllFiles",
    "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AccessState {
    /// `chat.db` is readable. Nothing to do.
    Granted,
    /// TCC is blocking us. Onboarding required.
    Denied,
    /// Full Disk Access is fine, but there is no `chat.db` on this Mac.
    DatabaseMissing,
    /// `CHAT_DB_PATH` points somewhere outside the protected directory, so Full
    /// Disk Access is irrelevant. This is the fixture workflow used in dev.
    NotRequired,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionStatus {
    pub state: AccessState,
    /// The database path we probed.
    pub db_path: String,
    /// What the user must add to the Full Disk Access list — the `.app` bundle
    /// when packaged, the raw binary under `tauri dev`.
    pub grant_target: String,
    /// Basename of `grant_target`, for prose in the UI.
    pub grant_target_name: String,
    /// False under `tauri dev`, where the binary is ad-hoc signed and the grant
    /// is invalidated on every rebuild. The UI says so rather than letting the
    /// user think they did it wrong.
    pub is_bundled: bool,
    /// True when Gatekeeper runs the app from a randomized read-only copy
    /// (launched from a quarantined location like Downloads). FDA grants can
    /// never match the translocated path, so onboarding must say "move the app
    /// to Applications" instead of walking through System Settings.
    pub is_translocated: bool,
    /// Whether the in-app restart button is offered. Set by the Tauri layer —
    /// `check()` leaves it true, since it has no view of the runtime.
    pub can_restart: bool,
    /// Populated for unexpected IO failures (neither denied nor missing).
    pub error: Option<String>,
}

#[cfg(target_os = "macos")]
#[derive(Debug, PartialEq, Eq)]
enum Probe {
    Readable,
    Denied,
    Missing,
    Failed(String),
}

/// Open the file for reading and classify the failure.
///
/// This is also the only way to get listed in System Settings: macOS adds an app
/// to the Full Disk Access list (switched off) once it has actually attempted a
/// protected read, so probing before we send the user there makes the entry more
/// likely to be waiting for them.
#[cfg(target_os = "macos")]
fn probe(path: &Path) -> Probe {
    match std::fs::File::open(path) {
        Ok(_) => Probe::Readable,
        Err(err) => match err.kind() {
            ErrorKind::PermissionDenied => Probe::Denied,
            ErrorKind::NotFound => Probe::Missing,
            _ => Probe::Failed(err.to_string()),
        },
    }
}

#[cfg(target_os = "macos")]
fn tcc_db_path() -> PathBuf {
    dirs::home_dir().unwrap_or_default().join(TCC_DB)
}

/// True when the resolved path is inside the TCC-protected Messages directory.
/// A fixture copy elsewhere needs no permission at all.
#[cfg(target_os = "macos")]
fn is_protected(path: &Path) -> bool {
    let Some(home) = dirs::home_dir() else {
        return true;
    };
    path.starts_with(home.join("Library/Messages"))
}

/// What the user has to drag into the Full Disk Access list.
///
/// For a packaged app the executable lives at `Foo.app/Contents/MacOS/foo`, and
/// the grant belongs to the bundle — not the inner binary. Under `tauri dev`
/// there is no bundle, so the binary itself is the target.
#[cfg(target_os = "macos")]
fn grant_target(exe: &Path) -> PathBuf {
    for ancestor in exe.ancestors() {
        if ancestor.extension().and_then(|e| e.to_str()) == Some("app") {
            return ancestor.to_path_buf();
        }
    }

    exe.to_path_buf()
}

/// Gatekeeper path randomization: a quarantined app launched in place runs from
/// `/private/var/folders/.../AppTranslocation/<uuid>/d/Foo.app`, a new path per
/// launch, which no TCC grant can follow.
#[cfg(target_os = "macos")]
fn is_translocated(exe: &Path) -> bool {
    exe.components()
        .any(|component| component.as_os_str() == "AppTranslocation")
}

#[cfg(target_os = "macos")]
pub fn check(db_path: &Path) -> PermissionStatus {
    let exe = std::env::current_exe().unwrap_or_default();
    let target = grant_target(&exe);
    let is_bundled = target.extension().and_then(|e| e.to_str()) == Some("app");

    let mut status = PermissionStatus {
        state: AccessState::Granted,
        db_path: db_path.display().to_string(),
        grant_target_name: target.file_name().map_or_else(
            || target.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        ),
        grant_target: target.display().to_string(),
        is_bundled,
        is_translocated: is_translocated(&exe),
        can_restart: true,
        error: None,
    };

    if !is_protected(db_path) {
        status.state = AccessState::NotRequired;
        return status;
    }

    match probe(db_path) {
        Probe::Readable => status.state = AccessState::Granted,
        Probe::Denied => status.state = AccessState::Denied,
        Probe::Failed(err) => {
            status.state = AccessState::Denied;
            status.error = Some(err);
        }
        // No `chat.db` at the expected path. That is either a Mac that has never
        // run Messages, or TCC hiding the directory from us — the second probe
        // settles it.
        Probe::Missing => {
            status.state = match probe(&tcc_db_path()) {
                Probe::Readable => AccessState::DatabaseMissing,
                _ => AccessState::Denied,
            }
        }
    }

    status
}

/// Full Disk Access is a macOS concept; elsewhere nothing gates `chat.db`.
#[cfg(not(target_os = "macos"))]
pub fn check(db_path: &Path) -> PermissionStatus {
    PermissionStatus {
        state: AccessState::NotRequired,
        db_path: db_path.display().to_string(),
        grant_target: String::new(),
        grant_target_name: String::new(),
        is_bundled: false,
        is_translocated: false,
        can_restart: true,
        error: None,
    }
}

/// Open System Settings on the Full Disk Access pane.
#[cfg(target_os = "macos")]
pub fn open_settings() -> Result<(), String> {
    let mut last_error = String::from("System Settings did not accept the Privacy URL.");

    for url in SETTINGS_URLS {
        match Command::new("open").arg(url).status() {
            Ok(status) if status.success() => return Ok(()),
            Ok(status) => last_error = format!("`open {url}` exited with {status}"),
            Err(err) => last_error = format!("could not run `open`: {err}"),
        }
    }

    Err(last_error)
}

/// Reveal the app (or dev binary) in Finder.
#[cfg(target_os = "macos")]
pub fn reveal_grant_target() -> Result<(), String> {
    crate::platform::reveal_in_finder(&grant_target(&std::env::current_exe().unwrap_or_default()))
}

/// The app bundle to drop on the Full Disk Access list. None where a grant could not work: a dev
/// binary, or a temporary copy that macOS made.
#[cfg(target_os = "macos")]
pub fn draggable_app() -> Option<PathBuf> {
    draggable_bundle(&std::env::current_exe().ok()?)
}

#[cfg(target_os = "macos")]
fn draggable_bundle(exe: &Path) -> Option<PathBuf> {
    let target = grant_target(exe);
    let is_app = target.extension().is_some_and(|e| e == "app");
    (is_app && !is_translocated(exe)).then_some(target)
}

#[cfg(not(target_os = "macos"))]
pub fn open_settings() -> Result<(), String> {
    Err("Full Disk Access settings only exist on macOS".into())
}

#[cfg(not(target_os = "macos"))]
pub fn reveal_grant_target() -> Result<(), String> {
    Err("Full Disk Access settings only exist on macOS".into())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn readable_file_probes_as_readable() {
        let file = tempfile::NamedTempFile::new().unwrap();
        assert_eq!(probe(file.path()), Probe::Readable);
    }

    #[test]
    fn absent_file_probes_as_missing() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(probe(&dir.path().join("nope.db")), Probe::Missing);
    }

    #[test]
    fn unreadable_file_probes_as_denied() {
        use std::os::unix::fs::PermissionsExt;

        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::set_permissions(file.path(), std::fs::Permissions::from_mode(0o000)).unwrap();

        // Running as root would defeat the mode bits; skip rather than fail.
        if std::fs::File::open(file.path()).is_ok() {
            return;
        }

        assert_eq!(probe(file.path()), Probe::Denied);
    }

    #[test]
    fn fixture_paths_need_no_permission() {
        let dir = tempfile::tempdir().unwrap();
        let fixture = dir.path().join("chat.db");
        std::fs::write(&fixture, b"").unwrap();

        assert_eq!(check(&fixture).state, AccessState::NotRequired);
    }

    #[test]
    fn the_real_messages_path_is_protected() {
        let home = dirs::home_dir().unwrap();
        assert!(is_protected(&home.join("Library/Messages/chat.db")));
        assert!(!is_protected(&home.join("Downloads/chat.db")));
    }

    #[test]
    fn translocated_paths_are_detected() {
        assert!(is_translocated(Path::new(
            "/private/var/folders/0y/x/T/AppTranslocation/AA3D-12/d/Foo.app/Contents/MacOS/foo"
        )));
        assert!(!is_translocated(Path::new(
            "/Applications/Foo.app/Contents/MacOS/foo"
        )));
        assert!(!is_translocated(Path::new(
            "/Users/x/code/overlook/src-tauri/target/debug/foo"
        )));
    }

    #[test]
    fn only_an_installed_app_is_offered_for_dragging() {
        assert_eq!(
            draggable_bundle(Path::new("/Applications/Foo.app/Contents/MacOS/foo")),
            Some(PathBuf::from("/Applications/Foo.app"))
        );
        assert_eq!(draggable_bundle(Path::new("/tmp/target/debug/foo")), None);
        assert_eq!(
            draggable_bundle(Path::new(
                "/private/var/folders/0y/x/T/AppTranslocation/AA/d/Foo.app/Contents/MacOS/foo"
            )),
            None
        );
    }

    #[test]
    fn grant_target_is_the_bundle_when_packaged_and_the_binary_otherwise() {
        assert_eq!(
            grant_target(Path::new("/Applications/Foo.app/Contents/MacOS/foo")),
            Path::new("/Applications/Foo.app")
        );
        assert_eq!(
            grant_target(Path::new("/tmp/target/debug/foo")),
            Path::new("/tmp/target/debug/foo")
        );
    }
}
