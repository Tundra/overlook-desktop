//! What the user's choices mean for each chat: added, hidden from AI, uploaded. The one place that
//! decides, for the People tab, AI access, the stats feed and the cloud copy.
//! See `docs/data-flow.md`.

use std::collections::{HashMap, HashSet};

use diesel::sqlite::SqliteConnection;

use crate::chatdb::handle;
use crate::chatdb::sync_queries::ChatSummary;
use crate::link::access::Visible;
use crate::state::{AiVisibility, AppState};
use crate::store::query::{self, Chat};
use crate::store::StoreError;

/// Handles are normalized; chats are guids.
#[derive(Debug, Clone, Default)]
pub struct Rules {
    pub visibility: AiVisibility,
    pub cloud_storage: bool,
    /// People the user added.
    pub added_handles: HashSet<String>,
    /// Chats the server holds a conversation for.
    pub stored_chats: HashSet<String>,
    /// Added people the user hid.
    pub hidden_handles: HashSet<String>,
    pub hidden_chats: HashSet<String>,
    pub removed_chats: HashSet<String>,
    /// This Mac doesn't know yet who is added, or the account's settings. The feeds must wait: to the
    /// server, a chat missing from them is one the user removed.
    pub unsettled: bool,
}

/// The part of a chat the rules look at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatFacts {
    pub guid: String,
    pub is_group: bool,
    /// Normalized handles of everyone but the user.
    pub members: Vec<String>,
    pub group_id: Option<String>,
    pub original_group_id: Option<String>,
}

impl ChatFacts {
    fn new<'a>(
        guid: &str,
        is_group: bool,
        direct_handle: &str,
        participants: impl Iterator<Item = &'a str>,
        group_ids: [&Option<String>; 2],
    ) -> Self {
        let present = |id: &Option<String>| id.clone().filter(|id| is_group && !id.is_empty());
        Self {
            guid: guid.to_owned(),
            is_group,
            members: if is_group {
                participants.map(handle::normalize).collect()
            } else {
                vec![handle::normalize(direct_handle)]
            },
            group_id: present(group_ids[0]),
            original_group_id: present(group_ids[1]),
        }
    }
}

impl From<&Chat> for ChatFacts {
    fn from(chat: &Chat) -> Self {
        Self::new(
            &chat.chat_guid,
            chat.is_group,
            &chat.handle,
            chat.participants.iter().map(|p| p.handle.as_str()),
            [&chat.group_id, &chat.original_group_id],
        )
    }
}

