//! Optional developer tool: scores on-device search against an eval set you supply.
//!
//! Builds a fresh local store from a chat.db, resolves each gold message to the
//! search windows that contain it, runs every query through `retrieve`, and
//! reports where the first gold window ranks in the keyword leg, the vector leg
//! and their fusion. Prints counts and ranks only, never message text.
//!
//! ```sh
//! cargo run --example search_eval -- \
//!     --chat-db path/to/chat.db --eval path/to/eval.json \
//!     --model path/to/embeddinggemma-2-Q8_0.gguf
//! ```
//!
//! The eval file is a JSON array of [`Item`]s. Without `--model` only the
//! keyword leg is scored.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;

use overlook_lib::addressbook::Names;
use overlook_lib::chatdb::time::unix_ms_from_iso;
use overlook_lib::chatdb::{self, handle};
use overlook_lib::embed::llama::{LlamaEmbedder, INDEXING};
use overlook_lib::embed::{Embedder, MODEL_ID};
use overlook_lib::store::chunk;
use overlook_lib::store::query::{self, GrepQuery, QueryVector, RetrieveQuery, TimeRange};
use overlook_lib::store::Store;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// Deep enough to tell "ranked low" from "not retrieved".
const LEG_DEPTH: u32 = 50;
const DEFAULT_FUSION: Fusion = Fusion {
    k: 60.0,
    vector_weight: 0.5,
};
const GRID_K: [f64; 4] = [5.0, 10.0, 20.0, 60.0];
const GRID_VECTOR_WEIGHT: [f64; 4] = [0.3, 0.5, 0.7, 1.0];
const CUTOFFS: [usize; 4] = [1, 5, 10, 20];
/// The cloud copy and chat.db can round a timestamp differently.
const TIME_SLACK_MS: i64 = 1500;

#[derive(Deserialize)]
struct Item {
    id: String,
    category: String,
    queries: Vec<String>,
    literal: Option<String>,
    scope: Scope,
    gold: Vec<Gold>,
}

#[derive(Deserialize)]
struct Scope {
    contact: Option<String>,
    after: Option<String>,
    before: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Gold {
    contact: String,
    handle: Option<String>,
    delivered_at: String,
    snippet: String,
}

/// A gold message found in the store.
struct Resolved {
    message_id: i64,
    chat_guid: String,
    chunk_ids: HashSet<String>,
}

/// Weighted reciprocal rank fusion: a leg adds `weight / (k + rank)`.
#[derive(Clone, Copy)]
struct Fusion {
    k: f64,
    vector_weight: f64,
}

/// What both legs returned for one query, best first, and which windows are gold.
struct QueryLegs {
    keyword: Vec<String>,
    vector: Vec<String>,
    gold: HashSet<String>,
}

impl QueryLegs {
    fn first_gold(&self, ranked: &[&str]) -> Option<usize> {
        ranked
            .iter()
            .position(|id| self.gold.contains(*id))
            .map(|position| position + 1)
    }

    fn fused_rank(&self, fusion: Fusion) -> Option<usize> {
        let mut scores: HashMap<&str, f64> = HashMap::new();
        for (ranked, weight) in [(&self.keyword, 1.0), (&self.vector, fusion.vector_weight)] {
            for (position, id) in (1u32..).zip(ranked.iter()) {
                *scores.entry(id).or_default() += weight / (fusion.k + f64::from(position));
            }
        }
        let mut fused: Vec<(&str, f64)> = scores.into_iter().collect();
        fused.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(b.0)));
        let fused: Vec<&str> = fused.into_iter().map(|(id, _)| id).collect();
        self.first_gold(&fused)
    }

    fn ranks(&self, fusion: Fusion) -> Ranks {
        fn ids(leg: &[String]) -> Vec<&str> {
            leg.iter().map(String::as_str).collect()
        }
        Ranks {
            keyword: self.first_gold(&ids(&self.keyword)),
            vector: self.first_gold(&ids(&self.vector)),
            fused: self.fused_rank(fusion),
        }
    }
}

