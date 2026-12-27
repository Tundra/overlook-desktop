//! Which server addresses the app accepts, and the HTTP client it reaches them with.

use std::time::Duration;

use reqwest::blocking::Client;
use reqwest::redirect::{Action, Attempt, Policy};
use reqwest::Url;

const MAX_REDIRECTS: usize = 5;
const PREVIOUS: &str = "https://crm.tundraspace.com";
const CURRENT: &str = "https://overlook.sh";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AddressError {
    #[error("That is not a valid server address.")]
    Invalid,
    #[error("The server address must start with https://. Plain http:// only works for a server on this Mac.")]
    Insecure,
    #[error("The server address must not contain a user name or password.")]
    Credentials,
    #[error("The server sent a sign-in link to a different address, so it was not opened.")]
    ForeignLink,
}

/// Checks a server address and returns its one spelling, without a trailing slash.
pub fn normalize(address: &str) -> Result<String, AddressError> {
    let url = parse(address)?;
    let address = url.as_str().trim_end_matches('/');
    // Device tokens from the previous domain are valid on the current one.
    Ok(if address == PREVIOUS {
        CURRENT
    } else {
        address
    }
    .to_owned())
}

fn parse(address: &str) -> Result<Url, AddressError> {
    let url = Url::parse(address).map_err(|_| AddressError::Invalid)?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(AddressError::Credentials);
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(AddressError::Invalid);
    }
    if !url.as_str().chars().all(is_plain) {
        return Err(AddressError::Invalid);
    }
    let this_mac = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    match url.scheme() {
        "https" => Ok(url),
        "http" if this_mac => Ok(url),
        _ => Err(AddressError::Insecure),
    }
}

/// A URL may hold shell syntax such as `$(…)`, and the address is shown inside commands to copy.
fn is_plain(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, ':' | '/' | '-' | '.' | '_' | '~' | '[' | ']')
}

/// A page the server names, relative or absolute, as long as it is on that server.
pub fn page(server: &str, link: &str) -> Result<String, AddressError> {
    let server = parse(server)?;
    let page = server.join(link).map_err(|_| AddressError::Invalid)?;
    if page.origin() == server.origin() {
        Ok(page.into())
    } else {
        Err(AddressError::ForeignLink)
    }
}

/// For requests with a token: reqwest would forward `x-device-token` to any host on a redirect.
pub fn http_client(timeout: Duration) -> reqwest::Result<Client> {
    Client::builder()
        .timeout(timeout)
        .redirect(Policy::custom(stay_on_origin))
        .build()
}

