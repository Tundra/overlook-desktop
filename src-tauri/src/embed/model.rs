//! The embedding model file: fetched on first need, resumed after an
//! interruption, and only given its final name once the SHA-256 matches. The
//! process that loads it checks the hash again.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use reqwest::blocking::Client;
use reqwest::header::RANGE;
use reqwest::StatusCode;
use sha2::{Digest, Sha256};

use crate::private_fs;

#[derive(Debug, Clone, Copy)]
pub struct ModelSpec<'a> {
    pub file_name: &'a str,
    pub url: &'a str,
    pub sha256: &'a str,
    pub bytes: u64,
}

/// EmbeddingGemma 2, text model, 8-bit.
pub const EMBEDDING_GEMMA: ModelSpec<'static> = ModelSpec {
    file_name: "embeddinggemma-2-Q8_0.gguf",
    url: "https://huggingface.co/ggml-org/embeddinggemma-2-GGUF/resolve/6ea3e3a309d12a4779cfda98b8c19800d2d5da71/embeddinggemma-2-Q8_0.gguf",
    sha256: "2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135",
    bytes: 309_855_456,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Applies to the response headers and then to each read, so it bounds a stall, not the download.
const STALL_TIMEOUT: Duration = Duration::from_secs(60);
const BUFFER_BYTES: usize = 64 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("model download: {0}")]
    Http(String),
    #[error("model download: {0}")]
    Io(#[from] std::io::Error),
    #[error("model download stopped at {have} of {want} bytes")]
    Incomplete { have: u64, want: u64 },
    #[error("the downloaded model failed its integrity check")]
    HashMismatch,
    #[error("model download cancelled")]
    Cancelled,
}

pub fn path(dir: &Path, spec: &ModelSpec<'_>) -> PathBuf {
    dir.join(spec.file_name)
}

fn part_path(dir: &Path, spec: &ModelSpec<'_>) -> PathBuf {
    dir.join(format!("{}.part", spec.file_name))
}

/// The final name is only ever given to a verified file, so its size is enough to check.
pub fn is_present(dir: &Path, spec: &ModelSpec<'_>) -> bool {
    fs::metadata(path(dir, spec)).is_ok_and(|meta| meta.is_file() && meta.len() == spec.bytes)
}

/// Bytes already on disk, for showing progress before the download resumes.
pub fn downloaded_bytes(dir: &Path, spec: &ModelSpec<'_>) -> u64 {
    fs::metadata(part_path(dir, spec)).map_or(0, |meta| meta.len())
}

/// A network failure keeps the partial file for resuming; a failed verification deletes it.
pub fn download(
    dir: &Path,
    spec: &ModelSpec<'_>,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u64),
) -> Result<PathBuf, DownloadError> {
    let target = path(dir, spec);
    if is_present(dir, spec) {
        return Ok(target);
    }
    private_fs::create_dir(dir)?;
    let part = part_path(dir, spec);

    let mut have = fs::metadata(&part).map_or(0, |meta| meta.len());
    if have > spec.bytes {
        fs::remove_file(&part)?;
        have = 0;
    }
    if have < spec.bytes {
        have = fetch(&part, spec, have, cancel, &mut on_progress)?;
    }
    if have != spec.bytes {
        return Err(DownloadError::Incomplete {
            have,
            want: spec.bytes,
        });
    }

    verify(&part, spec)?;
    fs::rename(&part, &target)?;
    Ok(target)
}

/// Deletes a file that fails the check, so the next attempt downloads it again.
pub fn verify(file: &Path, spec: &ModelSpec<'_>) -> Result<(), DownloadError> {
    if sha256_hex(file)? == spec.sha256 {
        return Ok(());
    }
    fs::remove_file(file)?;
    Err(DownloadError::HashMismatch)
}

