//! The indexing loop: embed pending chunks newest first, in batches sized and
//! spaced by the throttle, until nothing is pending or it is told to stop.

use std::time::{Duration, Instant};

use rusqlite::ErrorCode;

use super::throttle::{Pace, PauseReason};
use super::{Embedder, MODEL_ID};
use crate::store::chunk::{self, PendingChunk};
use crate::store::{Store, StoreError};

/// Each attempt already waits out the store's busy timeout; ingest in the app can hold the write lock.
const SAVE_ATTEMPTS: u32 = 6;

/// The loop's view of the outside world, faked in tests.
pub trait Control {
    fn should_stop(&mut self) -> bool;
    fn pace(&mut self) -> Pace;
    fn embedded(&mut self, count: usize);
    fn rest(&mut self, rest: Duration);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Drained,
    Stopped,
    Paused(PauseReason),
}

pub fn run(
    store: &Store,
    embedder: &mut dyn Embedder,
    control: &mut dyn Control,
) -> Result<Outcome, String> {
    loop {
        if control.should_stop() {
            return Ok(Outcome::Stopped);
        }
        let pace = control.pace();
        if let Pace::Paused(reason) = pace {
            return Ok(Outcome::Paused(reason));
        }
        let pending = store
            .read(|conn| chunk::pending(conn, MODEL_ID, pace.chunks()))
            .map_err(|e| e.to_string())?;
        if pending.is_empty() {
            return Ok(Outcome::Drained);
        }

        let started = Instant::now();
        let rows = embed(embedder, &pending)?;
        save(store, &rows)?;
        control.embedded(rows.len());
        control.rest(pace.rest_after(started.elapsed()));
    }
}

fn embed(
    embedder: &mut dyn Embedder,
    pending: &[PendingChunk],
) -> Result<Vec<(i64, Vec<f32>)>, String> {
    let texts: Vec<&str> = pending.iter().map(|c| c.content.as_str()).collect();
    if let Ok(vectors) = embedder.embed_documents(&texts) {
        if vectors.len() == pending.len() {
            return Ok(pending.iter().map(|c| c.id).zip(vectors).collect());
        }
    }

    let mut rows = Vec::with_capacity(pending.len());
    for chunk in pending {
        let vector = match embedder.embed_documents(&[chunk.content.as_str()]) {
            Ok(mut vectors) if vectors.len() == 1 => vectors.remove(0),
            _ => {
                // Only a model that still works may blame the chunk.
                embedder.embed_query("probe")?;
                eprintln!(
                    "indexer: chunk {} cannot be embedded; skipping it",
                    chunk.id
                );
                Vec::new()
            }
        };
        rows.push((chunk.id, vector));
    }
    Ok(rows)
}

/// An empty vector marks a chunk the model cannot embed; the vector leg skips its length.
fn save(store: &Store, rows: &[(i64, Vec<f32>)]) -> Result<(), String> {
    let mut attempt = 1;
    loop {
        match store.write(|conn| chunk::save_embeddings(conn, MODEL_ID, rows)) {
            Ok(()) => return Ok(()),
            Err(error) if attempt < SAVE_ATTEMPTS && is_busy(&error) => attempt += 1,
            Err(error) => return Err(error.to_string()),
        }
    }
}

