//! The cloud copy's chunk upload against a fake server that keeps what it is sent, over a real
//! local store built from a synthetic `chat.db`.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use overlook_lib::addressbook::Names;
use overlook_lib::chatdb::sync_queries::list_chat_summaries;
use overlook_lib::embed::{DIMENSIONS, MODEL_ID};
use overlook_lib::feeds::forget_uploads;
use overlook_lib::rules::ChatFacts;
use overlook_lib::state::{forget_chunk_acks, StateStore};
use overlook_lib::store::{chunk, Store};
use overlook_lib::sync::access::set_cloud_storage;
use overlook_lib::sync::api::{
    ChunkChatResult, ChunkManifestRequest, ChunkSyncError, ChunkSyncResponse, ChunkUploadRequest,
};
use overlook_lib::sync::chunks::{self, ChunkCache, ChunkPass, ChunkServer};
use rusqlite::Connection;
use tempfile::TempDir;

mod common;
mod raw;

const ADA: &str = "iMessage;-;+15551234567";
const BOB: &str = "iMessage;-;+15559876543";

/// Two direct chats; Ada's has enough text for several chunks.
fn chat_db() -> Connection {
    let conn = common::empty_chat_db();
    conn.execute_batch(&format!(
        "INSERT INTO handle (ROWID, id) VALUES (1, '+15551234567'), (2, '+15559876543');
         INSERT INTO chat (ROWID, guid, chat_identifier, style) VALUES
            (1, '{ADA}', '+15551234567', 45), (2, '{BOB}', '+15559876543', 45);
         INSERT INTO chat_handle_join (chat_id, handle_id) VALUES (1, 1), (2, 2);"
    ))
    .expect("seed chats");
    for id in 1..=12 {
        add_message(
            &conn,
            id,
            1,
            &format!("message {id} {}", "about the trip ".repeat(30)),
        );
    }
    add_message(&conn, 13, 2, "bob says hi");
    conn
}

fn add_message(conn: &Connection, id: i64, chat: i64, text: &str) {
    let date = 700_000_000_000_000_000_i64 + id * 60_000_000_000;
    conn.execute(
        "INSERT INTO message (ROWID, guid, text, date, is_from_me, handle_id) VALUES (?1, ?2, ?3, ?4, 0, ?5)",
        rusqlite::params![id, format!("m{id}"), text, date, chat],
    )
    .expect("message");
    conn.execute(
        "INSERT INTO chat_message_join (chat_id, message_id, message_date) VALUES (?1, ?2, ?3)",
        rusqlite::params![chat, id, date],
    )
    .expect("join");
}

#[derive(Default)]
struct Held {
    vector: bool,
    content: String,
}

/// Keeps per chat what a real server would: the manifest's keys, with or without a vector.
#[derive(Default)]
struct FakeServer {
    chats: RefCell<BTreeMap<String, BTreeMap<String, Held>>>,
    refuse: RefCell<HashSet<String>>,
    not_active: RefCell<bool>,
    manifests: RefCell<Vec<Vec<String>>>,
    uploads: RefCell<Vec<(String, bool)>>,
    during_manifest: RefCell<Option<Box<dyn Fn()>>>,
}

impl FakeServer {
    fn delete_copy(&self) {
        self.chats.borrow_mut().clear();
    }

    fn held(&self, chat: &str) -> Vec<(String, bool)> {
        self.chats
            .borrow()
            .get(chat)
            .map(|held| held.iter().map(|(k, h)| (k.clone(), h.vector)).collect())
            .unwrap_or_default()
    }

    fn take_requests(&self) -> (Vec<Vec<String>>, Vec<(String, bool)>) {
        (
            self.manifests.borrow_mut().drain(..).collect(),
            self.uploads.borrow_mut().drain(..).collect(),
        )
    }

    fn refusal(chat: &str) -> ChunkChatResult {
        ChunkChatResult {
            chat_guid: chat.into(),
            status: "refused".into(),
            reason: Some("unknown_conversation".into()),
            ..ChunkChatResult::default()
        }
    }
}

