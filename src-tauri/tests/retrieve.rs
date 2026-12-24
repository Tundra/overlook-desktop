//! Chunking during ingest and the `retrieve` legs, against a synthetic `chat.db`.

use crm_desktop_lib::addressbook::Names;
use crm_desktop_lib::store::chunk::{self, IndexProgress};
use crm_desktop_lib::store::query::{self, Candidate, QueryVector, RetrieveQuery, TimeRange};
use crm_desktop_lib::store::Store;
use rusqlite::{params, Connection};
use tempfile::TempDir;

mod common;

const T0: i64 = 700_000_000;
const ADA: &str = "iMessage;-;+15551234567";
const TRIP: &str = "iMessage;+;chat-trip";
const MODEL: &str = "test-model";

fn unix_ms(offset_secs: i64) -> i64 {
    (T0 + offset_secs + 978_307_200) * 1000
}

struct Fixture {
    chat_db: Connection,
    store: Store,
    next_row: i64,
    _dir: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let chat_db = common::empty_chat_db();
        chat_db
            .execute_batch(&format!(
                "INSERT INTO handle (ROWID, id) VALUES (1, '+15551234567'), (2, '+15559876543');
                 INSERT INTO chat (ROWID, guid, chat_identifier, display_name, style) VALUES
                    (1, '{ADA}', '+15551234567', NULL, 45),
                    (2, '{TRIP}', 'chat-trip', 'Japan trip', 43);
                 INSERT INTO chat_handle_join (chat_id, handle_id) VALUES (1, 1), (2, 1), (2, 2);"
            ))
            .expect("seed");
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path().join("overlook.db")).expect("open store");
        Self {
            chat_db,
            store,
            next_row: 1,
            _dir: dir,
        }
    }

    /// `handle_id` 0 is the user; `offset_secs` is relative to the fixture epoch.
    fn say(&mut self, chat_id: i64, handle_id: i64, offset_secs: i64, text: &str) -> i64 {
        let row = self.next_row;
        self.next_row += 1;
        self.chat_db
            .execute(
                "INSERT INTO message (ROWID, guid, text, date, is_from_me, handle_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    row,
                    format!("m{row}"),
                    text,
                    T0 + offset_secs,
                    handle_id == 0,
                    handle_id
                ],
            )
            .expect("message");
        self.chat_db
            .execute(
                "INSERT INTO chat_message_join (chat_id, message_id, message_date)
                 VALUES (?1, ?2, ?3)",
                params![chat_id, row, T0 + offset_secs],
            )
            .expect("join");
        row
    }

    fn ingest(&self) {
        let names = Names::from([("+15551234567".to_string(), "Ada Lovelace".to_string())]);
        self.store.ingest(&self.chat_db, &names).expect("ingest");
    }

    /// `(chunk id, content)` in time order for one chat.
    fn chunks(&self, chat: &str) -> Vec<(i64, String)> {
        self.store
            .read(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT id, content FROM chunk WHERE chat_guid = ?1
                      ORDER BY span_start_at, first_message_id",
                )?;
                let rows = stmt.query_map([chat], |r| Ok((r.get(0)?, r.get(1)?)))?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .expect("chunks")
    }

    fn progress(&self) -> IndexProgress {
        self.store.read(chunk::progress).expect("progress")
    }

    fn embed(&self, vectors: &[(i64, Vec<f32>)]) {
        self.store
            .write(|conn| chunk::save_embeddings(conn, MODEL, vectors))
            .expect("save");
    }

    fn retrieve(&self, query: &str, vector: Option<&[f32]>) -> Vec<Candidate> {
        self.retrieve_with(query, vector, None, TimeRange::default())
    }

    fn retrieve_with(
        &self,
        query: &str,
        vector: Option<&[f32]>,
        chats: Option<&[&str]>,
        range: TimeRange,
    ) -> Vec<Candidate> {
        let chats: Option<Vec<String>> =
            chats.map(|list| list.iter().map(ToString::to_string).collect());
        let request = RetrieveQuery {
            query,
            vector: vector.map(|values| QueryVector {
                model: MODEL,
                values,
            }),
            chat_guids: chats.as_deref(),
            range,
            limit: 10,
        };
        self.store
            .read(|conn| query::retrieve(conn, &request))
            .expect("retrieve")
            .candidates
    }
}

