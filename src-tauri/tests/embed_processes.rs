//! The indexer and query-helper child processes, end to end. The tests with the
//! real model are ignored by default: set `OVERLOOK_EMBED_MODEL` to the GGUF's path and
//! run `cargo test --test embed_processes -- --ignored --nocapture --test-threads 1`.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use overlook_lib::data_dir::DataDir;
use overlook_lib::embed::child::{IndexerEvent, INDEX_FLAG, QUERY_FLAG};
use overlook_lib::embed::model::EMBEDDING_GEMMA;
use overlook_lib::embed::query::HelperEmbedder;
use overlook_lib::embed::signals::PACE_OVERRIDE;
use overlook_lib::embed::supervisor::{Config, IndexState, IndexStatus, Supervisor};
use overlook_lib::embed::testing::transcript_chunks;
use overlook_lib::embed::{DIMENSIONS, MODEL_ID};
use overlook_lib::link::methods::QueryEmbedder;
use overlook_lib::store::chunk::{self, IndexProgress};
use overlook_lib::store::Store;
use rusqlite::{params, Connection};

const APP: &str = env!("CARGO_BIN_EXE_overlook");
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn model() -> PathBuf {
    PathBuf::from(std::env::var("OVERLOOK_EMBED_MODEL").expect("OVERLOOK_EMBED_MODEL"))
}

/// Where the app keeps its data when `home` is the home folder.
fn data_dir(home: &Path) -> DataDir {
    let data = DataDir::under(&home.join(if cfg!(target_os = "macos") {
        "Library/Application Support"
    } else {
        "data"
    }));
    data.prepare().expect("data dir");
    data
}

fn app(home: &Path) -> Command {
    let mut command = Command::new(APP);
    command
        .env("HOME", home)
        .env("XDG_DATA_HOME", home.join("data"));
    command
}

/// The same for children that library code starts, which inherit this process's environment.
fn move_home(home: &Path) {
    std::env::set_var("HOME", home);
    std::env::set_var("XDG_DATA_HOME", home.join("data"));
}

fn install_model(data: &DataDir) {
    std::fs::create_dir_all(data.models()).expect("models dir");
    std::fs::copy(model(), data.model()).expect("copy model");
}

fn seeded_store(data: &DataDir, chunks: usize) -> Store {
    let store = Store::open(data.store()).expect("store");
    let mut conn = Connection::open(store.path()).expect("open");
    let tx = conn.transaction().expect("transaction");
    tx.execute(
        "INSERT INTO conversation
            (id, channel, external_account_id, external_conversation_id, last_activity_at)
         VALUES (1, 'imessage', 1, 'chat', 0)",
        [],
    )
    .expect("conversation");
    for (at, content) in (0_i64..).zip(transcript_chunks(chunks)) {
        tx.execute(
            "INSERT INTO embedding_chunk (source_id, chunk_key, first_message_id, last_message_id,
                                          span_start_at, span_end_at, content)
             VALUES (1, '', ?1, ?1, ?1, ?1, ?2)",
            params![at, content],
        )
        .expect("chunk");
    }
    tx.commit().expect("commit");
    store
}

