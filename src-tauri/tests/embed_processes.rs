//! The indexer and query-helper child processes, end to end with the real
//! model. Ignored by default: set `OVERLOOK_EMBED_MODEL` to the GGUF's path and
//! run `cargo test --test embed_processes -- --ignored --nocapture --test-threads 1`.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crm_desktop_lib::embed::child::{IndexerEvent, INDEX_FLAG};
use crm_desktop_lib::embed::model::{self, EMBEDDING_GEMMA};
use crm_desktop_lib::embed::query::HelperEmbedder;
use crm_desktop_lib::embed::signals::PACE_OVERRIDE;
use crm_desktop_lib::embed::supervisor::{Config, IndexState, IndexStatus, Supervisor};
use crm_desktop_lib::embed::testing::transcript_chunks;
use crm_desktop_lib::embed::{DIMENSIONS, MODEL_ID};
use crm_desktop_lib::link::methods::QueryEmbedder;
use crm_desktop_lib::store::chunk::{self, IndexProgress};
use crm_desktop_lib::store::Store;
use rusqlite::params;

const APP: &str = env!("CARGO_BIN_EXE_crm-desktop");
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn model() -> PathBuf {
    PathBuf::from(std::env::var("OVERLOOK_EMBED_MODEL").expect("OVERLOOK_EMBED_MODEL"))
}

fn seeded_store(dir: &Path, chunks: usize) -> Store {
    let store = Store::open(dir.join("overlook.db")).expect("store");
    store
        .write(|conn| {
            let tx = conn.transaction()?;
            for (at, content) in (0_i64..).zip(transcript_chunks(chunks)) {
                tx.execute(
                    "INSERT INTO chunk (chat_guid, first_message_id, last_message_id,
                                        span_start_at, span_end_at, content)
                     VALUES ('chat', ?1, ?1, ?1, ?1, ?2)",
                    params![at, content],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .expect("seed");
    store
}

/// Runs the indexer to completion and returns its events with the seconds from `Ready` to exit.
fn run_indexer(store: &Store, dir: &Path, pace: &str) -> (Vec<IndexerEvent>, f64) {
    let mut child = Command::new(APP)
        .args([INDEX_FLAG, VERSION])
        .arg(store.path())
        .arg(model())
        .arg(dir.join("warm-version"))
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
    let store = seeded_store(dir.path(), 96);

    let (events, secs) = run_indexer(&store, dir.path(), "full");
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
        std::fs::read_to_string(dir.path().join("warm-version")).expect("marker"),
        VERSION
    );
}

#[test]
#[ignore = "needs the GGUF; set OVERLOOK_EMBED_MODEL to its path"]
fn the_gentle_pace_still_drains_the_queue() {
    let dir = tempfile::tempdir().expect("dir");
    let store = seeded_store(dir.path(), 24);
    let (_, secs) = run_indexer(&store, dir.path(), "gentle");
    report("indexer at gentle pace", 24, secs);
    assert_eq!(store.read(chunk::progress).expect("progress").embedded, 24);
}

#[test]
#[ignore = "needs the GGUF; set OVERLOOK_EMBED_MODEL to its path"]
fn a_stopped_indexer_exits_cleanly_and_keeps_its_work() {
    let dir = tempfile::tempdir().expect("dir");
    let store = seeded_store(dir.path(), 400);
    let mut child = Command::new(APP)
        .args([INDEX_FLAG, VERSION])
        .arg(store.path())
        .arg(model())
        .arg(dir.path().join("warm-version"))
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

#[test]
#[ignore = "needs the GGUF; set OVERLOOK_EMBED_MODEL to its path"]
fn a_child_from_another_version_refuses_to_run() {
    let dir = tempfile::tempdir().expect("dir");
    let store = seeded_store(dir.path(), 1);
    let status = Command::new(APP)
        .args([INDEX_FLAG, "0.0.1"])
        .arg(store.path())
        .arg(model())
        .arg(dir.path().join("warm-version"))
        .stdout(Stdio::null())
        .status()
        .expect("run");
    assert!(!status.success());
    assert_eq!(store.read(chunk::progress).expect("progress").embedded, 0);
}

#[test]
#[ignore = "needs the GGUF; set OVERLOOK_EMBED_MODEL to its path"]
fn the_query_helper_answers_cold_then_warm() {
    let embedder = HelperEmbedder::new(APP, model());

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

/// A supervisor over a seeded store, with the real model linked into its models directory.
#[cfg(unix)]
fn supervisor(dir: &Path, chunks: usize) -> Supervisor {
    let models_dir = dir.join("models");
    std::fs::create_dir_all(&models_dir).expect("models dir");
    std::os::unix::fs::symlink(model(), model::path(&models_dir, &EMBEDDING_GEMMA))
        .expect("link model");
    Supervisor::new(Config {
        store: Arc::new(seeded_store(dir, chunks)),
        executable: APP.into(),
        warm_marker: models_dir.join("warm-version"),
        models_dir,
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