#[test]
fn ingest_chunks_each_chat_with_names_dates_and_group_title() {
    let mut fixture = Fixture::new();
    fixture.say(1, 0, 0, "Are you going to Japan in spring?");
    fixture.say(1, 1, 60, "Yes! Try Ichiran in Shibuya");
    fixture.say(2, 2, 120, "Booked the ryokan");
    fixture.ingest();

    let ada = fixture.chunks(ADA);
    assert_eq!(ada.len(), 1);
    assert_eq!(
        ada[0].1,
        "[2023-03-08] me: Are you going to Japan in spring?\n\
         [2023-03-08] Ada Lovelace: Yes! Try Ichiran in Shibuya"
    );
    let trip = fixture.chunks(TRIP);
    assert_eq!(trip.len(), 1);
    assert_eq!(
        trip[0].1,
        "Chat: Japan trip\n[2023-03-08] +15559876543: Booked the ryokan"
    );
    assert_eq!(
        fixture.progress(),
        IndexProgress {
            chunks: 2,
            embedded: 0
        }
    );
}

#[test]
fn new_messages_rebuild_only_the_open_window() {
    let mut fixture = Fixture::new();
    let body = "word ".repeat(60);
    for i in 0..12 {
        fixture.say(1, 1, i * 60, &body);
    }
    fixture.ingest();
    let before = fixture.chunks(ADA);
    assert!(
        before.len() >= 3,
        "expected several windows, got {}",
        before.len()
    );
    fixture.embed(
        &before
            .iter()
            .map(|(id, _)| (*id, vec![1.0, 0.0]))
            .collect::<Vec<_>>(),
    );

    fixture.say(1, 0, 13 * 60, "one more thing");
    fixture.ingest();
    let after = fixture.chunks(ADA);

    let kept = before.len() - 1;
    assert_eq!(after[..kept], before[..kept]);
    assert!(after
        .last()
        .expect("tail")
        .1
        .ends_with("me: one more thing"));
    // Earlier windows keep their vectors; the rebuilt tail waits for the indexer.
    assert_eq!(
        fixture.progress().embedded,
        i64::try_from(kept).expect("count")
    );
    let pending = fixture
        .store
        .read(|conn| chunk::pending(conn, MODEL, 10))
        .expect("pending");
    assert_eq!(pending.len(), after.len() - kept);
}

#[test]
fn an_older_message_arriving_late_rebuilds_from_its_window() {
    let mut fixture = Fixture::new();
    let body = "word ".repeat(60);
    for i in 0..12 {
        fixture.say(1, 1, i * 3600, &body);
    }
    fixture.ingest();
    let before = fixture.chunks(ADA);

    fixture.say(1, 0, 30, "a late arrival near the start");
    fixture.ingest();
    let after = fixture.chunks(ADA);

    assert!(after[0].1.contains("a late arrival near the start"));
    assert!(after
        .iter()
        .all(|(id, _)| before.iter().all(|(old, _)| old != id)));
}

#[test]
fn pending_chunks_come_newest_first() {
    let mut fixture = Fixture::new();
    fixture.say(1, 1, 0, "older chat");
    fixture.say(2, 2, 86_400, "newer chat");
    fixture.ingest();

    let pending = fixture
        .store
        .read(|conn| chunk::pending(conn, MODEL, 10))
        .expect("pending");
    assert!(pending[0].content.contains("newer chat"));
    assert!(pending[1].content.contains("older chat"));

    fixture.embed(&[(pending[0].id, vec![1.0]), (pending[1].id, vec![1.0])]);
    let stale = fixture
        .store
        .read(|conn| chunk::pending(conn, "another-model", 10))
        .expect("pending");
    assert_eq!(stale.len(), 2);
    assert_eq!(
        fixture
            .store
            .read(|conn| chunk::pending(conn, MODEL, 10))
            .expect("pending"),
        []
    );
}

#[test]
fn keyword_leg_ranks_by_matching_words_with_stemming_phrases_and_exclusion() {
    let mut fixture = Fixture::new();
    fixture.say(1, 1, 0, "The ramen restaurants in Shibuya were great");
    fixture.say(2, 2, 60, "I booked a restaurant for Friday");
    fixture.ingest();

    let both = fixture.retrieve("ramen restaurant", None);
    assert_eq!(both.len(), 2);
    assert_eq!(both[0].chat_guid, ADA);
    assert_eq!(both[0].keyword_rank, Some(1));
    assert_eq!(both[0].vector_rank, None);
    assert_eq!(both[1].keyword_rank, Some(2));

    let phrase = fixture.retrieve("\"restaurant for friday\"", None);
    assert_eq!(phrase.len(), 1);
    assert_eq!(phrase[0].chat_guid, TRIP);

    let excluded = fixture.retrieve("restaurant -ramen", None);
    assert_eq!(excluded.len(), 1);
    assert_eq!(excluded[0].chat_guid, TRIP);

    assert_eq!(fixture.retrieve("sushi", None), []);
    assert_eq!(fixture.retrieve("\" OR * ( -", None), []);
}

