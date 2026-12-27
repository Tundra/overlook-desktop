//! Persisted agent state: pairing credentials and sync bookkeeping.
//!
//! A plain JSON file under the app data dir. The device token lives here in
//! plaintext for now — Keychain storage is a planned follow-up. File modes keep
//! other accounts out, but not other programs running as the same user.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::private_fs;
use crate::server;
use crate::sync::api::AccountInfo;

/// Backfill progress marker meaning "this chat's history is fully uploaded".
pub const BACKFILL_DONE: i64 = i64::MAX;

/// Bump with a step in [`migrate`]. Files from before 0.16 have no version and read as 0.
pub const STATE_VERSION: u32 = 3;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentState {
    #[serde(default = "StateVersion::legacy")]
    pub state_version: StateVersion,
    pub server_url: Option<String>,
    pub device_token: Option<String>,
    pub device_id: Option<String>,
    /// Signed-in user, fetched from `/api/device/me` after pairing.
    pub account: Option<AccountInfo>,
    /// [`account_fingerprint`] of who last signed in here. Outlives signing out.
    pub last_account: Option<String>,
    /// Last acked chat.db ROWID for the ongoing drain. `None` until the first
    /// tick initializes it to the current max, so a fresh pairing never
    /// uploads the whole history through the ongoing path.
    pub watermark: Option<i64>,
    /// chat_guid -> fingerprint the server last acked.
    pub sent_chats: HashMap<String, String>,
    /// chat_guid -> highest ROWID backfilled so far (`BACKFILL_DONE` = complete).
    pub backfill: HashMap<String, i64>,
    /// Normalized identity values (E.164 / lowercased email) tracked by the CRM.
    pub tracked_handles: Vec<String>,
    /// Chats the CRM holds a conversation for.
    pub tracked_chat_guids: Vec<String>,
    /// Handles of people the user hid from AI, normalized like `tracked_handles`.
    pub hidden_handles: Vec<String>,
    /// Chats the user removed from the cloud.
    pub removed_chat_guids: Vec<String>,
    pub tracked_handles_hash: Option<String>,
    /// The user switched launch-at-login off; pairing must not re-enable it.
    pub autostart_declined: bool,
    /// Opt-in: also upload messages to the server. Off keeps them on this Mac.
    pub cloud_storage: bool,
    /// Opt-in: stop building the search index while unplugged.
    pub pause_indexing_on_battery: bool,
    /// Keeps the device link closed until the user resumes it.
    pub ai_paused: bool,
    /// What the user picked; [`AgentState::effective_ai_visibility`] is what applies.
    pub ai_visibility: AiVisibility,
    /// Until the user has picked, the narrower choice applies.
    pub ai_visibility_chosen: bool,
    /// Never answered over the link, whatever the visibility.
    pub ai_hidden_chat_guids: Vec<String>,
    /// Marker of the access settings the server last acknowledged; see `sync::access`.
    pub access_acked: Option<String>,
    /// This Mac just took over the account, so the account's settings win over the ones here.
    pub access_unknown: bool,
    /// The user moved the cloud copy switch here since the server last answered, which decides it.
    pub cloud_storage_picked: bool,
    /// Moves each time this Mac takes on the account's settings.
    #[serde(skip)]
    pub adoptions: u64,
    /// chat_guid -> fingerprint of the chunk manifest the server holds in full; see `sync::chunks`.
    pub chunk_acks: HashMap<String, String>,
    /// Moves whenever acknowledgements are forgotten, so a pass that began earlier saves none.
    pub chunk_acks_generation: u64,
    /// Written just before the app restarts itself, and taken by the launch that follows.
    pub relaunch: Option<Relaunch>,
}

/// Read by the next version, so it must accept missing fields: failing would reset the whole state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Relaunch {
    pub show_window: bool,
    pub from_version: String,
    /// Unix seconds.
    pub at: i64,
}

/// Defaults to current, so a fresh or reset state needs no migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StateVersion(pub u32);

impl Default for StateVersion {
    fn default() -> Self {
        Self(STATE_VERSION)
    }
}

impl StateVersion {
    fn legacy() -> Self {
        Self(0)
    }
}

/// Which chats the device link may read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiVisibility {
    #[default]
    All,
    /// A value from a newer app falls back to the narrower choice, not to a reset state file.
    #[serde(other)]
    OverlookOnly,
}

impl AiVisibility {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "all" => Some(Self::All),
            "overlook_only" => Some(Self::OverlookOnly),
            _ => None,
        }
    }
}

