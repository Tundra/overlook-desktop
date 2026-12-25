//! The app's side of indexing: fetches the model, runs the indexer child while
//! there is work and the Mac can spare it, restarts it after a crash, and
//! publishes [`IndexStatus`] for the UI.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use super::child::{IndexerEvent, INDEX_FLAG};
use super::model::{self, DownloadError, ModelSpec, EMBEDDING_GEMMA};
use super::query::HelperEmbedder;
use super::throttle::{Pace, PauseReason, Policy, SlowReason};
use super::{signals, MODEL_ID};
use crate::data_dir::DataDir;
use crate::link::methods::QueryEmbedder;
use crate::state::StateStore;
use crate::store::chunk::{self, IndexProgress};
use crate::store::Store;
use crate::sync::pairing::APP_VERSION;

pub const INDEX_STATUS_EVENT: &str = "index-status";

/// Also the most often the status event can fire.
const BUSY_TICK: Duration = Duration::from_secs(1);
const IDLE_TICK: Duration = Duration::from_secs(5);
/// Counting chunks scans the table, so it is not done on every tick.
const PROGRESS_REFRESH_BUSY: Duration = Duration::from_secs(5);
const PROGRESS_REFRESH_IDLE: Duration = Duration::from_secs(15);
/// Keeps a flapping power state or a child that exits early from reloading the model in a loop.
const RESPAWN_GAP: Duration = Duration::from_secs(10);
const RETRY_BASE: Duration = Duration::from_secs(30);
const RETRY_MAX: Duration = Duration::from_secs(60 * 60);
const STOP_GRACE: Duration = Duration::from_secs(5);
/// Longer than a stalled download takes to notice it was cancelled.
const HOLD_TIMEOUT: Duration = Duration::from_secs(70);

const DOWNLOAD_FAILED: &str = "Could not download the search model. Retrying shortly.";
const INDEXER_FAILED: &str = "Indexing stopped unexpectedly. Retrying shortly.";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexState {
    #[default]
    Idle,
    Downloading,
    Indexing,
    Paused,
    Unavailable,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexStatus {
    pub state: IndexState,
    pub chunks: i64,
    pub embedded: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downloaded_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pause_reason: Option<PauseReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slow_reason: Option<SlowReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Default)]
pub struct IndexRuntime {
    status: Mutex<IndexStatus>,
    gate: Mutex<Gate>,
}

/// Lets the app stop indexing while it changes the store or the model.
#[derive(Default)]
struct Gate {
    holds: u32,
    /// The indexer or a download was running after the last look.
    busy: bool,
}

impl IndexRuntime {
    fn gate(&self) -> MutexGuard<'_, Gate> {
        self.gate.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stops the indexer and any download, and keeps them stopped until the guard is dropped.
    pub fn hold(&self) -> Result<Hold<'_>, String> {
        self.gate().holds += 1;
        let hold = Hold(self);
        let deadline = Instant::now() + HOLD_TIMEOUT;
        while self.gate().busy {
            if Instant::now() > deadline {
                return Err("The search index is still busy. Try again in a minute.".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(hold)
    }
}

pub struct Hold<'a>(&'a IndexRuntime);

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        self.0.gate().holds -= 1;
    }
}

pub fn current_status(app: &AppHandle) -> IndexStatus {
    app.state::<IndexRuntime>()
        .status
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

fn executable() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("overlook"))
}

/// For `StoreHandler::with_embedder`. Errors until the model is downloaded.
pub fn query_embedder(app: &AppHandle) -> Arc<dyn QueryEmbedder> {
    Arc::new(HelperEmbedder::new(
        executable(),
        app.state::<DataDir>().model(),
    ))
}