impl ChunkServer for FakeServer {
    fn manifest(
        &self,
        request: &ChunkManifestRequest,
    ) -> Result<ChunkSyncResponse, ChunkSyncError> {
        if *self.not_active.borrow() {
            return Err(ChunkSyncError::NotActiveDevice);
        }
        if let Some(hook) = self.during_manifest.borrow().as_ref() {
            hook();
        }
        self.manifests.borrow_mut().push(
            request
                .manifests
                .iter()
                .map(|m| m.chat_guid.clone())
                .collect(),
        );
        let mut chats = self.chats.borrow_mut();
        let results = request
            .manifests
            .iter()
            .map(|manifest| {
                if self.refuse.borrow().contains(&manifest.chat_guid) {
                    return Self::refusal(&manifest.chat_guid);
                }
                let held = chats.entry(manifest.chat_guid.clone()).or_default();
                let listed: HashSet<&String> = manifest.entries.iter().map(|(k, _)| k).collect();
                held.retain(|key, _| listed.contains(key));
                let need = manifest
                    .entries
                    .iter()
                    .filter(|(key, embedded)| {
                        held.get(key).map_or(true, |h| !h.vector && *embedded)
                    })
                    .map(|(key, _)| key.clone())
                    .collect();
                ChunkChatResult {
                    chat_guid: manifest.chat_guid.clone(),
                    status: "ok".into(),
                    need,
                    ..ChunkChatResult::default()
                }
            })
            .collect();
        Ok(ChunkSyncResponse {
            required_version: "0.20.0".into(),
            chats: results,
        })
    }

    fn upload(&self, request: &ChunkUploadRequest) -> Result<ChunkSyncResponse, ChunkSyncError> {
        let mut chats = self.chats.borrow_mut();
        let mut stored: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for chunk in &request.chunks {
            assert!(chunk
                .vector
                .as_ref()
                .map_or(true, |v| v.len() == DIMENSIONS));
            self.uploads
                .borrow_mut()
                .push((chunk.key.clone(), chunk.vector.is_some()));
            let held = chats.entry(chunk.chat_guid.clone()).or_default();
            let vector = chunk.vector.is_some() || held.get(&chunk.key).is_some_and(|h| h.vector);
            held.insert(
                chunk.key.clone(),
                Held {
                    vector,
                    content: chunk.content.clone(),
                },
            );
            stored
                .entry(chunk.chat_guid.clone())
                .or_default()
                .push(chunk.key.clone());
        }
        Ok(ChunkSyncResponse {
            required_version: "0.20.0".into(),
            chats: stored
                .into_iter()
                .map(|(chat_guid, stored)| ChunkChatResult {
                    chat_guid,
                    status: "ok".into(),
                    stored,
                    ..ChunkChatResult::default()
                })
                .collect(),
        })
    }
}

struct Mac {
    chat_db: Connection,
    store: Store,
    state: Arc<StateStore>,
    facts: Vec<ChatFacts>,
    cache: ChunkCache,
    _dir: TempDir,
}

impl Mac {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let chat_db = chat_db();
        let store = Store::open(dir.path().join("overlook.db")).expect("store");
        store.ingest(&chat_db, &Names::default()).expect("ingest");
        let state = Arc::new(StateStore::load(dir.path().join("state.json")));
        state.update(|s| {
            s.cloud_storage = true;
            s.tracked_handles = vec!["+15551234567".into(), "+15559876543".into()];
        });
        let facts = facts(&chat_db);
        Self {
            chat_db,
            store,
            state,
            facts,
            cache: ChunkCache::default(),
            _dir: dir,
        }
    }

    fn pass_at(&mut self, server: &FakeServer, now: Instant) -> Result<ChunkPass, ChunkSyncError> {
        chunks::sync(
            server,
            &self.store,
            &self.state,
            &self.facts,
            &mut self.cache,
            now,
        )
    }

    fn pass(&mut self, server: &FakeServer) -> ChunkPass {
        self.pass_at(server, Instant::now()).expect("pass")
    }

    fn keys(&self, chat: &str) -> Vec<String> {
        self.store
            .read(|conn| chunk::manifest(conn, chat, MODEL_ID))
            .expect("manifest")
            .into_iter()
            .map(|entry| entry.key)
            .collect()
    }

    fn embed(&self, chat: &str, model: &str) {
        let ids: Vec<i64> = raw::open(&self.store)
            .prepare(
                "SELECT chunk.id FROM embedding_chunk chunk
                   JOIN conversation ON conversation.id = source_id
                  WHERE external_conversation_id = ?1",
            )
            .expect("prepare")
            .query_map([chat], |r| r.get(0))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("ids");
        let mut unit = vec![0.0; DIMENSIONS];
        unit[0] = 1.0;
        let vectors: Vec<(i64, Vec<f32>)> = ids.into_iter().map(|id| (id, unit.clone())).collect();
        self.store
            .write(|conn| chunk::save_embeddings(conn, model, &vectors))
            .expect("embed");
    }
}