impl AgentState {
    pub fn is_paired(&self) -> bool {
        self.server_url.is_some() && self.device_token.is_some()
    }

    pub fn effective_ai_visibility(&self) -> AiVisibility {
        if self.ai_visibility_chosen {
            self.ai_visibility
        } else {
            AiVisibility::OverlookOnly
        }
    }
}

pub fn choose_ai_visibility(state: &mut AgentState, visibility: AiVisibility) {
    state.ai_visibility = visibility;
    state.ai_visibility_chosen = true;
}

/// `thread` is every chat of one conversation: a group can have several.
pub fn set_chats_hidden(state: &mut AgentState, thread: &[String], hidden: bool) {
    state
        .ai_hidden_chat_guids
        .retain(|guid| !thread.contains(guid));
    if hidden {
        state.ai_hidden_chat_guids.extend_from_slice(thread);
    }
}

/// The server deleted those chats' search chunks, or all of them with `None`, so the next pass
/// sends their manifests again.
pub fn forget_chunk_acks(state: &mut AgentState, chats: Option<&[String]>) {
    match chats {
        Some(chats) => {
            for chat in chats {
                state.chunk_acks.remove(chat);
            }
        }
        None => state.chunk_acks.clear(),
    }
    state.chunk_acks_generation = state.chunk_acks_generation.wrapping_add(1);
}

/// Keeps the settings and whose they are, for [`signed_in`]; a new pairing starts clean otherwise.
pub fn unpaired(state: &mut AgentState) -> AgentState {
    AgentState {
        autostart_declined: state.autostart_declined,
        pause_indexing_on_battery: state.pause_indexing_on_battery,
        ai_paused: state.ai_paused,
        ai_visibility: state.ai_visibility,
        ai_visibility_chosen: state.ai_visibility_chosen,
        ai_hidden_chat_guids: std::mem::take(&mut state.ai_hidden_chat_guids),
        last_account: state.last_account.take(),
        ..Default::default()
    }
}

/// Tells accounts apart after signing out, without keeping the account itself.
pub fn account_fingerprint(server_url: &str, account_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(server_url.as_bytes());
    hasher.update([0]);
    hasher.update(account_id.as_bytes());
    format!("{:x}", hasher.finalize())
}

/// True when the settings were reset, because another account signed in.
pub fn signed_in(state: &mut AgentState, fingerprint: Option<String>) -> bool {
    let same = fingerprint.is_some() && state.last_account == fingerprint;
    if !same {
        state.ai_paused = false;
        state.ai_visibility = AiVisibility::default();
        state.ai_visibility_chosen = false;
        state.ai_hidden_chat_guids.clear();
        state.cloud_storage = false;
    }
    state.last_account = fingerprint;
    !same
}

/// Signs out an install whose stored address is no longer accepted, so its token goes nowhere.
fn check_server_url(state: &mut AgentState) -> bool {
    let Some(stored) = state.server_url.as_deref() else {
        return false;
    };
    match server::normalize(stored) {
        Ok(address) if address == stored => return false,
        Ok(address) => state.server_url = Some(address),
        Err(error) => {
            eprintln!("signed out: {error}");
            *state = unpaired(state);
        }
    }
    true
}

/// Returns whether anything changed.
fn migrate(state: &mut AgentState) -> bool {
    let from = state.state_version.0;
    if from >= STATE_VERSION {
        return false;
    }
    if from < 1 {
        // The cloud copy was reset for 0.16, so marks saying "uploaded" are stale.
        state.backfill.clear();
    }
    if from < 2 {
        // An older app stored this hash without the hidden people and removed chats it covers.
        state.tracked_handles_hash = None;
    }
    if from < 3 {
        // Onboarding asks new installs only; one already in use keeps the setting it has.
        state.ai_visibility_chosen = state.is_paired();
    }
    state.state_version = StateVersion(STATE_VERSION);
    true
}

pub struct StateStore {
    path: PathBuf,
    state: Mutex<AgentState>,
    /// The app is being uninstalled: saving would create the file again.
    removed: AtomicBool,
}

impl StateStore {
    pub fn load(path: PathBuf) -> Self {
        let mut state: AgentState = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        // Before the address check: whether AI visibility was chosen depends on being paired.
        let migrated = migrate(&mut state);
        let readdressed = check_server_url(&mut state);
        let store = Self {
            path,
            state: Mutex::new(state.clone()),
            removed: AtomicBool::new(false),
        };
        if migrated || readdressed {
            store.persist(&state);
        }
        store
    }