/// Appends to `part` from byte `have`. Returns the new length.
fn fetch(
    part: &Path,
    spec: &ModelSpec<'_>,
    mut have: u64,
    cancel: &AtomicBool,
    on_progress: &mut impl FnMut(u64),
) -> Result<u64, DownloadError> {
    let http = |error: reqwest::Error| DownloadError::Http(error.to_string());
    let client = Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(STALL_TIMEOUT)
        .build()
        .map_err(http)?;
    let mut request = client.get(spec.url);
    if have > 0 {
        request = request.header(RANGE, format!("bytes={have}-"));
    }
    let mut response = request.send().map_err(http)?;

    let mut file = match response.status() {
        StatusCode::PARTIAL_CONTENT => private_fs::append(part)?,
        // The server ignored the range and is sending the whole file.
        StatusCode::OK => {
            have = 0;
            private_fs::recreate(part)?
        }
        status => {
            if status == StatusCode::RANGE_NOT_SATISFIABLE {
                fs::remove_file(part)?;
            }
            return Err(DownloadError::Http(format!("server answered {status}")));
        }
    };

    let mut buffer = vec![0_u8; BUFFER_BYTES];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(DownloadError::Cancelled);
        }
        let read = match response.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            // What arrived stays on disk for the next attempt.
            Err(error) => return Err(DownloadError::Http(error.to_string())),
        };
        have += read as u64;
        if have > spec.bytes {
            drop(file);
            fs::remove_file(part)?;
            return Err(DownloadError::Http(
                "server sent more than the expected size".into(),
            ));
        }
        file.write_all(&buffer[..read])?;
        on_progress(have);
    }
    file.sync_all()?;
    Ok(have)
}