fn stay_on_origin(attempt: Attempt<'_>) -> Action {
    let same_origin = attempt
        .previous()
        .last()
        .is_some_and(|from| from.origin() == attempt.url().origin());
    if same_origin && attempt.previous().len() <= MAX_REDIRECTS {
        attempt.follow()
    } else {
        attempt.stop()
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    use super::*;

    #[test]
    fn https_is_accepted_anywhere_and_http_only_on_this_mac() {
        for (address, expected) in [
            ("https://overlook.sh", "https://overlook.sh"),
            (" https://Overlook.sh:443// ", "https://overlook.sh"),
            (
                "https://example.com:8443/crm/",
                "https://example.com:8443/crm",
            ),
            ("http://localhost:3002", "http://localhost:3002"),
            ("http://127.0.0.1:3002/", "http://127.0.0.1:3002"),
            ("http://[::1]:3002", "http://[::1]:3002"),
        ] {
            assert_eq!(normalize(address).as_deref(), Ok(expected), "{address}");
        }
        for address in [
            "http://overlook.sh",
            "http://192.168.1.5:3002",
            "http://localhost.example.com",
            "http://127.0.0.1.example.com",
            "ftp://overlook.sh",
            "file:///etc/passwd",
        ] {
            assert_eq!(normalize(address), Err(AddressError::Insecure), "{address}");
        }
        for address in [
            "",
            "overlook.sh",
            "httpfoo",
            "https://",
            "https://a.com/?x=1",
        ] {
            assert!(normalize(address).is_err(), "{address}");
        }
    }

    #[test]
    fn an_address_with_shell_syntax_is_refused() {
        for address in [
            "https://evil.example/$(uname)/",
            "https://$(uname).evil.example",
            "https://a`b.evil.example",
            "https://a'b;c&d.evil.example",
            "https://evil.example/a'b",
            "https://evil.example/a b",
            "https://evil.example/a;b",
            "https://evil.example/a|b",
            "https://evil.example/a&b",
            "https://evil.example/`uname`",
            "https://evil.example/a%27b",
        ] {
            assert_eq!(normalize(address), Err(AddressError::Invalid), "{address}");
        }
        assert_eq!(
            normalize("https://bücher.example/~crm_v2").as_deref(),
            Ok("https://xn--bcher-kva.example/~crm_v2")
        );
    }

    #[test]
    fn credentials_in_the_address_are_refused() {
        for address in [
            "https://user@overlook.sh",
            "https://user:pass@overlook.sh",
            "http://localhost:3002@example.com",
        ] {
            assert_eq!(
                normalize(address),
                Err(AddressError::Credentials),
                "{address}"
            );
        }
    }

    #[test]
    fn the_previous_domain_becomes_the_current_one() {
        assert_eq!(normalize(PREVIOUS).as_deref(), Ok(CURRENT));
        assert_eq!(
            normalize("https://CRM.tundraspace.com/").as_deref(),
            Ok(CURRENT)
        );
    }

    #[test]
    fn a_sign_in_page_must_be_on_the_server() {
        let server = "https://overlook.sh";
        for link in ["/device?code=A", "https://overlook.sh/device?code=A"] {
            assert_eq!(
                page(server, link).as_deref(),
                Ok("https://overlook.sh/device?code=A")
            );
        }
        for link in [
            "http://overlook.sh/device",
            "https://overlook.sh:8443/device",
            "https://overlook.sh.example.com/device",
            "https://example.com/device",
            "//example.com/device",
            "httpfoo:bar",
            "file:///Applications",
            "javascript:alert(1)",
        ] {
            assert_eq!(page(server, link), Err(AddressError::ForeignLink), "{link}");
        }
    }

    /// Answers every request with `reply` and records the request head.
    fn serve(reply: impl Fn(&str) -> String + Send + 'static) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().map_while(Result::ok) {
                let head: Vec<String> = BufReader::new(stream.try_clone().expect("clone"))
                    .lines()
                    .map_while(Result::ok)
                    .take_while(|line| !line.is_empty())
                    .collect();
                let reply = reply(&head[0]);
                log.lock().expect("log").push(head.join("\n"));
                let _ = write!(
                    stream,
                    "HTTP/1.1 {reply}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                );
            }
        });
        (base, seen)
    }

    fn get(url: &str) -> reqwest::StatusCode {
        http_client(Duration::from_secs(5))
            .expect("client")
            .get(url)
            .header("x-device-token", "secret")
            .send()
            .expect("send")
            .status()
    }

    #[test]
    fn a_redirect_to_another_origin_is_not_followed() {
        let (other, reached) = serve(|_| "200 OK".into());
        let (server, _) = serve(move |_| format!("308 Permanent Redirect\r\nlocation: {other}/"));
        assert_eq!(get(&server), 308);
        assert_eq!(*reached.lock().expect("log"), Vec::<String>::new());
    }

    #[test]
    fn a_redirect_within_the_origin_keeps_the_token() {
        let (server, seen) = serve(|head| {
            if head.contains("/new") {
                "200 OK".into()
            } else {
                "307 Temporary Redirect\r\nlocation: /new".into()
            }
        });
        assert_eq!(get(&server), 200);
        let seen = seen.lock().expect("log");
        assert_eq!(seen.len(), 2);
        assert!(seen[1].contains("x-device-token: secret"));
    }

    #[test]
    fn a_redirect_loop_ends() {
        let (server, seen) = serve(|_| "307 Temporary Redirect\r\nlocation: /again".into());
        assert_eq!(get(&server), 307);
        assert_eq!(seen.lock().expect("log").len(), MAX_REDIRECTS + 1);
    }
}