#[derive(Default, Clone, Copy, Serialize)]
struct Ranks {
    keyword: Option<usize>,
    vector: Option<usize>,
    fused: Option<usize>,
}

#[derive(Serialize)]
struct ItemResult {
    id: String,
    category: String,
    gold: usize,
    gold_resolved: usize,
    /// One entry per query.
    queries: Vec<Ranks>,
    #[serde(skip)]
    legs: Vec<QueryLegs>,
    literal: Option<LiteralSearch>,
}

/// A substring search for the item's `literal`.
#[derive(Clone, Copy, Serialize)]
struct LiteralSearch {
    /// Rank of the first gold message, when it was found.
    rank: Option<usize>,
}

#[derive(Default)]
struct Tally {
    queries: usize,
    hits: [[usize; CUTOFFS.len()]; 3],
    reciprocal: [f64; 3],
}

impl Tally {
    fn add(&mut self, ranks: Ranks) {
        self.queries += 1;
        for (leg, rank) in [ranks.keyword, ranks.vector, ranks.fused]
            .into_iter()
            .enumerate()
        {
            let Some(rank) = rank else { continue };
            for (slot, cutoff) in CUTOFFS.iter().enumerate() {
                if rank <= *cutoff {
                    self.hits[leg][slot] += 1;
                }
            }
            #[allow(clippy::cast_precision_loss)]
            {
                self.reciprocal[leg] += 1.0 / rank as f64;
            }
        }
    }

    fn row(&self, label: &str, leg: usize) -> String {
        #[allow(clippy::cast_precision_loss)]
        let share = |count: usize| 100.0 * count as f64 / self.queries.max(1) as f64;
        #[allow(clippy::cast_precision_loss)]
        let mrr = self.reciprocal[leg] / self.queries.max(1) as f64;
        format!(
            "  {label:<8} R@1 {:>5.1}%  R@5 {:>5.1}%  R@10 {:>5.1}%  R@20 {:>5.1}%  MRR {mrr:.3}",
            share(self.hits[leg][0]),
            share(self.hits[leg][1]),
            share(self.hits[leg][2]),
            share(self.hits[leg][3]),
        )
    }
}

struct Args {
    chat_db: PathBuf,
    eval: PathBuf,
    /// Kept between runs so windows are embedded once; a temporary store when absent.
    store: Option<PathBuf>,
    model: Option<PathBuf>,
    out: Option<PathBuf>,
    details: bool,
}

fn parse_args() -> Args {
    let mut chat_db: Option<PathBuf> = None;
    let mut eval: Option<PathBuf> = None;
    let mut store: Option<PathBuf> = None;
    let mut model: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut details = false;
    let mut raw = std::env::args().skip(1);
    while let Some(flag) = raw.next() {
        match flag.as_str() {
            "--chat-db" => chat_db = Some(raw.next().expect("--chat-db needs a path").into()),
            "--eval" => eval = Some(raw.next().expect("--eval needs a path").into()),
            "--store" => store = Some(raw.next().expect("--store needs a path").into()),
            "--model" => model = Some(raw.next().expect("--model needs a path").into()),
            "--out" => out = Some(raw.next().expect("--out needs a path").into()),
            "--details" => details = true,
            other => panic!("unknown argument {other}"),
        }
    }
    Args {
        chat_db: chat_db.expect("--chat-db is required"),
        eval: eval.expect("--eval is required"),
        store,
        model,
        out,
        details,
    }
}

