//! Query embedding for `retrieve`, done in a helper process: the first query
//! starts it, it stays warm for a few idle minutes, then exits and gives the
//! model's memory back.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::child::QUERY_FLAG;
use super::{DIMENSIONS, MODEL_ID};
use crate::link::methods::QueryEmbedder;
use crate::sync::pairing::APP_VERSION;

/// Covers starting the helper and loading the model; past it the caller answers with keywords only.
const QUERY_TIMEOUT: Duration = Duration::from_secs(5);
/// A helper that never answered may be compiling Metal shaders; past this it is stuck.
const STARTUP_LIMIT: Duration = Duration::from_secs(60);

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct QueryRequest {
    pub id: u64,
    pub query: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct QueryReply {
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vector: Option<Vec<f32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub struct HelperEmbedder {
    executable: PathBuf,
    model: PathBuf,
    helper: Mutex<Option<Helper>>,
}

impl HelperEmbedder {
    /// `executable` is this app's own binary; `model` is the verified GGUF, which may not exist yet.
    pub fn new(executable: impl Into<PathBuf>, model: impl Into<PathBuf>) -> Self {
        Self {
            executable: executable.into(),
            model: model.into(),
            helper: Mutex::new(None),
        }
    }

    fn spawn(&self) -> Result<Helper, String> {
        let mut child = Command::new(&self.executable)
            .arg(QUERY_FLAG)
            .arg(APP_VERSION)
            .arg(&self.model)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("could not start the query embedder: {e}"))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            return Err("could not reach the query embedder".into());
        };

        let child = Arc::new(Mutex::new(child));
        let reaper = child.clone();
        let (sender, replies) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Ok(reply) = serde_json::from_str::<QueryReply>(&line) {
                    if sender.send(reply).is_err() {
                        break;
                    }
                }
            }
            let _ = lock(&reaper).wait();
        });

        Ok(Helper {
            child,
            stdin,
            replies,
            next_id: 0,
            started: Instant::now(),
            answered: false,
        })
    }
}

impl QueryEmbedder for HelperEmbedder {
    fn model(&self) -> &str {
        MODEL_ID
    }

    fn embed_query(&self, query: &str) -> Result<Vec<f32>, String> {
        if !self.model.is_file() {
            return Err("the embedding model is not downloaded yet".into());
        }
        let mut slot = lock(&self.helper);
        // The helper may have exited from idleness since the last query: one fresh start.
        for _ in 0..2 {
            let helper = match slot.as_mut() {
                Some(helper) => helper,
                None => slot.insert(self.spawn()?),
            };
            match helper.ask(query) {
                Asked::Replied(result) => return result,
                Asked::TimedOut => {
                    if helper.answered || helper.started.elapsed() > STARTUP_LIMIT {
                        *slot = None;
                    }
                    return Err("the query embedder timed out".into());
                }
                Asked::Gone => *slot = None,
            }
        }
        Err("the query embedder exited".into())
    }
}

enum Asked {
    Replied(Result<Vec<f32>, String>),
    TimedOut,
    Gone,
}

struct Helper {
    child: Arc<Mutex<Child>>,
    stdin: ChildStdin,
    replies: Receiver<QueryReply>,
    next_id: u64,
    started: Instant,
    answered: bool,
}

impl Helper {
    fn ask(&mut self, query: &str) -> Asked {
        self.next_id += 1;
        let id = self.next_id;
        let Ok(mut line) = serde_json::to_vec(&QueryRequest {
            id,
            query: query.to_owned(),
        }) else {
            return Asked::Replied(Err("could not encode the query".into()));
        };
        line.push(b'\n');
        if self
            .stdin
            .write_all(&line)
            .and_then(|()| self.stdin.flush())
            .is_err()
        {
            return Asked::Gone;
        }

        let deadline = Instant::now() + QUERY_TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.replies.recv_timeout(left) {
                // An answer to a query that already timed out.
                Ok(reply) if reply.id != id => {}
                Ok(reply) => {
                    self.answered = true;
                    return Asked::Replied(match (reply.vector, reply.error) {
                        (Some(vector), _) if vector.len() == DIMENSIONS => Ok(vector),
                        (_, Some(error)) => Err(error),
                        _ => Err("the query embedder returned a malformed vector".into()),
                    });
                }
                Err(RecvTimeoutError::Timeout) => return Asked::TimedOut,
                Err(RecvTimeoutError::Disconnected) => return Asked::Gone,
            }
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = lock(&self.child).kill();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_model_is_an_error_without_starting_anything() {
        let dir = tempfile::tempdir().expect("dir");
        let embedder =
            HelperEmbedder::new("/nonexistent/overlook", dir.path().join("missing.gguf"));
        assert_eq!(embedder.model(), MODEL_ID);
        assert!(embedder
            .embed_query("dinner")
            .expect_err("no model")
            .contains("not downloaded"));
        assert!(lock(&embedder.helper).is_none());
    }

    #[test]
    fn a_helper_that_cannot_start_is_an_error() {
        let _spawning = lock(&crate::embed::SPAWN_LOCK);
        let dir = tempfile::tempdir().expect("dir");
        let model = dir.path().join("model.gguf");
        std::fs::write(&model, b"gguf").expect("model");
        let embedder = HelperEmbedder::new(dir.path().join("no-such-binary"), model);
        assert!(embedder.embed_query("dinner").is_err());
    }

    /// `/bin/cat` echoes the request back: same id, no vector.
    #[cfg(unix)]
    #[test]
    fn a_reply_without_a_vector_is_an_error_and_keeps_the_helper() {
        let _spawning = lock(&crate::embed::SPAWN_LOCK);
        let dir = tempfile::tempdir().expect("dir");
        let model = dir.path().join("model.gguf");
        std::fs::write(&model, b"gguf").expect("model");
        let embedder = HelperEmbedder {
            executable: "/bin/cat".into(),
            model,
            helper: Mutex::new(None),
        };
        *lock(&embedder.helper) = Some(spawn_cat());
        assert!(embedder
            .embed_query("dinner")
            .expect_err("no vector")
            .contains("malformed"));
        assert!(lock(&embedder.helper).is_some());
    }

    #[cfg(unix)]
    fn spawn_cat() -> Helper {
        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("cat");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let (sender, replies) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(reply) = serde_json::from_str::<QueryReply>(&line) {
                    let _ = sender.send(reply);
                }
            }
        });
        Helper {
            child: Arc::new(Mutex::new(child)),
            stdin,
            replies,
            next_id: 0,
            started: Instant::now(),
            answered: false,
        }
    }
}