fn facts(chat_db: &Connection) -> Vec<ChatFacts> {
    list_chat_summaries(chat_db)
        .expect("summaries")
        .iter()
        .map(ChatFacts::from)
        .collect()
}

fn all_text_only(keys: &[String]) -> Vec<(String, bool)> {
    keys.iter().map(|k| (k.clone(), false)).collect()
}

#[test]
fn the_first_pass_sends_text_and_an_idle_pass_sends_nothing() {
    let mut mac = Mac::new();
    let server = FakeServer::default();
    let ada = mac.keys(ADA);
    assert!(ada.len() > 1, "the fixture needs several chunks");

    let pass = mac.pass(&server);
    assert_eq!(pass.manifests_sent, 2);
    assert_eq!(pass.chunks_sent, ada.len() + 1);
    assert_eq!(pass.update_required, Some(false));
    assert_eq!(
        server.held(ADA),
        all_text_only(&{
            let mut sorted = ada.clone();
            sorted.sort();
            sorted
        })
    );
    assert_eq!(mac.state.get().chunk_acks.len(), 2);
    server.take_requests();

    assert_eq!(mac.pass(&server), ChunkPass::default());
    assert_eq!(server.take_requests(), (vec![], vec![]));
}

#[test]
fn a_vector_embedded_later_is_sent_later_and_only_the_vector_was_missing() {
    let mut mac = Mac::new();
    let server = FakeServer::default();
    mac.pass(&server);
    server.take_requests();

    mac.embed(ADA, MODEL_ID);
    let pass = mac.pass(&server);
    assert_eq!(pass.manifests_sent, 1, "only the chat that changed");
    let (manifests, uploads) = server.take_requests();
    assert_eq!(manifests, [vec![ADA.to_owned()]]);
    assert!(uploads.iter().all(|(_, vector)| *vector));
    assert_eq!(uploads.len(), mac.keys(ADA).len());
    assert!(server.held(ADA).iter().all(|(_, vector)| *vector));
    assert!(server.held(BOB).iter().all(|(_, vector)| !*vector));
}

#[test]
fn vectors_from_another_model_stay_on_the_mac_until_re_embedded() {
    let mut mac = Mac::new();
    let server = FakeServer::default();
    mac.embed(ADA, "an-older-model@256");
    mac.pass(&server);
    assert!(server.held(ADA).iter().all(|(_, vector)| !*vector));
    server.take_requests();

    mac.embed(ADA, MODEL_ID);
    mac.pass(&server);
    let (_, uploads) = server.take_requests();
    assert!(!uploads.is_empty() && uploads.iter().all(|(_, vector)| *vector));
    assert!(server.held(ADA).iter().all(|(_, vector)| *vector));
}

#[test]
fn new_messages_replace_the_newest_chunk_and_the_server_drops_the_old_one() {
    let mut mac = Mac::new();
    let server = FakeServer::default();
    mac.pass(&server);
    let before = mac.keys(ADA);

    add_message(&mac.chat_db, 14, 1, "one more thing");
    mac.store
        .ingest(&mac.chat_db, &Names::default())
        .expect("ingest");
    let after = mac.keys(ADA);
    assert_ne!(before, after);

    server.take_requests();
    mac.pass(&server);
    let mut held: Vec<String> = server.held(ADA).into_iter().map(|(k, _)| k).collect();
    held.sort();
    let mut expected = after.clone();
    expected.sort();
    assert_eq!(held, expected);
    let (_, uploads) = server.take_requests();
    assert!(
        uploads.len() < after.len(),
        "earlier windows are not sent again"
    );
    let content = &server.chats.borrow()[ADA];
    assert!(content
        .values()
        .any(|h| h.content.contains("one more thing")));
}