fn main() {
    let args = parse_args();
    let items: Vec<Item> =
        serde_json::from_slice(&std::fs::read(&args.eval).expect("read eval set")).expect("parse");

    let dir = tempfile::tempdir().expect("tempdir");
    let store_path = args
        .store
        .clone()
        .unwrap_or_else(|| dir.path().join("overlook.db"));
    let store = Store::open(store_path).expect("open store");
    let chat_db = chatdb::open(&args.chat_db).expect("open chat.db");
    let started = Instant::now();
    let outcome = store.ingest(&chat_db, &names_from(&items)).expect("ingest");
    let progress = store.read(chunk::progress).expect("progress");
    println!(
        "Ingested {} new messages in {:.1}s; the store has {} search windows",
        outcome.messages_added,
        started.elapsed().as_secs_f64(),
        progress.chunks
    );

    let query_vectors = match &args.model {
        Some(model) => embed_everything(&store, model, &items),
        None => HashMap::new(),
    };

    let raw = Connection::open(store.path()).expect("open store");
    let results: Vec<ItemResult> = items
        .iter()
        .map(|item| evaluate(&store, &raw, item, &query_vectors))
        .collect();

    report(&results, args.details);
    if let Some(out) = args.out {
        std::fs::write(
            &out,
            serde_json::to_vec_pretty(&results).expect("serialize"),
        )
        .expect("write results");
        println!("\nPer-item results written to {}", out.display());
    }
}

/// Embeds every search window in the store, then every query in the eval set.
fn embed_everything(
    store: &Store,
    model: &std::path::Path,
    items: &[Item],
) -> HashMap<String, Vec<f32>> {
    const BATCH: u32 = 4;
    let mut embedder = LlamaEmbedder::load(model, INDEXING).expect("load model");
    let started = Instant::now();
    let mut window_count = 0usize;
    loop {
        let pending = store
            .read(|conn| chunk::pending(conn, MODEL_ID, BATCH))
            .expect("pending");
        if pending.is_empty() {
            break;
        }
        let texts: Vec<&str> = pending.iter().map(|p| p.content.as_str()).collect();
        let vectors = embedder.embed_documents(&texts).expect("embed documents");
        let rows: Vec<(i64, Vec<f32>)> = pending.iter().map(|p| p.id).zip(vectors).collect();
        store
            .write(|conn| chunk::save_embeddings(conn, MODEL_ID, &rows))
            .expect("save embeddings");
        window_count += rows.len();
    }
    let seconds = started.elapsed().as_secs_f64();
    #[allow(clippy::cast_precision_loss)]
    let rate = window_count as f64 / seconds.max(f64::EPSILON);
    println!("Embedded {window_count} windows in {seconds:.0}s ({rate:.1} per second)");

    items
        .iter()
        .flat_map(|item| &item.queries)
        .map(|query| {
            let vector = embedder.embed_query(query).expect("embed query");
            (query.clone(), vector)
        })
        .collect()
}

/// The eval set names each direct chat's contact, standing in for the Mac's Contacts.
fn names_from(items: &[Item]) -> Names {
    items
        .iter()
        .flat_map(|item| &item.gold)
        .filter_map(|gold| {
            let handle = gold.handle.as_deref()?;
            Some((handle::normalize(handle), gold.contact.clone()))
        })
        .collect()
}

fn evaluate(
    store: &Store,
    raw: &Connection,
    item: &Item,
    vectors: &HashMap<String, Vec<f32>>,
) -> ItemResult {
    let resolved: Vec<Resolved> = item
        .gold
        .iter()
        .filter_map(|gold| resolve(raw, gold))
        .collect();
    let gold_chunks: HashSet<&str> = resolved
        .iter()
        .flat_map(|r| r.chunk_ids.iter().map(String::as_str))
        .collect();

    // A scoped question searches the chats its gold lives in, as a contact filter would.
    let scope_chats: Option<Vec<String>> = item.scope.contact.as_ref().and_then(|_| {
        let chats: HashSet<&str> = resolved.iter().map(|r| r.chat_guid.as_str()).collect();
        (!chats.is_empty()).then(|| chats.into_iter().map(str::to_owned).collect())
    });
    let range = TimeRange {
        after: item.scope.after.as_deref().and_then(unix_ms_from_iso),
        before: item.scope.before.as_deref().and_then(unix_ms_from_iso),
    };

    let legs: Vec<QueryLegs> = if resolved.is_empty() {
        Vec::new()
    } else {
        item.queries
            .iter()
            .map(|query| {
                let vector = vectors.get(query).map(Vec::as_slice);
                run_query(
                    store,
                    query,
                    vector,
                    scope_chats.as_deref(),
                    range,
                    &gold_chunks,
                )
            })
            .collect()
    };

    let literal = item
        .literal
        .as_deref()
        .filter(|_| !resolved.is_empty())
        .map(|literal| {
            let gold_messages: HashSet<i64> = resolved.iter().map(|r| r.message_id).collect();
            LiteralSearch {
                rank: grep_rank(
                    store,
                    raw,
                    literal,
                    scope_chats.as_deref(),
                    range,
                    &gold_messages,
                ),
            }
        });

    ItemResult {
        id: item.id.clone(),
        category: item.category.clone(),
        gold: item.gold.len(),
        gold_resolved: resolved.len(),
        queries: legs.iter().map(|legs| legs.ranks(DEFAULT_FUSION)).collect(),
        legs,
        literal,
    }
}

