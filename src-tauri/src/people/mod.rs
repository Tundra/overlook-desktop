//! The People tab: everyone the user has a direct chat with, what Overlook holds for
//! them, and the calls that add or hide a person.

pub mod api;

use std::collections::HashSet;
use std::sync::Arc;

use diesel::sqlite::SqliteConnection;
use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::activity::ActivityEntry;
use crate::chatdb::handle;
use crate::rules::{self, ChatFacts, Rules, Verdict};
use crate::state::{self, AppState, StateStore};
use crate::store::query::{self, Chat, DirectoryQuery};
use crate::store::{Store, StoreError};
use crate::{feeds, link, sync};
use api::{AddAction, AddChat, AddResponse, PeopleClient, PeopleError, Tracked};

pub const DEFAULT_PAGE: u32 = 100;
pub const MAX_PAGE: u32 = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PersonState {
    Mac,
    Overlook,
    Cloud,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Person {
    pub chat_guid: String,
    pub is_group: bool,
    pub name: String,
    /// Display form of a direct chat's handle.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_message_at: Option<String>,
    pub message_count: i64,
    pub state: PersonState,
    pub hidden_from_ai: bool,
    /// Hidden as a person, so every chat they are in is hidden too.
    pub person_hidden: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PeoplePage {
    pub rows: Vec<Person>,
    pub total: i64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PeopleQuery<'a> {
    pub query: Option<&'a str>,
    pub is_group: Option<bool>,
    pub limit: u32,
    pub offset: u32,
}

/// Why a chat is hidden from AI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HiddenChat {
    pub chat_guid: String,
    /// The user hid the chat itself.
    pub hidden_chat: bool,
    /// Names of the hidden people in it.
    pub people: Vec<String>,
}

pub fn state_of(verdict: &Verdict) -> PersonState {
    match (verdict.added, verdict.uploads) {
        (false, _) => PersonState::Mac,
        (true, false) => PersonState::Overlook,
        (true, true) => PersonState::Cloud,
    }
}

fn person(chat: &Chat, verdict: &Verdict) -> Person {
    Person {
        chat_guid: chat.chat_guid.clone(),
        is_group: chat.is_group,
        name: display_name(chat),
        handle: (!chat.is_group).then(|| handle::display(&chat.handle)),
        members: if chat.is_group {
            member_names(chat)
        } else {
            Vec::new()
        },
        last_message_at: chat.last_message_at.clone(),
        message_count: chat.message_count,
        state: state_of(verdict),
        hidden_from_ai: verdict.hidden(),
        person_hidden: !chat.is_group && !verdict.hidden_people.is_empty(),
    }
}

fn member_names(chat: &Chat) -> Vec<String> {
    chat.participants
        .iter()
        .map(|p| {
            p.contact_name
                .clone()
                .unwrap_or_else(|| handle::display(&p.handle))
        })
        .collect()
}

fn display_name(chat: &Chat) -> String {
    let named = |value: &Option<String>| value.clone().filter(|v| !v.trim().is_empty());
    if !chat.is_group {
        return named(&chat.contact_name)
            .or_else(|| named(&chat.display_name))
            .unwrap_or_else(|| handle::display(&chat.handle));
    }
    if let Some(label) = named(&chat.display_name) {
        return label;
    }
    let members = member_names(chat);
    if members.is_empty() {
        "Group chat".into()
    } else {
        members.join(", ")
    }
}

pub fn list(
    conn: &mut SqliteConnection,
    rules: &Rules,
    query: &PeopleQuery<'_>,
) -> Result<PeoplePage, StoreError> {
    let page = query::directory_list(
        conn,
        &DirectoryQuery {
            query: query.query.map(str::trim).filter(|q| !q.is_empty()),
            chat_guids: None,
            is_group: query.is_group,
            limit: query.limit.clamp(1, MAX_PAGE),
            offset: query.offset,
        },
    )?;
    let verdicts = rules.judge_store(conn)?;
    Ok(PeoplePage {
        rows: page
            .chats
            .iter()
            .map(|chat| person(chat, &verdicts[&chat.chat_guid]))
            .collect(),
        total: page.total,
    })
}

pub fn hidden(conn: &mut SqliteConnection, rules: &Rules) -> Result<Vec<HiddenChat>, StoreError> {
    let chats = query::all_chats(conn)?;
    let facts: Vec<ChatFacts> = chats.iter().map(ChatFacts::from).collect();
    let verdicts = rules.judge(&facts);
    Ok(chats
        .iter()
        .filter_map(|chat| {
            let verdict = &verdicts[&chat.chat_guid];
            verdict.hidden().then(|| HiddenChat {
                chat_guid: chat.chat_guid.clone(),
                hidden_chat: verdict.hidden_chat,
                people: verdict
                    .hidden_people
                    .iter()
                    .map(|person| person_name(chat, person))
                    .collect(),
            })
        })
        .collect())
}

fn person_name(chat: &Chat, handle_norm: &str) -> String {
    if !chat.is_group {
        return display_name(chat);
    }
    chat.participants
        .iter()
        .find(|p| handle::normalize(&p.handle) == handle_norm)
        .and_then(|p| p.contact_name.clone())
        .unwrap_or_else(|| handle::display(handle_norm))
}

pub fn find_chat(conn: &mut SqliteConnection, chat_guid: &str) -> Result<Option<Chat>, StoreError> {
    let only = [chat_guid.to_string()];
    let page = query::directory_list(
        conn,
        &DirectoryQuery {
            chat_guids: Some(&only),
            limit: 1,
            ..Default::default()
        },
    )?;
    Ok(page.chats.into_iter().next())
}

/// Marks the chat added before the server's list arrives, so the badge flips even
/// if that refresh fails; the next refresh or sync replaces it.
pub fn mark_added(state: &mut AppState, chat: &Chat) {
    let (list, key) = if chat.is_group {
        (&mut state.tracked_chat_guids, chat.chat_guid.clone())
    } else {
        (&mut state.tracked_handles, handle::normalize(&chat.handle))
    };
    if !list.contains(&key) {
        list.push(key);
    }
}

/// Like [`mark_added`]: holds until the server's list arrives.
pub fn mark_person_hidden(state: &mut AppState, chat: &Chat, hidden: bool) {
    let person = handle::normalize(&chat.handle);
    state.hidden_handles.retain(|handle| *handle != person);
    if hidden {
        state.hidden_handles.push(person);
    }
}

pub fn apply_tracked(state: &mut AppState, tracked: Tracked) {
    state.tracked_handles = tracked.handles;
    state.tracked_chat_guids = tracked.chat_guids;
    state.hidden_handles = tracked.hidden_handles;
    state.removed_chat_guids = tracked.removed_chat_guids;
    state.tracked_handles_hash = Some(tracked.hash);
}

/// How many people's handles came and went.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrackedChange {
    pub added: usize,
    pub removed: usize,
}