#[test]
fn vector_leg_ranks_by_similarity_and_merges_with_keyword_ranks() {
    let mut fixture = Fixture::new();
    fixture.say(1, 1, 0, "Let's grab noodles downtown");
    fixture.say(2, 2, 60, "The ramen was amazing");
    fixture.ingest();
    let ada = fixture.chunks(ADA)[0].0;
    let trip = fixture.chunks(TRIP)[0].0;
    fixture.embed(&[(ada, vec![1.0, 0.0]), (trip, vec![0.6, 0.8])]);

    let hits = fixture.retrieve("ramen", Some(&[1.0, 0.0]));
    let by_chat = |guid: &str| {
        hits.iter()
            .find(|c| c.chat_guid == guid)
            .expect("candidate")
    };
    assert_eq!(hits.len(), 2);
    assert_eq!(by_chat(TRIP).keyword_rank, Some(1));
    assert_eq!(by_chat(TRIP).vector_rank, Some(2));
    assert_eq!(by_chat(ADA).keyword_rank, None);
    assert_eq!(by_chat(ADA).vector_rank, Some(1));

    // A vector from another model, or of another size, is never compared.
    fixture
        .store
        .write(|conn| chunk::save_embeddings(conn, "other-model", &[(ada, vec![1.0, 0.0])]))
        .expect("save");
    let hits = fixture.retrieve("zzz", Some(&[1.0, 0.0]));
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].chat_guid, TRIP);
    assert_eq!(fixture.retrieve("zzz", Some(&[1.0, 0.0, 0.0])), []);
}

#[test]
fn filters_apply_to_both_legs() {
    let mut fixture = Fixture::new();
    fixture.say(1, 1, 0, "ramen in march");
    fixture.say(2, 2, 30 * 86_400, "ramen in april");
    fixture.ingest();
    let ada = fixture.chunks(ADA)[0].0;
    let trip = fixture.chunks(TRIP)[0].0;
    fixture.embed(&[(ada, vec![1.0]), (trip, vec![1.0])]);
    let vector: &[f32] = &[1.0];

    let only_trip =
        fixture.retrieve_with("ramen", Some(vector), Some(&[TRIP]), TimeRange::default());
    assert_eq!(only_trip.len(), 1);
    assert_eq!(only_trip[0].chat_guid, TRIP);
    assert_eq!(only_trip[0].keyword_rank, Some(1));
    assert_eq!(only_trip[0].vector_rank, Some(1));

    let march = TimeRange {
        after: None,
        before: Some(unix_ms(86_400)),
    };
    let early = fixture.retrieve_with("ramen", Some(vector), None, march);
    assert_eq!(early.len(), 1);
    assert_eq!(early[0].chat_guid, ADA);
    assert_eq!(early[0].span_end_at, "2023-03-08T20:26:40.000Z");
}

#[test]
fn reactions_stay_readable_but_are_left_out_of_search_windows() {
    let mut fixture = Fixture::new();
    fixture.say(1, 1, 0, "Try Ichiran in Shibuya");
    let reaction = fixture.say(1, 0, 60, "Loved “Try Ichiran in Shibuya”");
    fixture
        .chat_db
        .execute(
            "UPDATE message SET associated_message_type = 2000 WHERE ROWID = ?1",
            [reaction],
        )
        .expect("mark reaction");
    fixture.ingest();

    let windows = fixture.chunks(ADA);
    assert_eq!(windows.len(), 1);
    assert_eq!(
        windows[0].1,
        "[2023-03-08] Ada Lovelace: Try Ichiran in Shibuya"
    );

    let stored: i64 = fixture
        .store
        .read(|conn| Ok(conn.query_row("SELECT COUNT(*) FROM message", [], |r| r.get(0))?))
        .expect("count");
    assert_eq!(stored, 2);

    // A reaction arriving later does not reopen the window, so its vector is kept.
    fixture.embed(&[(windows[0].0, vec![1.0])]);
    let later = fixture.say(1, 1, 120, "Liked “ok”");
    fixture
        .chat_db
        .execute(
            "UPDATE message SET associated_message_type = 2001 WHERE ROWID = ?1",
            [later],
        )
        .expect("mark reaction");
    fixture.ingest();
    assert_eq!(fixture.chunks(ADA), windows);
    assert_eq!(fixture.progress().embedded, 1);
}

#[test]
fn a_removed_chat_loses_its_chunks() {
    let mut fixture = Fixture::new();
    fixture.say(1, 1, 0, "hello");
    fixture.say(2, 2, 60, "group hello");
    fixture.ingest();
    assert_eq!(fixture.progress().chunks, 2);

    fixture
        .chat_db
        .execute_batch(
            "DELETE FROM chat_message_join WHERE chat_id = 2; DELETE FROM chat WHERE ROWID = 2;",
        )
        .expect("delete chat");
    fixture.ingest();
    assert_eq!(fixture.progress().chunks, 1);
    assert_eq!(fixture.chunks(TRIP), []);
}