fn resolve(conn: &Connection, gold: &Gold) -> Option<Resolved> {
    let at = unix_ms_from_iso(&gold.delivered_at)?;
    let found: Option<(i64, String, i64)> = conn
        .query_row(
            "SELECT message.id, external_conversation_id, delivered_at
               FROM conversation_message message
               JOIN conversation ON conversation.id = conversation_id
              WHERE delivered_at BETWEEN ?1 AND ?2 AND instr(body, ?3) > 0
              ORDER BY ABS(delivered_at - ?4) LIMIT 1",
            params![at - TIME_SLACK_MS, at + TIME_SLACK_MS, gold.snippet, at],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .expect("resolve gold");
    let (message_id, chat_guid, delivered_at) = found?;

    let mut stmt = conn
        .prepare(
            "SELECT chunk.id FROM embedding_chunk chunk
               JOIN conversation ON conversation.id = source_id
              WHERE external_conversation_id = ?1
                AND (span_start_at, first_message_id) <= (?2, ?3)
                AND (span_end_at, last_message_id) >= (?2, ?3)",
        )
        .expect("prepare");
    let chunk_ids = stmt
        .query_map(params![chat_guid, delivered_at, message_id], |r| {
            r.get::<_, i64>(0).map(|id| id.to_string())
        })
        .expect("chunks")
        .collect::<Result<_, _>>()
        .expect("chunk ids");
    Some(Resolved {
        message_id,
        chat_guid,
        chunk_ids,
    })
}

fn run_query(
    store: &Store,
    query: &str,
    vector: Option<&[f32]>,
    chats: Option<&[String]>,
    range: TimeRange,
    gold: &HashSet<&str>,
) -> QueryLegs {
    let request = RetrieveQuery {
        query,
        vector: vector.map(|values| QueryVector {
            model: MODEL_ID,
            values,
        }),
        chat_guids: chats,
        range,
        limit: LEG_DEPTH,
    };
    let retrieved = store
        .read(|conn| query::retrieve(conn, &request))
        .expect("retrieve");

    let leg = |rank: fn(&query::Candidate) -> Option<u32>| -> Vec<String> {
        let mut ranked: Vec<(u32, &str)> = retrieved
            .candidates
            .iter()
            .filter_map(|c| Some((rank(c)?, c.id.as_str())))
            .collect();
        ranked.sort_unstable();
        ranked.into_iter().map(|(_, id)| id.to_owned()).collect()
    };
    QueryLegs {
        keyword: leg(|c| c.keyword_rank),
        vector: leg(|c| c.vector_rank),
        gold: gold.iter().map(|id| (*id).to_owned()).collect(),
    }
}

fn grep_rank(
    store: &Store,
    raw: &Connection,
    literal: &str,
    chats: Option<&[String]>,
    range: TimeRange,
    gold: &HashSet<i64>,
) -> Option<usize> {
    let request = GrepQuery {
        query: literal,
        chat_guids: chats,
        range,
        limit: LEG_DEPTH,
    };
    let result = store
        .read(|conn| query::grep(conn, &request))
        .expect("grep");
    let mut by_guid = raw
        .prepare("SELECT id FROM conversation_message WHERE external_message_id = ?1")
        .expect("prepare");
    result
        .matches
        .iter()
        .position(|message| {
            by_guid
                .query_row([&message.id], |r| r.get::<_, i64>(0))
                .is_ok_and(|id| gold.contains(&id))
        })
        .map(|position| position + 1)
}

fn report(results: &[ItemResult], details: bool) {
    let gold: usize = results.iter().map(|r| r.gold).sum();
    let resolved: usize = results.iter().map(|r| r.gold_resolved).sum();
    let answerable = results.iter().filter(|r| r.gold > 0).count();
    let scored = results.iter().filter(|r| !r.queries.is_empty()).count();
    println!(
        "Gold messages found in this store: {resolved} of {gold}. Questions scored: {scored} of {answerable} (plus {} with no answer by design).",
        results.len() - answerable
    );

    let mut overall = Tally::default();
    let mut best_of = Tally::default();
    let mut by_category: BTreeMap<&str, Tally> = BTreeMap::new();
    for result in results.iter().filter(|r| !r.queries.is_empty()) {
        for ranks in &result.queries {
            overall.add(*ranks);
            by_category.entry(&result.category).or_default().add(*ranks);
        }
        let best = |pick: fn(&Ranks) -> Option<usize>| result.queries.iter().filter_map(pick).min();
        best_of.add(Ranks {
            keyword: best(|r| r.keyword),
            vector: best(|r| r.vector),
            fused: best(|r| r.fused),
        });
    }

    println!("\nPer query ({} queries):", overall.queries);
    print_tally(&overall);
    println!("\nBest query per question ({} questions):", best_of.queries);
    print_tally(&best_of);
    println!("\nBy category, fused, per query:");
    for (category, tally) in &by_category {
        println!(
            "{}",
            tally.row(&format!("{category} ({})", tally.queries), 2)
        );
    }

    let literal: Vec<LiteralSearch> = results.iter().filter_map(|r| r.literal).collect();
    if !literal.is_empty() {
        let found = literal
            .iter()
            .filter(|search| search.rank.is_some())
            .count();
        let top = literal
            .iter()
            .filter(|search| search.rank.is_some_and(|rank| rank <= 5))
            .count();
        println!(
            "\nSubstring search for literal items: gold found for {found} of {} ({top} in the top 5).",
            literal.len()
        );
    }

    let has_vectors = results
        .iter()
        .flat_map(|r| &r.legs)
        .any(|legs| !legs.vector.is_empty());
    if has_vectors {
        println!("\nFusion settings, per query:");
        for k in GRID_K {
            for vector_weight in GRID_VECTOR_WEIGHT {
                let mut tally = Tally::default();
                for legs in results.iter().flat_map(|r| &r.legs) {
                    tally.add(Ranks {
                        fused: legs.fused_rank(Fusion { k, vector_weight }),
                        ..Ranks::default()
                    });
                }
                println!(
                    "{}",
                    tally.row(&format!("k={k:<2} w={vector_weight:.1}"), 2)
                );
            }
        }
    }

    if details {
        println!("\nPer item (keyword / vector / fused rank of the first gold window, per query):");
        for result in results {
            let ranks: Vec<String> = result
                .queries
                .iter()
                .map(|r| format!("{}/{}/{}", show(r.keyword), show(r.vector), show(r.fused)))
                .collect();
            println!(
                "  {:<34} gold {}/{}  {}",
                result.id,
                result.gold_resolved,
                result.gold,
                ranks.join("  ")
            );
        }
    }
}

fn print_tally(tally: &Tally) {
    println!("{}", tally.row("keyword", 0));
    println!("{}", tally.row("vector", 1));
    println!("{}", tally.row("fused", 2));
}

fn show(rank: Option<usize>) -> String {
    rank.map_or_else(|| "-".to_owned(), |rank| rank.to_string())
}