#[test]
fn turning_the_cloud_copy_off_and_on_sends_everything_again() {
    let mut mac = Mac::new();
    let server = FakeServer::default();
    mac.pass(&server);
    server.take_requests();

    set_cloud_storage(&mac.state, false);
    server.delete_copy();
    assert_eq!(mac.state.get().chunk_acks.len(), 0);
    assert_eq!(mac.pass(&server), ChunkPass::default(), "nothing while off");

    set_cloud_storage(&mac.state, true);
    let pass = mac.pass(&server);
    assert_eq!(pass.manifests_sent, 2);
    assert_eq!(pass.chunks_sent, mac.keys(ADA).len() + 1);
}

#[test]
fn an_un_added_chat_is_forgotten_and_sent_again_once_added_back() {
    let mut mac = Mac::new();
    let server = FakeServer::default();
    mac.pass(&server);
    server.take_requests();

    mac.state
        .update(|s| s.tracked_handles.retain(|h| h != "+15551234567"));
    forget_uploads(&mac.state, &[ADA.to_owned()]);
    server.chats.borrow_mut().remove(ADA);
    assert_eq!(
        mac.pass(&server),
        ChunkPass::default(),
        "Ada's chat no longer uploads"
    );
    assert!(!mac.state.get().chunk_acks.contains_key(ADA));

    mac.state
        .update(|s| s.tracked_handles.push("+15551234567".into()));
    let pass = mac.pass(&server);
    assert_eq!(pass.manifests_sent, 1);
    assert_eq!(server.held(ADA).len(), mac.keys(ADA).len());
}

#[test]
fn a_chat_that_leaves_the_upload_set_loses_its_acknowledgement() {
    let mut mac = Mac::new();
    let server = FakeServer::default();
    mac.pass(&server);
    mac.state.update(|s| s.removed_chat_guids.push(BOB.into()));
    mac.pass(&server);
    assert!(!mac.state.get().chunk_acks.contains_key(BOB));
    assert!(mac.state.get().chunk_acks.contains_key(ADA));
}

#[test]
fn a_restart_asks_again_and_sends_nothing_the_server_holds() {
    let mut mac = Mac::new();
    let server = FakeServer::default();
    mac.pass(&server);
    server.take_requests();

    mac.state.update(|s| forget_chunk_acks(s, None));
    mac.cache = ChunkCache::default();
    let pass = mac.pass(&server);
    assert_eq!((pass.manifests_sent, pass.chunks_sent), (2, 0));
}

#[test]
fn a_refused_chat_waits_and_is_asked_again_later() {
    let mut mac = Mac::new();
    let server = FakeServer::default();
    server.refuse.borrow_mut().insert(ADA.into());
    let now = Instant::now();
    mac.pass_at(&server, now).expect("pass");
    assert!(!mac.state.get().chunk_acks.contains_key(ADA));
    assert!(mac.state.get().chunk_acks.contains_key(BOB));
    server.take_requests();

    mac.pass_at(&server, now + Duration::from_secs(30))
        .expect("pass");
    assert_eq!(server.take_requests(), (vec![], vec![]), "it waits");

    server.refuse.borrow_mut().clear();
    let pass = mac
        .pass_at(&server, now + Duration::from_secs(6 * 60))
        .expect("pass");
    assert_eq!(pass.manifests_sent, 1);
    assert!(mac.state.get().chunk_acks.contains_key(ADA));
}

#[test]
fn a_mac_that_is_not_active_forgets_every_acknowledgement() {
    let mut mac = Mac::new();
    let server = FakeServer::default();
    mac.pass(&server);
    mac.state
        .update(|s| forget_chunk_acks(s, Some(&[BOB.to_owned()])));
    *server.not_active.borrow_mut() = true;
    assert_eq!(
        mac.pass_at(&server, Instant::now()),
        Err(ChunkSyncError::NotActiveDevice)
    );
    assert_eq!(mac.state.get().chunk_acks.len(), 0);
}

#[test]
fn an_acknowledgement_is_not_saved_over_a_delete_made_during_the_pass() {
    let mut mac = Mac::new();
    let server = FakeServer::default();
    let state = Arc::clone(&mac.state);
    *server.during_manifest.borrow_mut() = Some(Box::new(move || {
        state.update(|s| forget_chunk_acks(s, None));
    }));
    let pass = mac.pass(&server);
    assert_eq!(pass.manifests_sent, 2);
    assert_eq!(mac.state.get().chunk_acks.len(), 0);
}
