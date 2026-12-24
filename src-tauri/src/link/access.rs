//! The chats a link request may read, as [`crate::rules::Rules::visible`] decided.

use std::collections::HashSet;

/// `None` means every chat.
#[derive(Debug, Clone)]
pub struct Visible(Option<HashSet<String>>);

impl Visible {
    pub fn everything() -> Self {
        Self(None)
    }

    pub fn only(chat_guids: HashSet<String>) -> Self {
        Self(Some(chat_guids))
    }

    pub fn allows(&self, chat_guid: &str) -> bool {
        self.0.as_ref().map_or(true, |set| set.contains(chat_guid))
    }

    /// The caller's chat filter cut down to what is visible; `None` still means every chat.
    pub fn narrow(&self, requested: Option<&[String]>) -> Option<Vec<String>> {
        match (requested, &self.0) {
            (requested, None) => requested.map(<[String]>::to_vec),
            (None, Some(set)) => Some(set.iter().cloned().collect()),
            (Some(requested), Some(_)) => Some(self.retain(requested)),
        }
    }

    pub fn retain(&self, guids: &[String]) -> Vec<String> {
        guids
            .iter()
            .filter(|guid| self.allows(guid))
            .cloned()
            .collect()
    }
}