impl TrackedChange {
    pub fn is_empty(self) -> bool {
        self.added == 0 && self.removed == 0
    }

    pub fn activity(self) -> ActivityEntry {
        ActivityEntry::people_updated(self.added, self.removed)
    }
}

/// Replaces the tracked set with the server's and says how it moved.
pub fn replace_tracked(store: &StateStore, tracked: Tracked) -> (AppState, TrackedChange) {
    let mut change = TrackedChange::default();
    let updated = store.update(|s| {
        let before: HashSet<String> = s.tracked_handles.iter().cloned().collect();
        apply_tracked(s, tracked);
        let after: HashSet<String> = s.tracked_handles.iter().cloned().collect();
        change = TrackedChange {
            added: after.difference(&before).count(),
            removed: before.difference(&after).count(),
        };
    });
    (updated, change)
}

#[tauri::command(async)]
pub fn list_people(
    app: AppHandle,
    query: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
) -> Result<PeoplePage, String> {
    let rules = Rules::from_state(&app.state::<StateStore>().get());
    app.state::<Arc<Store>>()
        .read(|conn| {
            list(
                conn,
                &rules,
                &PeopleQuery {
                    query: query.as_deref(),
                    is_group: Some(false),
                    limit: limit.unwrap_or(DEFAULT_PAGE),
                    offset: offset.unwrap_or(0),
                },
            )
        })
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn add_person(
    app: AppHandle,
    chat_guid: String,
    action: AddAction,
) -> Result<AddResponse, PeopleError> {
    let state = app.state::<StateStore>().get();
    let (Some(server_url), Some(token)) = (state.server_url, state.device_token) else {
        return Err(PeopleError::not_paired());
    };
    let chat = app
        .state::<Arc<Store>>()
        .read(|conn| find_chat(conn, &chat_guid))
        .map_err(|e| PeopleError::local(e.to_string()))?
        .ok_or_else(|| PeopleError::local("This chat is no longer on this Mac.".into()))?;

    let handle = app.clone();
    let result: Result<AddResponse, PeopleError> =
        tauri::async_runtime::spawn_blocking(move || {
            let client = PeopleClient::new(&server_url)?;
            let response = client.add(&token, &AddChat::from(&chat), &action)?;
            if matches!(response, AddResponse::Added { .. }) {
                handle
                    .state::<StateStore>()
                    .update(|s| mark_added(s, &chat));
                refresh_after_change(&handle, &client, &token);
            }
            Ok(response)
        })
        .await
        .map_err(|e| PeopleError::local(e.to_string()))?;

    note_revoked(&app, &result);
    result
}

fn note_revoked<T>(app: &AppHandle, result: &Result<T, PeopleError>) {
    if matches!(result, Err(error) if error.is_revoked()) {
        sync::set_status(app, |s| s.revoked = true);
    }
}

/// Fetches the tracked set the server now has, and brings the feeds and uploads in line with it.
fn refresh_after_change(app: &AppHandle, client: &PeopleClient, token: &str) {
    let store = app.state::<StateStore>();
    if let Ok(tracked) = client.tracked(token) {
        let (_, change) = replace_tracked(&store, tracked);
        if !change.is_empty() {
            link::record_activity(app, change.activity());
        }
    }
    feeds::refresh(app);
    sync::push_access_soon(app);
    if store.get().cloud_storage {
        sync::request_sync(app);
    }
}

#[tauri::command(async)]
pub fn hidden_chats(app: AppHandle) -> Result<Vec<HiddenChat>, String> {
    let rules = Rules::from_state(&app.state::<StateStore>().get());
    app.state::<Arc<Store>>()
        .read(|conn| hidden(conn, &rules))
        .map_err(|e| e.to_string())
}

/// Hides one conversation, in every chat Messages split it into.
#[tauri::command(async)]
pub fn set_chat_hidden_from_ai(
    app: AppHandle,
    chat_guid: String,
    hidden: bool,
) -> Result<(), String> {
    hide_chat(&app, &chat_guid, hidden).map_err(|e| e.to_string())
}

fn hide_chat(app: &AppHandle, chat_guid: &str, hidden: bool) -> Result<(), StoreError> {
    let facts = app.state::<Arc<Store>>().read(rules::facts)?;
    let thread = rules::thread_of(&facts, chat_guid);
    app.state::<StateStore>()
        .update(|s| state::set_chats_hidden(s, &thread, hidden));
    feeds::refresh(app);
    sync::push_access_soon(app);
    Ok(())
}

/// Someone added is hidden as a person, on the server, so their groups and email are hidden too.
/// For anyone else only their chat can be hidden.
#[tauri::command]
pub async fn set_person_hidden_from_ai(
    app: AppHandle,
    chat_guid: String,
    hidden: bool,
) -> Result<(), PeopleError> {
    let state = app.state::<StateStore>().get();
    let rules = Rules::from_state(&state);
    let (chat, verdicts) = app
        .state::<Arc<Store>>()
        .read(|conn| Ok((find_chat(conn, &chat_guid)?, rules.judge_store(conn)?)))
        .map_err(|e| PeopleError::local(e.to_string()))?;
    let (Some(chat), Some(verdict)) = (chat, verdicts.get(&chat_guid).cloned()) else {
        return Err(PeopleError::local(
            "This chat is no longer on this Mac.".into(),
        ));
    };

    let handle = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        if verdict.added && verdict.hidden_people.is_empty() == hidden {
            let (Some(server_url), Some(token)) = (state.server_url, state.device_token) else {
                return Err(PeopleError::not_paired());
            };
            let client = PeopleClient::new(&server_url)?;
            client.set_hidden(&token, &chat.handle, hidden)?;
            handle
                .state::<StateStore>()
                .update(|s| mark_person_hidden(s, &chat, hidden));
            refresh_after_change(&handle, &client, &token);
        }
        if verdict.hidden_chat != hidden && !(hidden && verdict.added) {
            hide_chat(&handle, &chat_guid, hidden)
                .map_err(|e| PeopleError::local(e.to_string()))?;
        }
        Ok(())
    })
    .await
    .map_err(|e| PeopleError::local(e.to_string()))?;

    note_revoked(&app, &result);
    result
}
