//! Small cross-OS shell helpers, so no platform branching leaks elsewhere.

use std::path::Path;
use std::process::Command;

/// Links the page may open; anything else could launch a local file or app.
pub fn is_external_url(url: &str) -> bool {
    ["http://", "https://", "mailto:"]
        .iter()
        .any(|scheme| url.starts_with(scheme))
}

pub fn open_url(url: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let mut command = Command::new("open");
    #[cfg(target_os = "windows")]
    let mut command = {
        // Not `cmd /C start`: a shell would interpret characters in the address.
        let mut c = Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    };
    #[cfg(target_os = "linux")]
    let mut command = Command::new("xdg-open");

    command.arg(url).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

pub fn reveal_in_finder(path: &Path) -> Result<(), String> {
    let status = Command::new("open")
        .arg("-R")
        .arg(path)
        .status()
        .map_err(|e| format!("could not run `open`: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("`open -R {}` exited with {status}", path.display()))
    }
}

/// `path` as people write it, with `~` for the home folder.
pub fn with_tilde(path: &Path, home: Option<&Path>) -> String {
    home.and_then(|home| path.strip_prefix(home).ok())
        .map_or_else(
            || path.display().to_string(),
            |rest| format!("~/{}", rest.display()),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_paths_in_the_home_folder_get_a_tilde() {
        let home = Some(Path::new("/Users/ada"));
        assert_eq!(
            with_tilde(Path::new("/Users/ada/Library/x.db"), home),
            "~/Library/x.db"
        );
        assert_eq!(
            with_tilde(Path::new("/Users/adam/x.db"), home),
            "/Users/adam/x.db"
        );
        assert_eq!(with_tilde(Path::new("/tmp/x.db"), None), "/tmp/x.db");
    }

    #[test]
    fn only_web_and_email_links_are_external() {
        for url in [
            "http://localhost:3002",
            "https://overlook.sh/home",
            "mailto:support@overlook.sh?subject=Feedback",
        ] {
            assert!(is_external_url(url), "{url}");
        }
        for url in ["file:///etc/passwd", "/Applications", "-a Terminal", ""] {
            assert!(!is_external_url(url), "{url}");
        }
    }
}