fn sha256_hex(path: &Path) -> Result<String, std::io::Error> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; BUFFER_BYTES];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    const FILE: &str = "model.gguf";

    /// Serves `body` to every request and records each request's range start.
    pub(crate) struct Server {
        pub(crate) url: String,
        pub(crate) ranges: Arc<Mutex<Vec<Option<usize>>>>,
    }

    pub(crate) fn serve(body: Vec<u8>, honor_range: bool) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("http://{}/model", listener.local_addr().expect("addr"));
        let ranges = Arc::new(Mutex::new(Vec::new()));
        let seen = ranges.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut range = None;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        range = value.trim().trim_end_matches('-').parse::<usize>().ok();
                    }
                }
                seen.lock().expect("ranges").push(range);
                let (status, from) = match range {
                    Some(from) if honor_range => ("206 Partial Content", from.min(body.len())),
                    _ => ("200 OK", 0),
                };
                let payload = &body[from..];
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(payload);
            }
        });
        Server { url, ranges }
    }

    pub(crate) fn body() -> Vec<u8> {
        (0..200_000_u32).flat_map(u32::to_le_bytes).collect()
    }

    pub(crate) fn hash(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    fn spec<'a>(url: &'a str, sha256: &'a str, bytes: usize) -> ModelSpec<'a> {
        ModelSpec {
            file_name: FILE,
            url,
            sha256,
            bytes: bytes as u64,
        }
    }

    fn run(dir: &Path, spec: &ModelSpec<'_>) -> Result<PathBuf, DownloadError> {
        download(dir, spec, &AtomicBool::new(false), |_| {})
    }

    #[test]
    fn downloads_verifies_and_reports_progress() {
        let dir = tempfile::tempdir().expect("dir");
        let body = body();
        let server = serve(body.clone(), true);
        let sha = hash(&body);
        let spec = spec(&server.url, &sha, body.len());

        assert!(!is_present(dir.path(), &spec));
        let mut last = 0;
        let path = download(dir.path(), &spec, &AtomicBool::new(false), |have| {
            assert!(have > last);
            last = have;
        })
        .expect("download");

        assert_eq!(last, body.len() as u64);
        assert_eq!(fs::read(&path).expect("read"), body);
        assert!(is_present(dir.path(), &spec));
        assert!(!part_path(dir.path(), &spec).exists());

        run(dir.path(), &spec).expect("second call");
        assert_eq!(server.ranges.lock().expect("ranges").len(), 1);
    }

    #[test]
    fn a_hash_mismatch_is_rejected_and_leaves_nothing_behind() {
        let dir = tempfile::tempdir().expect("dir");
        let body = body();
        let server = serve(body.clone(), true);
        let wrong = hash(b"something else");
        let spec = spec(&server.url, &wrong, body.len());

        assert!(matches!(
            run(dir.path(), &spec),
            Err(DownloadError::HashMismatch)
        ));
        assert!(!is_present(dir.path(), &spec));
        assert!(!part_path(dir.path(), &spec).exists());
    }

    #[test]
    fn an_interrupted_download_resumes_where_it_stopped() {
        let dir = tempfile::tempdir().expect("dir");
        let body = body();
        let server = serve(body.clone(), true);
        let sha = hash(&body);
        let spec = spec(&server.url, &sha, body.len());
        fs::write(part_path(dir.path(), &spec), &body[..300_000]).expect("part");
        assert_eq!(downloaded_bytes(dir.path(), &spec), 300_000);

        let path = run(dir.path(), &spec).expect("download");
        assert_eq!(fs::read(path).expect("read"), body);
        assert_eq!(*server.ranges.lock().expect("ranges"), [Some(300_000)]);
    }

    #[test]
    fn a_server_without_range_support_restarts_the_download() {
        let dir = tempfile::tempdir().expect("dir");
        let body = body();
        let server = serve(body.clone(), false);
        let sha = hash(&body);
        let spec = spec(&server.url, &sha, body.len());
        fs::write(part_path(dir.path(), &spec), &body[..300_000]).expect("part");

        let path = run(dir.path(), &spec).expect("download");
        assert_eq!(fs::read(path).expect("read"), body);
    }

    #[test]
    fn a_corrupt_partial_file_is_dropped_and_the_retry_succeeds() {
        let dir = tempfile::tempdir().expect("dir");
        let body = body();
        let server = serve(body.clone(), true);
        let sha = hash(&body);
        let spec = spec(&server.url, &sha, body.len());
        fs::write(part_path(dir.path(), &spec), vec![0xAA_u8; 300_000]).expect("part");

        assert!(matches!(
            run(dir.path(), &spec),
            Err(DownloadError::HashMismatch)
        ));
        let path = run(dir.path(), &spec).expect("retry");
        assert_eq!(fs::read(path).expect("read"), body);
        assert_eq!(
            *server.ranges.lock().expect("ranges"),
            [Some(300_000), None]
        );
    }

    #[test]
    fn a_short_body_is_incomplete_and_kept_for_resuming() {
        let dir = tempfile::tempdir().expect("dir");
        let body = body();
        let server = serve(body[..500_000].to_vec(), true);
        let sha = hash(&body);
        let spec = spec(&server.url, &sha, body.len());

        assert!(matches!(
            run(dir.path(), &spec),
            Err(DownloadError::Incomplete { have: 500_000, .. })
        ));
        assert_eq!(downloaded_bytes(dir.path(), &spec), 500_000);
    }

    #[test]
    fn an_oversized_partial_file_is_discarded() {
        let dir = tempfile::tempdir().expect("dir");
        let body = body();
        let server = serve(body.clone(), true);
        let sha = hash(&body);
        let spec = spec(&server.url, &sha, body.len());
        fs::write(part_path(dir.path(), &spec), vec![0_u8; body.len() + 10]).expect("part");

        run(dir.path(), &spec).expect("download");
        assert_eq!(*server.ranges.lock().expect("ranges"), [None]);
    }

    #[test]
    fn cancelling_keeps_what_arrived() {
        let dir = tempfile::tempdir().expect("dir");
        let body = body();
        let server = serve(body.clone(), true);
        let sha = hash(&body);
        let spec = spec(&server.url, &sha, body.len());

        let cancel = AtomicBool::new(false);
        let result = download(dir.path(), &spec, &cancel, |_| {
            cancel.store(true, Ordering::Relaxed);
        });
        assert!(matches!(result, Err(DownloadError::Cancelled)));
        let have = downloaded_bytes(dir.path(), &spec);
        assert!(have > 0 && have < body.len() as u64);

        cancel.store(false, Ordering::Relaxed);
        let path = download(dir.path(), &spec, &cancel, |_| {}).expect("resume");
        assert_eq!(fs::read(path).expect("read"), body);
    }
}
