//! The two child-process modes of this executable: the indexer and the query
//! helper. Both talk JSON lines over stdin/stdout and exit when the app closes
//! their stdin, so neither outlives it.

use std::ffi::OsString;
use std::io::{self, BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::indexer::{self, Control, Outcome};
use super::llama::{Limits, LlamaEmbedder, INDEXING, QUERY};
use super::model::{self, EMBEDDING_GEMMA};
use super::query::{QueryReply, QueryRequest};
use super::throttle::{Pace, PauseReason, Policy};
use super::{signals, Embedder};
use crate::data_dir::DataDir;
use crate::private_fs;
use crate::store::Store;
use crate::sync::pairing::APP_VERSION;

pub const INDEX_FLAG: &str = "--index";
pub const QUERY_FLAG: &str = "--embed-queries";

/// Long enough to cover a burst of searches, short enough to give the memory back.
const HELPER_IDLE_EXIT: Duration = Duration::from_secs(5 * 60);
/// How often a resting indexer checks whether it was told to stop.
const REST_SLICE: Duration = Duration::from_millis(200);

/// What the indexer tells the app, one JSON object per line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum IndexerEvent {
    /// The model is loaded and has run once.
    Ready,
    Embedded {
        count: usize,
    },
    Paused {
        reason: PauseReason,
    },
    Failed {
        error: String,
    },
}

/// The exit code of the child mode the arguments ask for; call before any Tauri setup.
/// Takes no paths: other programs can start this executable, and it runs with the app's access.
pub fn run_if_requested() -> Option<i32> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let (flag, rest) = args.split_first()?;
    let run = match flag.to_str()? {
        INDEX_FLAG => index,
        QUERY_FLAG => serve_queries,
        _ => return None,
    };
    Some(match check(rest).and_then(|()| run(&DataDir::locate()?)) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("embedder: {error}");
            let _ = emit(&IndexerEvent::Failed { error });
            1
        }
    })
}

/// An update can swap the executable under a running app, whose store a newer child must not touch.
fn check(args: &[OsString]) -> Result<(), String> {
    match args {
        [version] if version == APP_VERSION => Ok(()),
        _ => Err("started by a different app version".to_owned()),
    }
}

fn load_model(data: &DataDir, limits: Limits) -> Result<LlamaEmbedder, String> {
    let path = data.confine(&data.model())?;
    model::verify(&path, &EMBEDDING_GEMMA).map_err(|e| e.to_string())?;
    LlamaEmbedder::load(&path, limits)
}

fn index(data: &DataDir) -> Result<(), String> {
    signals::enter_background_priority();
    let stop = stop_when_stdin_closes();
    let store = data.confine(&data.store())?;
    let store = Store::open_existing(store).map_err(|e| e.to_string())?;
    let mut embedder = load_model(data, INDEXING)?;
    // After an app update Metal compiles its shaders here (~15 s), not on a query.
    embedder.embed_query("warm up")?;
    if let Err(error) = private_fs::write_atomic(&data.warm_marker(), APP_VERSION.as_bytes()) {
        eprintln!("indexer: could not record the warm-up: {error}");
    }
    emit(&IndexerEvent::Ready).map_err(|e| e.to_string())?;

    let mut control = ChildControl {
        stop,
        policy: signals::policy_from_env(),
    };
    if let Outcome::Paused(reason) = indexer::run(&store, &mut embedder, &mut control)? {
        let _ = emit(&IndexerEvent::Paused { reason });
    }
    Ok(())
}

struct ChildControl {
    stop: Arc<AtomicBool>,
    policy: Policy,
}

impl Control for ChildControl {
    fn should_stop(&mut self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn pace(&mut self) -> Pace {
        signals::pace(self.policy)
    }

    fn embedded(&mut self, count: usize) {
        // A closed pipe means the app is gone.
        if emit(&IndexerEvent::Embedded { count }).is_err() {
            self.stop.store(true, Ordering::Relaxed);
        }
    }

    fn rest(&mut self, rest: Duration) {
        let until = Instant::now() + rest;
        while !self.should_stop() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            std::thread::sleep(left.min(REST_SLICE));
        }
    }
}

fn serve_queries(data: &DataDir) -> Result<(), String> {
    let requests = stdin_lines();
    let mut embedder = load_model(data, QUERY)?;
    while let Ok(line) = requests.recv_timeout(HELPER_IDLE_EXIT) {
        let Ok(request) = serde_json::from_str::<QueryRequest>(&line) else {
            continue;
        };
        let reply = match embedder.embed_query(&request.query) {
            Ok(vector) => QueryReply {
                id: request.id,
                vector: Some(vector),
                error: None,
            },
            Err(error) => QueryReply {
                id: request.id,
                vector: None,
                error: Some(error),
            },
        };
        if emit(&reply).is_err() {
            break;
        }
    }
    Ok(())
}

fn emit(message: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    let mut stdout = io::stdout().lock();
    stdout.write_all(&line)?;
    stdout.flush()
}

fn stop_when_stdin_closes() -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    std::thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
        flag.store(true, Ordering::Relaxed);
    });
    stop
}

/// Disconnects when stdin closes.
fn stdin_lines() -> Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_use_a_tagged_snake_case_wire_format() {
        let line = |event| serde_json::to_string(&event).expect("json");
        assert_eq!(line(IndexerEvent::Ready), r#"{"event":"ready"}"#);
        assert_eq!(
            line(IndexerEvent::Embedded { count: 8 }),
            r#"{"event":"embedded","count":8}"#
        );
        assert_eq!(
            line(IndexerEvent::Paused {
                reason: PauseReason::LowPower
            }),
            r#"{"event":"paused","reason":"low_power"}"#
        );
        let parsed: IndexerEvent =
            serde_json::from_str(r#"{"event":"failed","error":"boom"}"#).expect("parse");
        assert_eq!(
            parsed,
            IndexerEvent::Failed {
                error: "boom".into()
            }
        );
    }
}
