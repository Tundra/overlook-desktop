//! Fingerprints what the app reads from a store, to compare two versions on the same data.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use overlook_lib::addressbook::Names;
use overlook_lib::chatdb::handle;
use overlook_lib::embed::MODEL_ID;
use overlook_lib::feeds::{self, IMESSAGE_STATS};
use overlook_lib::link::limit::TokenBucket;
use overlook_lib::link::methods::{QueryEmbedder, StoreHandler};
use overlook_lib::link::session::Handler;
use overlook_lib::people::{self, PeopleQuery};
use overlook_lib::rules::Rules;
use overlook_lib::state::AiVisibility;
use overlook_lib::store::{chunk, feed, query, Store};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

mod common;

const VECTOR_QUERIES: usize = 50;
const WORDS: usize = 60;

fn hash(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .fold(String::new(), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

/// A fixed but arbitrary order, so samples do not follow the store's own.
fn shuffled(mut items: Vec<String>) -> Vec<String> {
    items.sort_unstable();
    items.dedup();
    items.sort_by_cached_key(|item| hash(item));
    items
}

#[derive(Default)]
struct Report {
    lines: String,
    cases: usize,
    /// A rebuilt store numbers its chunks itself and has a random epoch.
    rebuilt: bool,
    /// Time per kind of case, the harness's own work included.
    spent: BTreeMap<String, Duration>,
    last: Option<Instant>,
}

impl Report {
    fn add(&mut self, kind: &str, mut value: Value) {
        let since = self.last.map_or(Duration::ZERO, |last| last.elapsed());
        *self.spent.entry(kind.to_owned()).or_default() += since;
        if self.rebuilt {
            if let Some(candidates) = value.get_mut("candidates").and_then(Value::as_array_mut) {
                for candidate in candidates {
                    candidate["id"] = Value::Null;
                }
            }
            if value.get("epoch").is_some() {
                value["epoch"] = Value::Null;
            }
        }
        let count = [
            "chats",
            "messages",
            "matches",
            "candidates",
            "items",
            "rows",
        ]
        .iter()
        .filter_map(|key| value.get(key).and_then(Value::as_array))
        .map(Vec::len)
        .chain(value.as_array().map(Vec::len))
        .sum::<usize>();
        self.cases += 1;
        let _ = writeln!(
            self.lines,
            "{:05} {kind} {count} {}",
            self.cases,
            hash(&value.to_string())
        );
        self.last = Some(Instant::now());
    }

    fn save(&self) {
        let out = std::env::var_os("PARITY_OUT").expect("PARITY_OUT");
        std::fs::write(out, &self.lines).expect("write");
        println!("{} cases, time per kind {:?}", self.cases, self.spent);
    }
}

#[derive(Default)]
struct FixedVector(Mutex<Vec<f32>>);

impl QueryEmbedder for FixedVector {
    fn model(&self) -> &str {
        MODEL_ID
    }

    fn embed_query(&self, _query: &str) -> Result<Vec<f32>, String> {
        Ok(self.0.lock().expect("vector").clone())
    }
}

fn handler(store: &Arc<Store>, rules: &Rules) -> StoreHandler {
    let rules = rules.clone();
    StoreHandler::new(store.clone(), "0.0.0", |_| {})
        .with_rules(move || rules.clone())
        .with_rate_limit(TokenBucket::per_minute(u32::MAX))
        .with_sync_rate_limit(TokenBucket::per_minute(u32::MAX))
}

fn call(handler: &StoreHandler, method: &str, params: Value) -> Value {
    handler
        .call(method, params)
        .unwrap_or_else(|_| panic!("{method} failed"))
}

struct Chats {
    guids: Vec<String>,
    handles: Vec<String>,
}

fn chats(store: &Store) -> Chats {
    let all = store.read(query::all_chats).expect("chats");
    Chats {
        guids: shuffled(all.iter().map(|chat| chat.chat_guid.clone()).collect()),
        handles: shuffled(
            all.iter()
                .filter(|chat| !chat.is_group)
                .map(|chat| handle::normalize(&chat.handle))
                .collect(),
        ),
    }
}

fn every<T: Clone>(items: &[T], nth: usize, first: usize) -> Vec<T> {
    items.iter().skip(first).step_by(nth).cloned().collect()
}

fn rule_sets(chats: &Chats) -> Vec<Rules> {
    let set = |items: Vec<String>| items.into_iter().collect::<HashSet<_>>();
    let added = Rules {
        visibility: AiVisibility::OverlookOnly,
        added_handles: set(every(&chats.handles, 5, 0)),
        stored_chats: set(every(&chats.guids, 7, 0)),
        ..Rules::default()
    };
    vec![
        Rules::default(),
        added.clone(),
        Rules {
            cloud_storage: true,
            visibility: AiVisibility::All,
            hidden_handles: set(every(&chats.handles, 11, 0)),
            hidden_chats: set(every(&chats.guids, 13, 1)),
            removed_chats: set(every(&chats.guids, 17, 2)),
            ..added
        },
    ]
}

/// Words and vectors that are really in the store.
struct Samples {
    words: Vec<String>,
    vectors: Vec<Vec<f32>>,
}

fn samples(store: &Arc<Store>, chats: &Chats) -> Samples {
    let handler = handler(store, &Rules::default());
    let mut words = Vec::new();
    for guid in chats.guids.iter().take(200) {
        let page = call(&handler, "messages.range", json!({"chatGuids": [guid]}));
        for message in page["messages"].as_array().expect("messages") {
            let body = message["body"].as_str().unwrap_or_default();
            words.extend(
                body.split(|c: char| !c.is_alphanumeric())
                    .filter(|word| (2..=12).contains(&word.chars().count()))
                    .map(str::to_lowercase),
            );
        }
    }
    let mut vectors = Vec::new();
    for guid in &chats.guids {
        if vectors.len() >= VECTOR_QUERIES {
            break;
        }
        let found = store
            .read(|conn| {
                let keys: Vec<String> = chunk::manifest(conn, guid, MODEL_ID)?
                    .into_iter()
                    .map(|entry| entry.key)
                    .take(1)
                    .collect();
                chunk::keyed_chunks(conn, guid, &keys, MODEL_ID)
            })
            .expect("chunks");
        vectors.extend(found.into_iter().filter_map(|chunk| chunk.embedding));
    }
    words = shuffled(words);
    words.truncate(WORDS);
    Samples { words, vectors }
}

fn dump(store: &Arc<Store>, report: &mut Report) {
    let chats = chats(store);
    let samples = samples(store, &chats);
    let counts = store.read(query::counts).expect("counts");
    report.add("counts", serde_json::to_value(counts).expect("json"));

    for rules in rule_sets(&chats) {
        let handler = handler(store, &rules);
        directory(&handler, &chats, &samples, report);
        ranges(&handler, &chats, report);
        grep(&handler, &chats, &samples, report);
        retrieve(store, &rules, &chats, &samples, report);
        people(store, &rules, &samples, report);
        feed(store, &rules, &handler, report);
    }
    uploads(store, &chats, report);
}

fn directory(handler: &StoreHandler, chats: &Chats, samples: &Samples, report: &mut Report) {
    let mut offset = 0;
    loop {
        let page = call(
            handler,
            "directory.list",
            json!({"offset": offset, "limit": 100}),
        );
        let len = page["chats"].as_array().expect("chats").len();
        report.add("directory.page", page);
        offset += 100;
        if len == 0 {
            break;
        }
    }
    for word in samples.words.iter().chain(chats.handles.iter().take(40)) {
        let params = json!({"query": word.to_uppercase()});
        report.add("directory.search", call(handler, "directory.list", params));
    }
    for guids in chats.guids.chunks(300) {
        let params = json!({"chatGuids": guids, "limit": 1000});
        report.add("directory.chats", call(handler, "directory.list", params));
    }
}

fn ranges(handler: &StoreHandler, chats: &Chats, report: &mut Report) {
    let range = |params: Value| call(handler, "messages.range", params);
    for guid in &chats.guids {
        let page = range(json!({"chatGuids": [guid], "limit": 500}));
        let middle = page["messages"].as_array().and_then(|messages| {
            let at = messages.get(messages.len() / 2)?["deliveredAt"].as_str()?;
            Some(at.to_owned())
        });
        report.add("range.newest", page);
        if let Some(at) = middle {
            for limit in [3, 500] {
                let params = json!({"chatGuids": [guid], "after": at, "limit": limit});
                report.add("range.after", range(params));
                let params = json!({"chatGuids": [guid], "before": at, "limit": limit});
                report.add("range.before", range(params));
            }
        }
        let first = json!({"chatGuids": [guid], "after": "2001-01-01T00:00:00Z", "limit": 500});
        report.add("range.oldest", range(first));
    }
    for guids in chats.guids.chunks(50) {
        report.add(
            "range.many",
            range(json!({"chatGuids": guids, "limit": 500})),
        );
    }
}

fn grep(handler: &StoreHandler, chats: &Chats, samples: &Samples, report: &mut Report) {
    let scope: Vec<String> = every(&chats.guids, 3, 0);
    for (index, word) in samples.words.iter().enumerate() {
        let next = &samples.words[(index + 1) % samples.words.len()];
        for params in [
            json!({"query": word, "limit": 50}),
            json!({"query": word, "limit": 50, "chatGuids": scope}),
            json!({"query": word, "after": "2023-01-01T00:00:00Z", "before": "2025-01-01T00:00:00Z"}),
            json!({"query": word.chars().take(2).collect::<String>()}),
            json!({"query": format!("{word} {next}")}),
        ] {
            report.add("grep", call(handler, "grep", params));
        }
    }
    for odd in ["100%", "a_b", "\"", "'", "\\", "?!"] {
        report.add("grep.odd", call(handler, "grep", json!({"query": odd})));
    }
}

fn retrieve(
    store: &Arc<Store>,
    rules: &Rules,
    chats: &Chats,
    samples: &Samples,
    report: &mut Report,
) {
    let words = &samples.words;
    let keyword = handler(store, rules);
    for (index, word) in words.iter().enumerate() {
        let (a, b) = (
            &words[(index + 1) % words.len()],
            &words[(index + 2) % words.len()],
        );
        for query in [
            word.clone(),
            format!("{word} {a} {b}"),
            format!("\"{word} {a}\" {b}"),
            format!("{word} -{a}"),
        ] {
            let params = json!({"query": query, "limit": 50});
            report.add("retrieve.words", call(&keyword, "retrieve", params));
        }
    }

    let vector = Arc::new(FixedVector::default());
    let both = handler(store, rules).with_embedder(vector.clone());
    let scope: Vec<String> = every(&chats.guids, 3, 0);
    let mut spent = Vec::new();
    for (index, values) in samples.vectors.iter().enumerate() {
        vector.0.lock().expect("vector").clone_from(values);
        let word = &words[index % words.len()];
        let start = Instant::now();
        let all = call(&both, "retrieve", json!({"query": word, "limit": 50}));
        spent.push(start.elapsed());
        report.add("retrieve.both", all);
        let params = json!({"query": word, "chatGuids": scope, "after": "2023-01-01T00:00:00Z"});
        report.add("retrieve.scoped", call(&both, "retrieve", params));
    }
    spent.sort_unstable();
    if let (Some(fastest), Some(median), Some(slowest)) =
        (spent.first(), spent.get(spent.len() / 2), spent.last())
    {
        println!("vector search: fastest {fastest:?}, median {median:?}, slowest {slowest:?}");
    }
}

fn people(store: &Arc<Store>, rules: &Rules, samples: &Samples, report: &mut Report) {
    let mut list = |query: Option<&str>, is_group: Option<bool>, offset: u32| {
        let page = store
            .read(|conn| {
                people::list(
                    conn,
                    rules,
                    &PeopleQuery {
                        query,
                        is_group,
                        limit: 100,
                        offset,
                    },
                )
            })
            .expect("people");
        report.add("people", serde_json::to_value(page).expect("json"));
    };
    for is_group in [None, Some(true), Some(false)] {
        for offset in [0, 100, 300] {
            list(None, is_group, offset);
        }
        for word in samples.words.iter().take(20) {
            list(Some(word), is_group, 0);
        }
    }
    let hidden = store
        .read(|conn| people::hidden(conn, rules))
        .expect("hidden");
    report.add("hidden", serde_json::to_value(hidden).expect("json"));
}

fn feed(store: &Arc<Store>, rules: &Rules, handler: &StoreHandler, report: &mut Report) {
    let mut stats = store
        .read(|conn| feeds::imessage_stats(conn, rules))
        .expect("stats");
    stats.sort_by(|a, b| a.0.cmp(&b.0));
    report.add("feed.stats", json!(stats));

    feeds::reconcile(store, rules).expect("reconcile");
    let head = store
        .read(|conn| feed::head(conn, IMESSAGE_STATS))
        .expect("head");
    for since in [0, head.head / 2, head.head] {
        for limit in [7, 500] {
            let params = json!({"feed": IMESSAGE_STATS, "since": since, "limit": limit});
            report.add("feed.changes", call(handler, "feed.changes", params));
        }
    }
    let digest = store
        .read(|conn| feed::digest(conn, IMESSAGE_STATS))
        .expect("digest");
    report.add("feed.digest", json!(digest));
}

fn uploads(store: &Arc<Store>, chats: &Chats, report: &mut Report) {
    let all = store
        .read(|conn| chunk::manifests(conn, MODEL_ID))
        .expect("manifests");
    for guid in &chats.guids {
        let manifest = store
            .read(|conn| chunk::manifest(conn, guid, MODEL_ID))
            .expect("manifest");
        assert_eq!(all.get(guid).cloned().unwrap_or_default(), manifest);
        let keys: Vec<String> = manifest.iter().map(|entry| entry.key.clone()).collect();
        let entries: Vec<_> = manifest.iter().map(|e| (&e.key, e.embedded)).collect();
        report.add("upload.manifest", json!(entries));
        let chunks = store
            .read(|conn| chunk::keyed_chunks(conn, guid, &keys, MODEL_ID))
            .expect("chunks");
        let rows: Vec<Value> = chunks
            .iter()
            .map(|c| {
                json!([
                    c.key,
                    c.content,
                    c.span_start_at,
                    c.span_end_at,
                    c.first_message_guid,
                    c.last_message_guid,
                    c.embedding
                ])
            })
            .collect();
        report.add("upload.chunks", json!(rows));
    }
}

fn env_path(name: &str) -> PathBuf {
    std::env::var_os(name).expect(name).into()
}

#[test]
#[ignore = "needs PARITY_STORE and PARITY_OUT"]
fn stored_outputs() {
    let start = Instant::now();
    let store = Arc::new(Store::open(env_path("PARITY_STORE")).expect("open"));
    println!("opened in {:?}", start.elapsed());
    let mut report = Report::default();
    dump(&store, &mut report);
    report.save();
}

/// A vector that depends on the text alone, in place of the model.
fn stand_in_vector(text: &str) -> Vec<f32> {
    let vector: Vec<f32> = (0..8)
        .flat_map(|part| Sha256::digest(format!("{part}{text}")).to_vec())
        .map(|byte| f32::from(byte) - 127.5)
        .collect();
    let length = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
    vector.into_iter().map(|v| v / length).collect()
}

fn embed_all(store: &Store) {
    loop {
        let pending = store
            .read(|conn| chunk::pending(conn, MODEL_ID, 500))
            .expect("pending");
        if pending.is_empty() {
            return;
        }
        let vectors: Vec<_> = pending
            .iter()
            .map(|chunk| (chunk.id, stand_in_vector(&chunk.content)))
            .collect();
        store
            .write(|conn| chunk::save_embeddings(conn, MODEL_ID, &vectors))
            .expect("save");
    }
}

fn some_names(chat_db: &Connection) -> Names {
    let handles: Vec<String> = chat_db
        .prepare("SELECT id FROM handle")
        .expect("prepare")
        .query_map([], |r| r.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("handles");
    every(&shuffled(handles), 3, 0)
        .iter()
        .enumerate()
        .map(|(index, id)| (handle::normalize(id), format!("Person {index}")))
        .collect()
}

fn ingest(store: &Arc<Store>, chat_db: &Connection, names: &Names, report: &mut Report) {
    let start = Instant::now();
    let outcome = store.ingest(chat_db, names).expect("ingest");
    println!("ingested in {:?}", start.elapsed());
    report.add(
        "ingest",
        json!([outcome.messages_added, outcome.rebuilt, outcome.changed()]),
    );
    embed_all(store);
    dump(store, report);
}

fn open_messages(path: &Path) -> Connection {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("messages")
}

#[test]
#[ignore = "needs PARITY_MESSAGES and PARITY_OUT"]
fn ingested_outputs() {
    let chat_db = open_messages(&env_path("PARITY_MESSAGES"));
    let dir = tempfile::tempdir().expect("dir");
    let store = Arc::new(Store::open(dir.path().join("overlook.db")).expect("open"));
    let mut report = Report {
        rebuilt: true,
        ..Report::default()
    };
    ingest(&store, &chat_db, &some_names(&chat_db), &mut report);
    report.save();
}

fn synthetic_messages() -> Connection {
    let conn = common::empty_chat_db();
    for id in 1..=12 {
        conn.execute(
            "INSERT INTO handle (ROWID, id) VALUES (?1, ?2)",
            (id, format!("+1555000{:04}", id * 7)),
        )
        .expect("handle");
        let group = id % 4 == 0;
        conn.execute(
            "INSERT INTO chat (ROWID, guid, chat_identifier, display_name, style, group_id,
                               original_group_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            (
                id,
                format!("chat-{id}"),
                if group {
                    format!("chat{id}")
                } else {
                    format!("+1555000{:04}", id * 7)
                },
                (id == 8).then_some("Ski trip"),
                if group { 43 } else { 45 },
                group.then(|| format!("group-{id}")),
                group.then(|| format!("group-{}", id - 4)),
            ),
        )
        .expect("chat");
        for member in if group { 1..=id / 2 } else { id..=id } {
            conn.execute("INSERT INTO chat_handle_join VALUES (?1, ?2)", (id, member))
                .expect("member");
        }
    }
    say(&conn, 1, 600);
    conn
}

fn say(conn: &Connection, from: i64, count: i64) {
    const TEXT: [&str; 7] = [
        "dinner on friday at the harbour",
        "running late, sorry",
        "did you book the cabin for the ski trip?",
        "100% yes",
        "the a_b test finished",
        "see you there",
        "can you send the photos from the lake",
    ];
    for row in from..from + count {
        let chat = row * 5 % 12 + 1;
        let text = TEXT[usize::try_from(row % 7).expect("index")];
        let at = 700_000_000 + row / 3 * 60;
        conn.execute(
            "INSERT INTO message (ROWID, guid, text, date, is_from_me, handle_id,
                                  associated_message_type)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            (
                row,
                format!("message-{row}"),
                (row % 19 != 0).then(|| format!("{text} {row}")),
                at,
                row % 3 == 0,
                if chat % 4 == 0 { row % 2 + 1 } else { chat },
                if row % 23 == 0 { 2000 } else { 0 },
            ),
        )
        .expect("message");
        conn.execute(
            "INSERT INTO chat_message_join VALUES (?1, ?2, ?3)",
            (chat, row, at + chat),
        )
        .expect("join");
    }
}

#[test]
#[ignore = "needs PARITY_OUT"]
fn synthetic_outputs() {
    let mut chat_db = synthetic_messages();
    let names = some_names(&chat_db);
    let dir = tempfile::tempdir().expect("dir");
    let store = Arc::new(Store::open(dir.path().join("overlook.db")).expect("open"));
    let mut report = Report {
        rebuilt: true,
        ..Report::default()
    };
    ingest(&store, &chat_db, &names, &mut report);

    say(&chat_db, 601, 100);
    chat_db
        .execute_batch("INSERT INTO chat_message_join VALUES (1, 700, 800000000);")
        .expect("one message in two chats");
    ingest(&store, &chat_db, &names, &mut report);

    chat_db
        .execute_batch(
            "DELETE FROM chat_message_join WHERE chat_id = 3;
             DELETE FROM chat WHERE ROWID = 3;",
        )
        .expect("deleted chat");
    ingest(&store, &chat_db, &names, &mut report);

    chat_db
        .execute_batch(
            "UPDATE chat SET ROWID = 40 WHERE ROWID = 5;
             UPDATE chat_message_join SET chat_id = 40 WHERE chat_id = 5;
             UPDATE chat_handle_join SET chat_id = 40 WHERE chat_id = 5;",
        )
        .expect("renumbered chat");
    say(&chat_db, 701, 10);
    ingest(&store, &chat_db, &Names::new(), &mut report);

    chat_db = common::empty_chat_db();
    chat_db
        .execute_batch(
            "INSERT INTO handle (ROWID, id) VALUES (1, '+15550000007'), (2, 'new@example.com');
             INSERT INTO chat (ROWID, guid, chat_identifier, style) VALUES
                (1, 'chat-new', 'new@example.com', 45), (2, 'chat-1', '+15550000007', 45);
             INSERT INTO chat_handle_join VALUES (1, 2), (2, 1);
             INSERT INTO message (ROWID, guid, text, date, handle_id) VALUES
                (1, 'message-1', 'hello again', 700000000, 1), (2, 'n-2', 'new phone', 700000100, 2);
             INSERT INTO chat_message_join VALUES (2, 1, 700000000), (1, 2, 700000100);",
        )
        .expect("replaced");
    ingest(&store, &chat_db, &names, &mut report);
    report.save();
}