    pub fn get(&self) -> AgentState {
        self.state.lock().expect("state lock poisoned").clone()
    }

    pub fn update<F: FnOnce(&mut AgentState)>(&self, mutate: F) -> AgentState {
        let mut guard = self.state.lock().expect("state lock poisoned");
        mutate(&mut guard);
        // Written under the lock, so an older snapshot cannot replace a newer one.
        self.persist(&guard);
        guard.clone()
    }

    /// Deletes the file for good: later changes stay in memory.
    pub fn remove(&self) -> std::io::Result<()> {
        let _saving = self.state.lock().expect("state lock poisoned");
        private_fs::remove(&self.path)?;
        self.removed.store(true, Ordering::Relaxed);
        Ok(())
    }

    fn persist(&self, state: &AgentState) {
        if self.removed.load(Ordering::Relaxed) {
            return;
        }
        let Ok(bytes) = serde_json::to_vec_pretty(state) else {
            return;
        };
        if let Err(error) = private_fs::write_atomic(&self.path, &bytes) {
            eprintln!("could not save the app state: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_state_through_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");

        let store = StateStore::load(path.clone());
        store.update(|s| {
            s.server_url = Some("http://localhost:3002".into());
            s.watermark = Some(42);
            s.sent_chats.insert("guid".into(), "fp".into());
        });

        let reloaded = StateStore::load(path);
        let state = reloaded.get();
        assert_eq!(state.server_url.as_deref(), Some("http://localhost:3002"));
        assert_eq!(state.watermark, Some(42));
        assert_eq!(state.sent_chats.get("guid").map(String::as_str), Some("fp"));
    }

    #[test]
    fn moves_legacy_server_url_to_new_domain() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        fs::write(
            &path,
            br#"{"serverUrl":"https://crm.tundraspace.com","deviceToken":"t"}"#,
        )
        .unwrap();

        let state = StateStore::load(path).get();
        assert_eq!(state.server_url.as_deref(), Some("https://overlook.sh"));
        assert_eq!(state.device_token.as_deref(), Some("t"));
        assert!(state.is_paired());
    }