/// Runs the indexer to completion and returns its events with the seconds from `Ready` to exit.
fn run_indexer(home: &Path, pace: &str) -> (Vec<IndexerEvent>, f64) {
    let mut child = app(home)
        .args([INDEX_FLAG, VERSION])
        .env(PACE_OVERRIDE, pace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn indexer");
    let spawned = Instant::now();
    let stdout = child.stdout.take().expect("stdout");
    let mut events = Vec::new();
    let mut ready = None;
    for line in BufReader::new(stdout).lines() {
        let event: IndexerEvent = serde_json::from_str(&line.expect("line")).expect("event");
        if event == IndexerEvent::Ready {
            println!(
                "indexer ready {:.2} s after starting",
                spawned.elapsed().as_secs_f64()
            );
            ready = Some(Instant::now());
        }
        events.push(event);
    }
    assert!(child.wait().expect("wait").success());
    (events, ready.expect("ready").elapsed().as_secs_f64())
}

fn report(label: &str, chunks: usize, secs: f64) {
    #[allow(clippy::cast_precision_loss)]
    let rate = chunks as f64 / secs;
    println!("{label}: {chunks} chunks in {secs:.2} s = {rate:.1} chunks/s");
}

#[test]
#[ignore = "needs the GGUF; set OVERLOOK_EMBED_MODEL to its path"]
fn the_indexer_process_embeds_every_pending_chunk() {
    let dir = tempfile::tempdir().expect("dir");
    let data = data_dir(dir.path());
    install_model(&data);
    let store = seeded_store(&data, 96);

    let (events, secs) = run_indexer(dir.path(), "full");
    report("indexer at full pace", 96, secs);

    assert_eq!(events[0], IndexerEvent::Ready);
    let embedded: usize = events
        .iter()
        .map(|event| match event {
            IndexerEvent::Embedded { count } => *count,
            _ => 0,
        })
        .sum();
    assert_eq!(embedded, 96);
    assert_eq!(
        store.read(chunk::progress).expect("progress"),
        IndexProgress {
            chunks: 96,
            embedded: 96
        }
    );
    assert_eq!(
        store
            .read(|conn| chunk::pending(conn, MODEL_ID, 1))
            .expect("pending"),
        []
    );
    assert_eq!(
        std::fs::read_to_string(data.warm_marker()).expect("marker"),
        VERSION
    );
}

#[test]
#[ignore = "needs the GGUF; set OVERLOOK_EMBED_MODEL to its path"]
fn the_gentle_pace_still_drains_the_queue() {
    let dir = tempfile::tempdir().expect("dir");
    let data = data_dir(dir.path());
    install_model(&data);
    let store = seeded_store(&data, 24);
    let (_, secs) = run_indexer(dir.path(), "gentle");
    report("indexer at gentle pace", 24, secs);
    assert_eq!(store.read(chunk::progress).expect("progress").embedded, 24);
}

#[test]
#[ignore = "needs the GGUF; set OVERLOOK_EMBED_MODEL to its path"]
fn a_stopped_indexer_exits_cleanly_and_keeps_its_work() {
    let dir = tempfile::tempdir().expect("dir");
    let data = data_dir(dir.path());
    install_model(&data);
    let store = seeded_store(&data, 400);
    let mut child = app(dir.path())
        .args([INDEX_FLAG, VERSION])
        .env(PACE_OVERRIDE, "full")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn indexer");
    let mut lines = BufReader::new(child.stdout.take().expect("stdout")).lines();
    let mut seen = 0;
    while seen < 3 {
        lines.next().expect("event").expect("line");
        seen += 1;
    }
    drop(child.stdin.take());
    let stopped = Instant::now();
    assert!(child.wait().expect("wait").success());
    println!("stopped in {:.2} s", stopped.elapsed().as_secs_f64());

    let progress = store.read(chunk::progress).expect("progress");
    assert!(progress.embedded >= 16 && progress.embedded < 400);
}

/// Runs a child that is expected to refuse, and returns what it said.
fn refused(command: &mut Command) -> String {
    let Output { status, stderr, .. } = command.stdin(Stdio::null()).output().expect("run");
    assert_eq!(status.code(), Some(1));
    String::from_utf8(stderr).expect("utf-8")
}

#[test]
fn a_child_from_another_version_refuses_to_run() {
    let dir = tempfile::tempdir().expect("dir");
    let data = data_dir(dir.path());
    let store = seeded_store(&data, 1);
    // 0.22.0 also passed paths, and can still be running when its executable is replaced.
    for extra in [&[][..], &["store.db", "model.gguf", "marker"]] {
        let error = refused(app(dir.path()).args([INDEX_FLAG, "0.0.1"]).args(extra));
        assert!(error.contains("different app version"), "{error}");
    }
    assert_eq!(store.read(chunk::progress).expect("progress").embedded, 0);
}

#[test]
fn a_child_accepts_no_paths() {
    let dir = tempfile::tempdir().expect("dir");
    data_dir(dir.path());
    let victim = dir.path().join("chat.db");
    std::fs::write(&victim, b"someone else's file").expect("victim");

    refused(
        app(dir.path())
            .args([INDEX_FLAG, VERSION])
            .args([&victim; 3]),
    );
    refused(app(dir.path()).args([QUERY_FLAG, VERSION]).arg(&victim));
    assert_eq!(
        std::fs::read(&victim).expect("victim"),
        b"someone else's file"
    );
}

#[test]
fn a_child_without_a_valid_store_fails_and_changes_nothing() {
    let dir = tempfile::tempdir().expect("dir");
    let data = data_dir(dir.path());
    refused(app(dir.path()).args([INDEX_FLAG, VERSION]));
    assert!(!data.store().exists());

    std::fs::write(data.store(), b"not a store").expect("file");
    refused(app(dir.path()).args([INDEX_FLAG, VERSION]));
    assert_eq!(std::fs::read(data.store()).expect("file"), b"not a store");
}

#[cfg(unix)]
#[test]
fn a_child_does_not_follow_links_out_of_the_data_folder() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().expect("dir");
    let data = data_dir(dir.path());
    let outside = dir.path().join("outside");
    std::fs::write(&outside, b"someone else's file").expect("outside");
    std::fs::create_dir_all(data.models()).expect("models dir");
    symlink(&outside, data.store()).expect("store link");
    symlink(&outside, data.model()).expect("model link");

    let error = refused(app(dir.path()).args([INDEX_FLAG, VERSION]));
    assert!(error.contains("outside the data folder"), "{error}");
    let error = refused(app(dir.path()).args([QUERY_FLAG, VERSION]));
    assert!(error.contains("outside the data folder"), "{error}");
    assert_eq!(
        std::fs::read(&outside).expect("outside"),
        b"someone else's file"
    );
}

