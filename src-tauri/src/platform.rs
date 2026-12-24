//! Small cross-OS shell helpers, so no platform branching leaks elsewhere.

/// Links the page may open; anything else could launch a local file or app.
pub fn is_external_url(url: &str) -> bool {
    ["http://", "https://", "mailto:"]
        .iter()
        .any(|scheme| url.starts_with(scheme))
}

pub fn open_url(url: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(target_os = "windows")]
    let mut command = {
        // Not `cmd /C start`: a shell would interpret characters in the address.
        let mut c = std::process::Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    };
    #[cfg(target_os = "linux")]
    let mut command = std::process::Command::new("xdg-open");

    command.arg(url).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