    #[test]
    fn an_address_that_is_no_longer_accepted_signs_out_but_keeps_preferences() {
        for address in ["http://example.com", "https://user:pass@overlook.sh", "x"] {
            let (state, raw) = load_json(&format!(
                r#"{{"serverUrl":"{address}","deviceToken":"t","stateVersion":2,"aiPaused":true}}"#
            ));
            assert!(!state.is_paired(), "{address}");
            assert!(raw["deviceToken"].is_null(), "{address}");
            assert!(state.ai_paused && state.ai_visibility_chosen, "{address}");
        }
        for address in ["https://example.com", "http://localhost:3002"] {
            let (state, _) =
                load_json(&format!(r#"{{"serverUrl":"{address}","deviceToken":"t"}}"#));
            assert!(state.is_paired(), "{address}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_state_file_is_private() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        StateStore::load(path.clone()).update(|s| s.device_token = Some("t".into()));
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn trust_controls_default_open_and_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        fs::write(
            &path,
            br#"{"serverUrl":"https://overlook.sh","deviceToken":"t"}"#,
        )
        .unwrap();

        let store = StateStore::load(path.clone());
        let old = store.get();
        assert!(!old.ai_paused);
        assert_eq!(old.ai_visibility, AiVisibility::All);
        assert_eq!(old.ai_hidden_chat_guids, Vec::<String>::new());

        store.update(|s| {
            s.ai_paused = true;
            choose_ai_visibility(s, AiVisibility::OverlookOnly);
            s.ai_hidden_chat_guids
                .push("iMessage;-;+15551234567".into());
        });
        let raw: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(raw["aiPaused"], true);
        assert_eq!(raw["aiVisibility"], "overlook_only");
        assert_eq!(raw["aiVisibilityChosen"], true);
        assert_eq!(raw["aiHiddenChatGuids"][0], "iMessage;-;+15551234567");

        let state = StateStore::load(path).get();
        assert!(state.ai_paused);
        assert_eq!(state.ai_visibility, AiVisibility::OverlookOnly);
        assert_eq!(state.ai_hidden_chat_guids, vec!["iMessage;-;+15551234567"]);
        assert!(state.is_paired());
    }

    #[test]
    fn an_unknown_visibility_keeps_the_rest_of_the_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        fs::write(
            &path,
            br#"{"deviceToken":"t","aiVisibility":"from_the_future"}"#,
        )
        .unwrap();

        let state = StateStore::load(path).get();
        assert_eq!(state.device_token.as_deref(), Some("t"));
        assert_eq!(state.ai_visibility, AiVisibility::OverlookOnly);
    }

    fn load_json(json: &str) -> (AgentState, serde_json::Value) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        fs::write(&path, json).unwrap();
        let state = StateStore::load(path.clone()).get();
        let raw = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        (state, raw)
    }

    #[test]
    fn a_paired_install_keeps_its_visibility_and_is_not_asked() {
        for (saved, expected) in [
            ("", AiVisibility::All),
            (r#","aiVisibility":"all""#, AiVisibility::All),
            (
                r#","aiVisibility":"overlook_only""#,
                AiVisibility::OverlookOnly,
            ),
        ] {
            for version in ["", r#","stateVersion":1"#, r#","stateVersion":2"#] {
                let (state, raw) = load_json(&format!(
                    r#"{{"serverUrl":"https://overlook.sh","deviceToken":"t"{version}{saved}}}"#
                ));
                assert!(state.ai_visibility_chosen);
                assert_eq!(state.effective_ai_visibility(), expected);
                assert_eq!(raw["aiVisibilityChosen"], true, "saved at once");
            }
        }
    }

    #[test]
    fn a_new_install_is_limited_until_the_user_chooses() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let pair = |s: &mut AgentState| {
            s.server_url = Some("https://overlook.sh".into());
            s.device_token = Some("t".into());
        };

        StateStore::load(path.clone()).update(pair);
        let store = StateStore::load(path.clone());
        let state = store.get();
        assert!(!state.ai_visibility_chosen, "pairing is not a choice");
        assert_eq!(state.ai_visibility, AiVisibility::All);
        assert_eq!(state.effective_ai_visibility(), AiVisibility::OverlookOnly);

        store.update(|s| choose_ai_visibility(s, AiVisibility::All));
        let state = StateStore::load(path).get();
        assert!(state.ai_visibility_chosen);
        assert_eq!(state.effective_ai_visibility(), AiVisibility::All);
    }

    #[test]
    fn an_old_state_file_that_was_never_paired_is_asked() {
        let (state, _) = load_json(r#"{"stateVersion":2,"aiVisibility":"all"}"#);
        assert!(!state.ai_visibility_chosen);
        assert_eq!(state.effective_ai_visibility(), AiVisibility::OverlookOnly);
    }

    #[test]
    fn a_pre_016_state_forgets_its_backfill_marks_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        fs::write(
            &path,
            br#"{"deviceToken":"t","cloudStorage":true,"watermark":9,"backfill":{"iMessage;-;+15551234567":9223372036854775807}}"#,
        )
        .unwrap();

        let state = StateStore::load(path.clone()).get();
        assert!(state.backfill.is_empty());
        assert_eq!(state.state_version, StateVersion(STATE_VERSION));
        assert!(state.cloud_storage);
        assert_eq!(state.watermark, Some(9));
        let raw: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(raw["stateVersion"], STATE_VERSION);

        let store = StateStore::load(path.clone());
        store.update(|s| {
            s.backfill
                .insert("iMessage;-;+15551234567".into(), BACKFILL_DONE);
        });
        let again = StateStore::load(path).get();
        assert_eq!(
            again.backfill.len(),
            1,
            "a migrated file is not migrated again"
        );
    }

    #[test]
    fn hiding_covers_every_chat_of_the_thread_and_leaves_uploads_alone() {
        let thread = ["old".to_owned(), "new".to_owned()];
        let mut state = AgentState::default();
        state.backfill.insert("old".into(), BACKFILL_DONE);

        set_chats_hidden(&mut state, &thread[..1], true);
        set_chats_hidden(&mut state, &thread, true);
        assert_eq!(state.ai_hidden_chat_guids, thread);
        set_chats_hidden(&mut state, &thread, false);
        assert_eq!(state.ai_hidden_chat_guids, Vec::<String>::new());
        assert!(state.backfill.contains_key("old"));
    }

    #[test]
    fn an_upgraded_state_asks_for_the_tracked_set_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        fs::write(
            &path,
            br#"{"stateVersion":1,"deviceToken":"t","trackedHandlesHash":"h","backfill":{"a":5}}"#,
        )
        .unwrap();

        let state = StateStore::load(path).get();
        assert_eq!(state.tracked_handles_hash, None);
        assert_eq!(state.backfill.get("a"), Some(&5));
    }

    #[test]
    fn unpairing_keeps_preferences_and_forgets_the_acknowledged_access() {
        let mut state = AgentState {
            server_url: Some("https://overlook.sh".into()),
            device_token: Some("t".into()),
            cloud_storage: true,
            ai_paused: true,
            ai_visibility_chosen: true,
            ai_hidden_chat_guids: vec!["g".into()],
            access_acked: Some("marker".into()),
            ..AgentState::default()
        };
        state.backfill.insert("g".into(), BACKFILL_DONE);

        let reset = unpaired(&mut state);
        assert!(!reset.is_paired());
        assert_eq!(reset.access_acked, None);
        assert!(!reset.cloud_storage);
        assert!(reset.backfill.is_empty());
        assert!(reset.ai_paused);
        assert!(reset.ai_visibility_chosen, "signing in again does not ask");
        assert_eq!(reset.ai_hidden_chat_guids, ["g"]);
    }

    fn fingerprint(account_id: &str) -> String {
        account_fingerprint("https://overlook.sh", account_id)
    }

    fn signed_out(last_account: Option<String>) -> AgentState {
        unpaired(&mut AgentState {
            last_account,
            autostart_declined: true,
            pause_indexing_on_battery: true,
            ai_paused: true,
            ai_visibility: AiVisibility::OverlookOnly,
            ai_visibility_chosen: true,
            ai_hidden_chat_guids: vec!["g".into()],
            ..AgentState::default()
        })
    }

    #[test]
    fn a_fingerprint_names_one_account_on_one_server() {
        let ada = account_fingerprint("https://overlook.sh", "ada");
        assert_eq!(ada.len(), 64);
        assert_eq!(ada, ada.to_lowercase());
        assert_ne!(ada, account_fingerprint("https://overlook.sh", "bob"));
        assert_ne!(ada, account_fingerprint("https://example.com", "ada"));
    }

    #[test]
    fn the_same_account_keeps_its_settings() {
        let mut state = signed_out(Some(fingerprint("ada")));
        assert_eq!(
            state.last_account,
            Some(fingerprint("ada")),
            "kept by unpairing"
        );

        assert!(!signed_in(&mut state, Some(fingerprint("ada"))));
        assert!(state.ai_paused && state.ai_visibility_chosen);
        assert_eq!(state.ai_visibility, AiVisibility::OverlookOnly);
        assert_eq!(state.ai_hidden_chat_guids, ["g"]);
        assert!(state.autostart_declined && state.pause_indexing_on_battery);
        assert_eq!(state.last_account, Some(fingerprint("ada")));
    }

    #[test]
    fn any_other_sign_in_resets_the_account_settings() {
        for (last, new) in [
            (Some(fingerprint("ada")), Some(fingerprint("bob"))),
            (None, Some(fingerprint("bob"))),
            (Some(fingerprint("ada")), None),
            (None, None),
        ] {
            let mut state = signed_out(last);
            state.cloud_storage = true;
            assert!(signed_in(&mut state, new.clone()));
            assert!(!state.cloud_storage, "left on by a revoked sign-in");
            assert!(!state.ai_paused);
            assert!(!state.ai_visibility_chosen);
            assert_eq!(state.ai_visibility, AiVisibility::default());
            assert_eq!(state.ai_hidden_chat_guids, Vec::<String>::new());
            assert!(state.autostart_declined && state.pause_indexing_on_battery);
            assert_eq!(state.last_account, new);
        }
    }

    #[test]
    fn the_account_id_is_read_but_never_saved() {
        let account: AccountInfo =
            serde_json::from_str(r#"{"id":"u1","name":"Ada","email":"a@b.c"}"#).unwrap();
        assert_eq!(account.id.as_deref(), Some("u1"));
        assert_eq!(
            serde_json::to_value(&account).unwrap(),
            serde_json::json!({ "name": "Ada", "email": "a@b.c" })
        );
        let without: AccountInfo =
            serde_json::from_str(r#"{"name":"Ada","email":"a@b.c"}"#).unwrap();
        assert_eq!(without.id, None);
    }

    #[test]
    fn a_fresh_state_is_current() {
        let dir = tempfile::tempdir().unwrap();
        let state = StateStore::load(dir.path().join("missing.json")).get();
        assert_eq!(state.state_version, StateVersion(STATE_VERSION));
        assert_eq!(
            AgentState::default().state_version,
            StateVersion(STATE_VERSION)
        );
    }

    #[test]
    fn survives_a_corrupt_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        fs::write(&path, b"not json").unwrap();

        let store = StateStore::load(path);
        assert!(!store.get().is_paired());
    }
}