#[test]
fn a_replaced_model_is_deleted_instead_of_loaded() {
    let dir = tempfile::tempdir().expect("dir");
    let data = data_dir(dir.path());
    std::fs::create_dir_all(data.models()).expect("models dir");
    std::fs::write(data.model(), b"not the model").expect("model");
    let error = refused(app(dir.path()).args([QUERY_FLAG, VERSION]));
    assert!(error.contains("integrity check"), "{error}");
    assert!(!data.model().exists());
}

#[test]
#[ignore = "needs the GGUF; set OVERLOOK_EMBED_MODEL to its path"]
fn the_query_helper_answers_cold_then_warm() {
    let dir = tempfile::tempdir().expect("dir");
    let data = data_dir(dir.path());
    install_model(&data);
    move_home(dir.path());
    let embedder = HelperEmbedder::new(APP, data.model());

    let started = Instant::now();
    let cold = embedder
        .embed_query("when is dinner with sam")
        .expect("cold");
    let cold_ms = started.elapsed().as_secs_f64() * 1e3;
    assert_eq!(cold.len(), DIMENSIONS);
    let norm: f32 = cold.iter().map(|v| v * v).sum::<f32>().sqrt();
    assert!((norm - 1.0).abs() < 1e-4);

    let mut warm_ms: Vec<f64> = (0..50)
        .map(|n| {
            let started = Instant::now();
            embedder
                .embed_query(&format!("flight to lisbon gate {n}"))
                .expect("warm");
            started.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    warm_ms.sort_by(f64::total_cmp);
    println!(
        "query helper: cold {cold_ms:.0} ms, warm p50 {:.1} ms, p95 {:.1} ms",
        warm_ms[25], warm_ms[47]
    );

    let again = embedder
        .embed_query("when is dinner with sam")
        .expect("again");
    let same: f32 = cold.iter().zip(&again).map(|(a, b)| a * b).sum();
    assert!(same > 0.9999);
}

/// A supervisor over a seeded store, with the real model in its models directory.
#[cfg(unix)]
fn supervisor(home: &Path, chunks: usize) -> Supervisor {
    let data = data_dir(home);
    install_model(&data);
    move_home(home);
    Supervisor::new(Config {
        store: Arc::new(seeded_store(&data, chunks)),
        executable: APP.into(),
        warm_marker: data.warm_marker(),
        models_dir: data.models(),
        model: EMBEDDING_GEMMA,
    })
}

#[cfg(unix)]
fn tick_until(supervisor: &mut Supervisor, done: impl Fn(&IndexStatus) -> bool) -> IndexStatus {
    // Generous: at background priority a busy Mac slows the indexer to a crawl.
    let deadline = Instant::now() + Duration::from_secs(900);
    loop {
        let status = supervisor.tick(true);
        if done(&status) && !supervisor.is_busy() {
            return status;
        }
        assert!(Instant::now() < deadline, "still {status:?}");
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[cfg(unix)]
#[test]
#[ignore = "needs the GGUF; set OVERLOOK_EMBED_MODEL to its path"]
fn the_supervisor_indexes_a_store_to_completion() {
    let dir = tempfile::tempdir().expect("dir");
    std::env::set_var(PACE_OVERRIDE, "full");
    let mut supervisor = supervisor(dir.path(), 40);

    assert_eq!(supervisor.tick(true).state, IndexState::Indexing);
    let done = tick_until(&mut supervisor, |status| status.state == IndexState::Idle);
    std::env::remove_var(PACE_OVERRIDE);

    assert_eq!((done.chunks, done.embedded), (40, 40));
}

/// Prints what the real power, thermal and idle signals decide on this Mac right now.
#[cfg(unix)]
#[test]
#[ignore = "needs the GGUF; set OVERLOOK_EMBED_MODEL to its path"]
fn the_supervisor_follows_the_real_throttle_signals() {
    let dir = tempfile::tempdir().expect("dir");
    std::env::remove_var(PACE_OVERRIDE);
    let mut supervisor = supervisor(dir.path(), 16);

    let settled = tick_until(&mut supervisor, |status| {
        matches!(status.state, IndexState::Idle | IndexState::Paused)
    });
    println!("with the real signals: {settled:?}");
    if settled.state == IndexState::Paused {
        assert!(settled.pause_reason.is_some());
        assert_eq!(settled.embedded, 0);
    } else {
        assert_eq!(settled.embedded, 16);
    }
}