pub fn start(app: AppHandle) {
    std::thread::spawn(move || {
        let data = app.state::<DataDir>().inner().clone();
        let mut supervisor = Supervisor::new(Config {
            store: app.state::<Arc<Store>>().inner().clone(),
            executable: executable(),
            warm_marker: data.warm_marker(),
            models_dir: data.models(),
            model: EMBEDDING_GEMMA,
        });
        let mut published = None;
        loop {
            let state = app.state::<StateStore>().get();
            supervisor.set_policy(Policy {
                pause_on_battery: state.pause_indexing_on_battery,
            });
            let runtime = app.state::<IndexRuntime>();
            // Held across the tick, so no indexer starts after a hold was granted.
            let mut gate = runtime.gate();
            let status = supervisor.tick(state.is_paired() && gate.holds == 0);
            gate.busy = supervisor.is_busy();
            drop(gate);
            if published.as_ref() != Some(&status) {
                *app.state::<IndexRuntime>()
                    .status
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = status.clone();
                let _ = app.emit(INDEX_STATUS_EVENT, status.clone());
                crate::tray::show_index_status(&app, &status);
                published = Some(status);
            }
            std::thread::sleep(if supervisor.is_busy() {
                BUSY_TICK
            } else {
                IDLE_TICK
            });
        }
    });
}

/// Failures in a row, and when the next attempt is allowed.
#[derive(Default)]
struct Retry {
    failures: u32,
    not_before: Option<Instant>,
}

impl Retry {
    fn failed(&mut self) {
        self.failures += 1;
        self.not_before = Some(Instant::now() + retry_delay(self.failures));
    }

    fn succeeded(&mut self) {
        *self = Self::default();
    }

    fn waiting(&self) -> bool {
        self.not_before.is_some_and(|at| Instant::now() < at)
    }
}

fn retry_delay(failures: u32) -> Duration {
    RETRY_BASE
        .saturating_mul(1 << failures.saturating_sub(1).min(16))
        .min(RETRY_MAX)
}

struct Indexer {
    child: Child,
    /// The policy it was started with; it cannot learn a new one.
    policy: Policy,
    stdin: Option<ChildStdin>,
    events: Receiver<IndexerEvent>,
    stop_requested: Option<Instant>,
}

impl Indexer {
    /// Closing stdin asks it to finish its batch and exit.
    fn stop(&mut self) {
        if self.stdin.take().is_some() {
            self.stop_requested = Some(Instant::now());
        }
    }
}

struct Download {
    thread: JoinHandle<Result<PathBuf, DownloadError>>,
    bytes: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
}

pub struct Config {
    pub store: Arc<Store>,
    /// This app's own binary, restarted in `--index` mode. It finds the files below by itself.
    pub executable: PathBuf,
    pub models_dir: PathBuf,
    /// Holds the app version whose first Metal run is already paid for.
    pub warm_marker: PathBuf,
    pub model: ModelSpec<'static>,
}

/// Free of Tauri so tests can drive it: call [`Supervisor::tick`] on a timer.
pub struct Supervisor {
    config: Config,
    policy: Policy,
    indexer: Option<Indexer>,
    indexer_retry: Retry,
    last_spawn: Option<Instant>,
    warmed: bool,
    download: Option<Download>,
    download_retry: Retry,
    progress: IndexProgress,
    pending: bool,
    /// Chunks the child reported since `progress` was read.
    embedded_since_read: i64,
    progress_read: Option<Instant>,
}