impl From<&ChatSummary> for ChatFacts {
    fn from(chat: &ChatSummary) -> Self {
        Self::new(
            &chat.guid,
            chat.is_group,
            &chat.handle,
            chat.participants.iter().map(String::as_str),
            [&chat.group_id, &chat.original_group_id],
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Verdict {
    /// Someone in it is added.
    pub added: bool,
    /// The user hid this chat itself.
    pub hidden_chat: bool,
    /// The hidden people in it, as normalized handles.
    pub hidden_people: Vec<String>,
    /// The user removed it from the cloud, so the server must not hear of it.
    pub removed: bool,
    /// The cloud copy includes it.
    pub uploads: bool,
}

impl Verdict {
    pub fn hidden(&self) -> bool {
        self.hidden_chat || !self.hidden_people.is_empty()
    }

    pub fn in_feed(&self) -> bool {
        self.added && !self.removed
    }
}

pub type Verdicts = HashMap<String, Verdict>;

impl Rules {
    pub fn from_state(state: &AppState) -> Self {
        let normalized =
            |handles: &[String]| handles.iter().map(|h| handle::normalize(h)).collect();
        let set = |guids: &[String]| guids.iter().cloned().collect();
        Self {
            visibility: state.effective_ai_visibility(),
            cloud_storage: state.cloud_storage,
            added_handles: normalized(&state.tracked_handles),
            stored_chats: set(&state.tracked_chat_guids),
            hidden_handles: normalized(&state.hidden_handles),
            hidden_chats: set(&state.ai_hidden_chat_guids),
            removed_chats: set(&state.removed_chat_guids),
            unsettled: state.access_unknown || state.tracked_handles_hash.is_none(),
        }
    }

    /// `chats` must be every chat: Messages gives a group a new chat when its members change, and
    /// the new one follows what the user chose for the old one.
    pub fn judge(&self, chats: &[ChatFacts]) -> Verdicts {
        let threads = threads(chats);
        let mut added_threads = HashSet::new();
        let mut hidden_threads = HashSet::new();
        for (chat, thread) in chats.iter().zip(&threads) {
            if chat.members.iter().any(|m| self.added_handles.contains(m))
                || (chat.is_group && self.stored_chats.contains(&chat.guid))
            {
                added_threads.insert(*thread);
            }
            if self.hidden_chats.contains(&chat.guid) {
                hidden_threads.insert(*thread);
            }
        }
        chats
            .iter()
            .zip(&threads)
            .map(|(chat, thread)| {
                let added = added_threads.contains(thread);
                let removed = self.removed_chats.contains(&chat.guid);
                // the server drops messages of a group it has no conversation for yet
                let accepted = !chat.is_group || self.stored_chats.contains(&chat.guid);
                let verdict = Verdict {
                    added,
                    hidden_chat: hidden_threads.contains(thread),
                    hidden_people: chat
                        .members
                        .iter()
                        .filter(|m| self.hidden_handles.contains(*m))
                        .cloned()
                        .collect(),
                    removed,
                    uploads: self.cloud_storage && added && !removed && accepted,
                };
                (chat.guid.clone(), verdict)
            })
            .collect()
    }

    pub fn judge_store(&self, conn: &mut SqliteConnection) -> Result<Verdicts, StoreError> {
        Ok(self.judge(&facts(conn)?))
    }

    /// What the server may read over the link, decided here so it cannot widen it.
    pub fn visible(&self, conn: &mut SqliteConnection) -> Result<Visible, StoreError> {
        let only_added = self.visibility == AiVisibility::OverlookOnly;
        if !only_added && self.hidden_chats.is_empty() && self.hidden_handles.is_empty() {
            return Ok(Visible::everything());
        }
        Ok(Visible::only(
            self.judge_store(conn)?
                .into_iter()
                .filter(|(_, verdict)| !verdict.hidden() && (verdict.added || !only_added))
                .map(|(guid, _)| guid)
                .collect(),
        ))
    }
}

pub fn facts(conn: &mut SqliteConnection) -> Result<Vec<ChatFacts>, StoreError> {
    Ok(query::all_chats(conn)?
        .iter()
        .map(ChatFacts::from)
        .collect())
}

/// Every chat of the thread `chat_guid` belongs to, itself included.
pub fn thread_of(chats: &[ChatFacts], chat_guid: &str) -> Vec<String> {
    let threads = threads(chats);
    let Some(position) = chats.iter().position(|chat| chat.guid == chat_guid) else {
        return vec![chat_guid.to_owned()];
    };
    chats
        .iter()
        .zip(&threads)
        .filter(|(_, thread)| **thread == threads[position])
        .map(|(chat, _)| chat.guid.clone())
        .collect()
}

/// A thread number per chat. Groups that share a group id, directly or through another, share one.
fn threads(chats: &[ChatFacts]) -> Vec<usize> {
    fn root(parents: &mut [usize], mut index: usize) -> usize {
        while parents[index] != index {
            parents[index] = parents[parents[index]];
            index = parents[index];
        }
        index
    }

    let mut parents: Vec<usize> = (0..chats.len()).collect();
    let mut owners: HashMap<&str, usize> = HashMap::new();
    for (index, chat) in chats.iter().enumerate() {
        for id in [&chat.group_id, &chat.original_group_id]
            .into_iter()
            .flatten()
        {
            let owner = *owners.entry(id).or_insert(index);
            let (a, b) = (root(&mut parents, owner), root(&mut parents, index));
            parents[b] = a;
        }
    }
    (0..chats.len())
        .map(|index| root(&mut parents, index))
        .collect()
}