fn is_busy(error: &StoreError) -> bool {
    matches!(
        error,
        StoreError::Sqlite(rusqlite::Error::SqliteFailure(failure, _))
            if matches!(failure.code, ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::DIMENSIONS;
    use crate::store::chunk::IndexProgress;
    use rusqlite::params;
    use tempfile::TempDir;

    const POISON: &str = "poison";
    const VECTOR_BYTES: i64 = 1024;

    type Hook = Box<dyn FnMut(&[&str])>;

    #[derive(Default)]
    struct FakeEmbedder {
        calls: Vec<Vec<String>>,
        broken: bool,
        before_call: Option<Hook>,
    }

    impl Embedder for FakeEmbedder {
        fn embed_documents(&mut self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
            if let Some(hook) = self.before_call.as_mut() {
                hook(texts);
            }
            self.calls
                .push(texts.iter().map(ToString::to_string).collect());
            if self.broken || texts.iter().any(|text| text.contains(POISON)) {
                return Err("decode failed".into());
            }
            Ok(texts.iter().map(|_| unit()).collect())
        }

        fn embed_query(&mut self, _: &str) -> Result<Vec<f32>, String> {
            if self.broken {
                return Err("decode failed".into());
            }
            Ok(unit())
        }
    }

    fn unit() -> Vec<f32> {
        let mut vector = vec![0.0; DIMENSIONS];
        vector[0] = 1.0;
        vector
    }

    struct FakeControl {
        pace: Pace,
        stop_after_batches: Option<usize>,
        batches: Vec<usize>,
        rests: Vec<Duration>,
    }

    impl FakeControl {
        fn new(pace: Pace) -> Self {
            Self {
                pace,
                stop_after_batches: None,
                batches: Vec::new(),
                rests: Vec::new(),
            }
        }
    }

    impl Control for FakeControl {
        fn should_stop(&mut self) -> bool {
            self.stop_after_batches
                .is_some_and(|limit| self.batches.len() >= limit)
        }

        fn pace(&mut self) -> Pace {
            self.pace
        }

        fn embedded(&mut self, count: usize) {
            self.batches.push(count);
        }

        fn rest(&mut self, rest: Duration) {
            self.rests.push(rest);
        }
    }

    /// Chunk `n` ends at time `n`, so the newest has the highest number.
    fn store_with(contents: &[&str]) -> (Store, TempDir) {
        let dir = tempfile::tempdir().expect("dir");
        let store = Store::open(dir.path().join("overlook.db")).expect("store");
        store
            .write(|conn| {
                for (at, content) in (0_i64..).zip(contents) {
                    conn.execute(
                        "INSERT INTO chunk (chat_guid, first_message_id, last_message_id,
                                            span_start_at, span_end_at, content)
                         VALUES ('chat', ?1, ?1, ?1, ?1, ?2)",
                        params![at, content],
                    )?;
                }
                Ok(())
            })
            .expect("seed");
        (store, dir)
    }

    fn numbered(count: usize) -> Vec<String> {
        (0..count).map(|n| format!("chunk {n:02}")).collect()
    }

    fn progress(store: &Store) -> IndexProgress {
        store.read(chunk::progress).expect("progress")
    }

    fn stored(store: &Store) -> Vec<(String, Option<String>, Option<i64>)> {
        store
            .read(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT content, model, LENGTH(embedding) FROM chunk ORDER BY span_end_at",
                )?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .expect("stored")
    }

    #[test]
    fn drains_pending_chunks_newest_first() {
        let contents = numbered(20);
        let refs: Vec<&str> = contents.iter().map(String::as_str).collect();
        let (store, _dir) = store_with(&refs);
        let mut embedder = FakeEmbedder::default();
        let mut control = FakeControl::new(Pace::Full);

        let outcome = run(&store, &mut embedder, &mut control).expect("run");

        assert_eq!(outcome, Outcome::Drained);
        assert_eq!(control.batches, [8, 8, 4]);
        let seen: Vec<String> = embedder.calls.concat();
        let mut newest_first = contents.clone();
        newest_first.reverse();
        assert_eq!(seen, newest_first);
        assert_eq!(
            progress(&store),
            IndexProgress {
                chunks: 20,
                embedded: 20
            }
        );
        assert!(stored(&store).iter().all(|(_, model, bytes)| {
            model.as_deref() == Some(MODEL_ID) && *bytes == Some(VECTOR_BYTES)
        }));
    }

    #[test]
    fn stops_between_batches_when_asked() {
        let contents = numbered(20);
        let refs: Vec<&str> = contents.iter().map(String::as_str).collect();
        let (store, _dir) = store_with(&refs);
        let mut control = FakeControl::new(Pace::Full);
        control.stop_after_batches = Some(1);

        let outcome = run(&store, &mut FakeEmbedder::default(), &mut control).expect("run");

        assert_eq!(outcome, Outcome::Stopped);
        assert_eq!(progress(&store).embedded, 8);
    }

    #[test]
    fn pauses_without_touching_the_model() {
        let (store, _dir) = store_with(&["a", "b"]);
        let mut embedder = FakeEmbedder::default();
        let mut control = FakeControl::new(Pace::Paused(PauseReason::Battery));

        let outcome = run(&store, &mut embedder, &mut control).expect("run");

        assert_eq!(outcome, Outcome::Paused(PauseReason::Battery));
        assert_eq!(embedder.calls.len(), 0);
        assert_eq!(progress(&store).embedded, 0);
    }

    #[test]
    fn gentle_pace_embeds_one_chunk_then_rests() {
        let (store, _dir) = store_with(&["a", "b", "c"]);
        let mut embedder = FakeEmbedder::default();
        let mut control = FakeControl::new(Pace::Gentle);

        let outcome = run(&store, &mut embedder, &mut control).expect("run");

        assert_eq!(outcome, Outcome::Drained);
        assert_eq!(control.batches, [1, 1, 1]);
        assert_eq!(control.rests.len(), 3);
        assert!(embedder.calls.iter().all(|call| call.len() == 1));
    }

    #[test]
    fn survives_a_chunk_deleted_while_it_was_being_embedded() {
        let contents = numbered(10);
        let refs: Vec<&str> = contents.iter().map(String::as_str).collect();
        let (store, dir) = store_with(&refs);
        let other = Store::open(dir.path().join("overlook.db")).expect("second handle");
        let mut deleted = false;
        let mut embedder = FakeEmbedder {
            before_call: Some(Box::new(move |_| {
                if !deleted {
                    deleted = true;
                    other
                        .write(|conn| {
                            conn.execute("DELETE FROM chunk WHERE content = 'chunk 08'", [])?;
                            Ok(())
                        })
                        .expect("delete");
                }
            })),
            ..FakeEmbedder::default()
        };
        let mut control = FakeControl::new(Pace::Full);

        let outcome = run(&store, &mut embedder, &mut control).expect("run");

        assert_eq!(outcome, Outcome::Drained);
        assert_eq!(
            progress(&store),
            IndexProgress {
                chunks: 9,
                embedded: 9
            }
        );
    }

    #[test]
    fn a_chunk_the_model_rejects_is_skipped_and_the_rest_are_embedded() {
        let (store, _dir) = store_with(&["a", "b poison", "c"]);
        let mut embedder = FakeEmbedder::default();
        let mut control = FakeControl::new(Pace::Full);

        let outcome = run(&store, &mut embedder, &mut control).expect("run");

        assert_eq!(outcome, Outcome::Drained);
        let lengths: Vec<Option<i64>> = stored(&store).into_iter().map(|row| row.2).collect();
        assert_eq!(lengths, [Some(VECTOR_BYTES), Some(0), Some(VECTOR_BYTES)]);
        assert_eq!(
            store
                .read(|conn| chunk::pending(conn, MODEL_ID, 10))
                .expect("pending"),
            []
        );
    }

    #[test]
    fn a_broken_model_fails_the_run_and_skips_nothing() {
        let (store, _dir) = store_with(&["a", "b"]);
        let mut embedder = FakeEmbedder {
            broken: true,
            ..FakeEmbedder::default()
        };
        let mut control = FakeControl::new(Pace::Full);

        assert!(run(&store, &mut embedder, &mut control).is_err());
        assert_eq!(progress(&store).embedded, 0);
    }

    #[test]
    fn vectors_from_another_model_are_replaced_last() {
        let (store, _dir) = store_with(&["old", "new"]);
        let old_id = store
            .read(|conn| {
                Ok(
                    conn.query_row("SELECT id FROM chunk WHERE content = 'old'", [], |r| {
                        r.get::<_, i64>(0)
                    })?,
                )
            })
            .expect("id");
        store
            .write(|conn| chunk::save_embeddings(conn, "previous-model", &[(old_id, unit())]))
            .expect("save");
        let mut embedder = FakeEmbedder::default();
        let mut control = FakeControl::new(Pace::Full);

        let outcome = run(&store, &mut embedder, &mut control).expect("run");

        assert_eq!(outcome, Outcome::Drained);
        assert_eq!(embedder.calls, [vec!["new"], vec!["old"]]);
        assert!(stored(&store)
            .iter()
            .all(|(_, model, _)| model.as_deref() == Some(MODEL_ID)));
    }
}