impl Supervisor {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            policy: Policy::default(),
            indexer: None,
            indexer_retry: Retry::default(),
            last_spawn: None,
            warmed: false,
            download: None,
            download_retry: Retry::default(),
            progress: IndexProgress::default(),
            pending: false,
            embedded_since_read: 0,
            progress_read: None,
        }
    }

    pub fn set_policy(&mut self, policy: Policy) {
        self.policy = policy;
    }

    pub fn is_busy(&self) -> bool {
        self.indexer.is_some() || self.download.is_some()
    }

    /// One look at the world: reaps children, starts what is due, and says what to show.
    pub fn tick(&mut self, paired: bool) -> IndexStatus {
        self.reap_indexer();
        self.reap_download();

        if !paired {
            self.stop_everything();
            self.refresh_progress();
            return self.status(IndexState::Idle);
        }
        self.refresh_progress();

        if !model::is_present(&self.config.models_dir, &self.config.model) {
            return self.tick_without_model();
        }

        if let Some(indexer) = self.indexer.as_mut() {
            if indexer.policy != self.policy {
                indexer.stop();
            }
            return self.status(IndexState::Indexing);
        }
        let needs_warm_up = self.needs_warm_up();
        if !self.pending && !needs_warm_up {
            return self.status(IndexState::Idle);
        }
        if self.indexer_retry.waiting() {
            return IndexStatus {
                error: Some(INDEXER_FAILED.into()),
                ..self.status(IndexState::Unavailable)
            };
        }
        // The one-off warm-up runs even when indexing itself would wait.
        if !needs_warm_up {
            if let Pace::Paused(reason) = signals::pace(self.policy) {
                return IndexStatus {
                    pause_reason: Some(reason),
                    ..self.status(IndexState::Paused)
                };
            }
        }
        if !self.last_spawn.is_some_and(|at| at.elapsed() < RESPAWN_GAP) {
            self.spawn_indexer();
        }
        self.status(IndexState::Indexing)
    }

    fn tick_without_model(&mut self) -> IndexStatus {
        if let Some(indexer) = self.indexer.as_mut() {
            indexer.stop();
        }
        if self.progress.chunks == 0 {
            return self.status(IndexState::Idle);
        }
        if self.download.is_none() {
            if self.download_retry.waiting() {
                return IndexStatus {
                    error: Some(DOWNLOAD_FAILED.into()),
                    ..self.status(IndexState::Unavailable)
                };
            }
            self.start_download();
        }
        let downloaded = self
            .download
            .as_ref()
            .map_or(0, |download| download.bytes.load(Ordering::Relaxed));
        IndexStatus {
            downloaded_bytes: Some(downloaded),
            total_bytes: Some(self.config.model.bytes),
            ..self.status(IndexState::Downloading)
        }
    }

    fn status(&self, state: IndexState) -> IndexStatus {
        IndexStatus {
            state,
            chunks: self.progress.chunks,
            embedded: (self.progress.embedded + self.embedded_since_read).min(self.progress.chunks),
            slow_reason: (state == IndexState::Indexing)
                .then(|| signals::pace(self.policy).slow_reason())
                .flatten(),
            ..IndexStatus::default()
        }
    }

    fn refresh_progress(&mut self) {
        let every = if self.indexer.is_some() {
            PROGRESS_REFRESH_BUSY
        } else {
            PROGRESS_REFRESH_IDLE
        };
        if self.progress_read.is_some_and(|at| at.elapsed() < every) {
            return;
        }
        let read = self.config.store.read(|conn| {
            let progress = chunk::progress(conn)?;
            let pending = !chunk::pending(conn, MODEL_ID, 1)?.is_empty();
            Ok((progress, pending))
        });
        match read {
            Ok((progress, pending)) => {
                self.progress = progress;
                self.pending = pending;
                self.embedded_since_read = 0;
            }
            Err(error) => eprintln!("indexer: {error}"),
        }
        self.progress_read = Some(Instant::now());
    }

    fn needs_warm_up(&mut self) -> bool {
        if !self.warmed {
            self.warmed = std::fs::read_to_string(&self.config.warm_marker)
                .is_ok_and(|version| version.trim() == APP_VERSION);
        }
        !self.warmed
    }

    fn indexer_command(&self) -> Command {
        let mut command = Command::new(&self.config.executable);
        command
            .arg(INDEX_FLAG)
            .arg(APP_VERSION)
            .env(
                signals::PAUSE_ON_BATTERY,
                if self.policy.pause_on_battery {
                    "1"
                } else {
                    "0"
                },
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        command
    }

    fn spawn_indexer(&mut self) {
        self.last_spawn = Some(Instant::now());
        let mut child = match self.indexer_command().spawn() {
            Ok(child) => child,
            Err(error) => {
                eprintln!("indexer: could not start: {error}");
                self.indexer_retry.failed();
                return;
            }
        };
        let (sender, events) = mpsc::channel();
        if let Some(stdout) = child.stdout.take() {
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if let Ok(event) = serde_json::from_str::<IndexerEvent>(&line) {
                        if sender.send(event).is_err() {
                            break;
                        }
                    }
                }
            });
        }
        self.indexer = Some(Indexer {
            policy: self.policy,
            stdin: child.stdin.take(),
            child,
            events,
            stop_requested: None,
        });
    }

    fn reap_indexer(&mut self) {
        let Some(indexer) = self.indexer.as_mut() else {
            return;
        };
        for event in indexer.events.try_iter() {
            match event {
                IndexerEvent::Embedded { count } => {
                    self.embedded_since_read += i64::try_from(count).unwrap_or(0);
                }
                IndexerEvent::Ready => self.warmed = true,
                IndexerEvent::Paused { .. } | IndexerEvent::Failed { .. } => {}
            }
        }
        if indexer
            .stop_requested
            .is_some_and(|at| at.elapsed() > STOP_GRACE)
        {
            let _ = indexer.child.kill();
        }
        let exited = match indexer.child.try_wait() {
            Ok(None) => return,
            Ok(Some(status)) => status.success(),
            Err(_) => false,
        };
        let stopped_by_us = indexer.stop_requested.is_some();
        self.indexer = None;
        self.progress_read = None;
        if exited {
            self.warmed = true;
            self.indexer_retry.succeeded();
        } else if !stopped_by_us {
            self.indexer_retry.failed();
        }
    }

    fn start_download(&mut self) {
        let (dir, spec) = (self.config.models_dir.clone(), self.config.model);
        let bytes = Arc::new(AtomicU64::new(model::downloaded_bytes(&dir, &spec)));
        let cancel = Arc::new(AtomicBool::new(false));
        let (progress, cancelled) = (bytes.clone(), cancel.clone());
        let thread = std::thread::spawn(move || {
            model::download(&dir, &spec, &cancelled, |have| {
                progress.store(have, Ordering::Relaxed);
            })
        });
        self.download = Some(Download {
            thread,
            bytes,
            cancel,
        });
    }

    fn reap_download(&mut self) {
        if !self
            .download
            .as_ref()
            .is_some_and(|download| download.thread.is_finished())
        {
            return;
        }
        let Some(download) = self.download.take() else {
            return;
        };
        match download.thread.join() {
            Ok(Ok(_)) => self.download_retry.succeeded(),
            Ok(Err(DownloadError::Cancelled)) => {}
            Ok(Err(error)) => {
                eprintln!("indexer: {error}");
                self.download_retry.failed();
            }
            Err(_) => self.download_retry.failed(),
        }
    }

    fn stop_everything(&mut self) {
        if let Some(indexer) = self.indexer.as_mut() {
            indexer.stop();
        }
        if let Some(download) = self.download.as_ref() {
            download.cancel.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::model::tests::{body, hash, serve};
    use rusqlite::params;
    use tempfile::TempDir;

    struct Fixture {
        supervisor: Supervisor,
        dir: TempDir,
    }

    /// A store with `chunks` pending chunks and a model served from `url`.
    fn fixture(chunks: i64, url: &str, sha256: &str, bytes: usize) -> Fixture {
        let dir = tempfile::tempdir().expect("dir");
        let store = Store::open(dir.path().join("overlook.db")).expect("store");
        store
            .write(|conn| {
                for at in 0..chunks {
                    conn.execute(
                        "INSERT INTO chunk (chat_guid, first_message_id, last_message_id,
                                            span_start_at, span_end_at, content)
                         VALUES ('chat', ?1, ?1, ?1, ?1, 'hello')",
                        params![at],
                    )?;
                }
                Ok(())
            })
            .expect("seed");
        let supervisor = Supervisor::new(Config {
            store: Arc::new(store),
            executable: dir.path().join("indexer.sh"),
            models_dir: dir.path().join("models"),
            warm_marker: dir.path().join("models").join("warm-version"),
            model: ModelSpec {
                file_name: "model.gguf",
                url: Box::leak(url.to_owned().into_boxed_str()),
                sha256: Box::leak(sha256.to_owned().into_boxed_str()),
                bytes: bytes as u64,
            },
        });
        Fixture { supervisor, dir }
    }

    impl Fixture {
        fn with_model(self) -> Self {
            let config = &self.supervisor.config;
            std::fs::create_dir_all(&config.models_dir).expect("models dir");
            let size = usize::try_from(config.model.bytes).expect("size");
            std::fs::write(
                model::path(&config.models_dir, &config.model),
                vec![0; size],
            )
            .expect("model");
            self
        }

        #[cfg(unix)]
        fn with_indexer(self, script: &str) -> Self {
            use std::os::unix::fs::PermissionsExt;
            let path = self.dir.path().join("indexer.sh");
            std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).expect("script");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
            self
        }

        fn wait_until_quiet(&mut self) {
            let deadline = Instant::now() + Duration::from_secs(20);
            while self.supervisor.is_busy() {
                self.supervisor.tick(false);
                assert!(Instant::now() < deadline, "the child is still running");
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        /// Ticks until `done` accepts the status.
        fn tick_until(&mut self, paired: bool, done: impl Fn(&IndexStatus) -> bool) -> IndexStatus {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let status = self.supervisor.tick(paired);
                if done(&status) {
                    return status;
                }
                assert!(Instant::now() < deadline, "still {status:?}");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    #[test]
    fn nothing_runs_while_unpaired() {
        let mut fixture = fixture(3, "http://127.0.0.1:9/model", "", 8).with_model();
        let status = fixture.supervisor.tick(false);
        assert_eq!(
            status,
            IndexStatus {
                chunks: 3,
                ..IndexStatus::default()
            }
        );
        assert!(!fixture.supervisor.is_busy());
    }

    #[test]
    fn an_empty_store_does_not_fetch_the_model() {
        let server = serve(body(), true);
        let mut fixture = fixture(0, &server.url, "", 8);
        assert_eq!(fixture.supervisor.tick(true), IndexStatus::default());
        assert!(!fixture.supervisor.is_busy());
        assert_eq!(server.ranges.lock().expect("ranges").len(), 0);
    }

    #[test]
    fn a_failed_download_is_reported_and_waits_to_retry() {
        let body = body();
        let server = serve(body.clone(), true);
        let mut fixture = fixture(3, &server.url, &hash(b"another file"), body.len());

        let first = fixture.supervisor.tick(true);
        assert_eq!(first.state, IndexState::Downloading);
        assert_eq!(first.total_bytes, Some(body.len() as u64));

        let failed = fixture.tick_until(true, |status| status.state == IndexState::Unavailable);
        assert_eq!(failed.error.as_deref(), Some(DOWNLOAD_FAILED));
        assert_eq!(fixture.supervisor.tick(true).state, IndexState::Unavailable);
        assert_eq!(server.ranges.lock().expect("ranges").len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn downloads_the_model_then_runs_the_indexer_until_unpaired() {
        let _spawning = crate::embed::SPAWN_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let body = body();
        let server = serve(body.clone(), true);
        let script =
            r#"echo '{"event":"ready"}'; echo '{"event":"embedded","count":2}'; cat > /dev/null"#;
        let mut fixture = fixture(3, &server.url, &hash(&body), body.len()).with_indexer(script);

        assert_eq!(fixture.supervisor.tick(true).state, IndexState::Downloading);
        let indexing = fixture.tick_until(true, |status| {
            status.state == IndexState::Indexing && status.embedded == 2
        });
        assert_eq!(indexing.chunks, 3);
        assert_eq!(indexing.downloaded_bytes, None);
        assert!(fixture.supervisor.is_busy());

        let idle = fixture.tick_until(false, |_| true);
        assert_eq!(idle.state, IndexState::Idle);
        fixture.wait_until_quiet();
    }

    #[cfg(unix)]
    #[test]
    fn a_crashed_indexer_is_reported_and_not_restarted_at_once() {
        let _spawning = crate::embed::SPAWN_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut fixture = fixture(3, "http://127.0.0.1:9/model", "", 8)
            .with_model()
            .with_indexer("exit 3");

        assert_eq!(fixture.supervisor.tick(true).state, IndexState::Indexing);
        let failed = fixture.tick_until(true, |status| status.state == IndexState::Unavailable);
        assert_eq!(failed.error.as_deref(), Some(INDEXER_FAILED));
        assert_eq!(fixture.supervisor.tick(true).state, IndexState::Unavailable);
        assert!(!fixture.supervisor.is_busy());
    }

    #[cfg(unix)]
    #[test]
    fn a_finished_indexer_leaves_the_status_idle_once_nothing_is_pending() {
        let _spawning = crate::embed::SPAWN_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut fixture = fixture(0, "http://127.0.0.1:9/model", "", 8)
            .with_model()
            .with_indexer(r#"echo '{"event":"ready"}'"#);

        // Nothing is pending, so this run is the one-off warm-up.
        assert_eq!(fixture.supervisor.tick(true).state, IndexState::Indexing);
        fixture.wait_until_quiet();
        assert_eq!(fixture.supervisor.tick(true), IndexStatus::default());
        assert!(!fixture.supervisor.is_busy());
    }

    const PAUSE_ON_BATTERY: Policy = Policy {
        pause_on_battery: true,
    };

    #[test]
    fn the_indexer_is_told_no_paths() {
        let fixture = fixture(1, "http://127.0.0.1:9/model", "", 8);
        let command = fixture.supervisor.indexer_command();
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [INDEX_FLAG, APP_VERSION]
        );
    }

    #[test]
    fn the_indexer_is_started_with_the_battery_policy() {
        let mut fixture = fixture(1, "http://127.0.0.1:9/model", "", 8);
        let told = |supervisor: &Supervisor| {
            supervisor
                .indexer_command()
                .get_envs()
                .find(|(name, _)| *name == signals::PAUSE_ON_BATTERY)
                .and_then(|(_, value)| value.map(|v| v.to_string_lossy().into_owned()))
        };
        assert_eq!(told(&fixture.supervisor).as_deref(), Some("0"));
        fixture.supervisor.set_policy(PAUSE_ON_BATTERY);
        assert_eq!(told(&fixture.supervisor).as_deref(), Some("1"));
    }

    #[cfg(unix)]
    #[test]
    fn a_changed_policy_stops_the_indexer_that_cannot_learn_it() {
        let _spawning = crate::embed::SPAWN_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut fixture = fixture(3, "http://127.0.0.1:9/model", "", 8)
            .with_model()
            .with_indexer(r#"echo '{"event":"ready"}'; cat > /dev/null"#);

        assert_eq!(fixture.supervisor.tick(true).state, IndexState::Indexing);
        assert_eq!(fixture.supervisor.tick(true).state, IndexState::Indexing);
        assert!(fixture.supervisor.is_busy());

        fixture.supervisor.set_policy(PAUSE_ON_BATTERY);
        let deadline = Instant::now() + Duration::from_secs(20);
        while fixture.supervisor.is_busy() {
            fixture.supervisor.tick(true);
            assert!(Instant::now() < deadline, "the indexer kept running");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn retries_back_off_from_thirty_seconds_to_an_hour() {
        assert_eq!(retry_delay(1), Duration::from_secs(30));
        assert_eq!(retry_delay(2), Duration::from_secs(60));
        assert_eq!(retry_delay(5), Duration::from_secs(480));
        assert_eq!(retry_delay(9), RETRY_MAX);
        assert_eq!(retry_delay(u32::MAX), RETRY_MAX);
    }

    #[test]
    fn a_retry_waits_only_after_a_failure() {
        let mut retry = Retry::default();
        assert!(!retry.waiting());
        retry.failed();
        assert!(retry.waiting());
        retry.succeeded();
        assert!(!retry.waiting());
    }

    #[test]
    fn status_serializes_as_the_ui_contract() {
        let idle = IndexStatus {
            chunks: 12,
            embedded: 7,
            ..IndexStatus::default()
        };
        assert_eq!(
            serde_json::to_value(idle).expect("json"),
            serde_json::json!({ "state": "idle", "chunks": 12, "embedded": 7 })
        );

        let downloading = IndexStatus {
            state: IndexState::Downloading,
            downloaded_bytes: Some(10),
            total_bytes: Some(EMBEDDING_GEMMA.bytes),
            ..IndexStatus::default()
        };
        assert_eq!(
            serde_json::to_value(downloading).expect("json"),
            serde_json::json!({
                "state": "downloading", "chunks": 0, "embedded": 0,
                "downloadedBytes": 10, "totalBytes": 309_855_456_u64,
            })
        );

        let paused = IndexStatus {
            state: IndexState::Paused,
            pause_reason: Some(PauseReason::LowPower),
            ..IndexStatus::default()
        };
        assert_eq!(
            serde_json::to_value(paused).expect("json"),
            serde_json::json!({
                "state": "paused", "chunks": 0, "embedded": 0, "pauseReason": "low_power",
            })
        );

        let slowed = IndexStatus {
            state: IndexState::Indexing,
            slow_reason: Some(SlowReason::Battery),
            ..IndexStatus::default()
        };
        assert_eq!(
            serde_json::to_value(slowed).expect("json"),
            serde_json::json!({
                "state": "indexing", "chunks": 0, "embedded": 0, "slowReason": "battery",
            })
        );

        let unavailable = IndexStatus {
            state: IndexState::Unavailable,
            error: Some(INDEXER_FAILED.into()),
            ..IndexStatus::default()
        };
        assert_eq!(
            serde_json::to_value(unavailable).expect("json")["error"],
            INDEXER_FAILED
        );
    }
}
