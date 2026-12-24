//! `POST /api/device/people/add` and `/hide`, and the tracked-handles refresh that follows them.
//! Blocking, like `sync::api`; callers run it on a blocking thread.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::store::query::{Chat, Participant};
use crate::sync::api::REVOKED_ERROR;

const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddChat {
    pub chat_guid: String,
    pub is_group: bool,
    pub handle: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contact_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub participants: Vec<Participant>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_group_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_message_at: Option<String>,
    pub message_count: i64,
}

impl From<&Chat> for AddChat {
    fn from(chat: &Chat) -> Self {
        Self {
            chat_guid: chat.chat_guid.clone(),
            is_group: chat.is_group,
            handle: chat.handle.clone(),
            contact_name: chat.contact_name.clone(),
            display_name: chat.display_name.clone(),
            participants: chat.participants.clone(),
            original_group_id: chat.original_group_id.clone(),
            last_message_at: chat.last_message_at.clone(),
            message_count: chat.message_count,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum AddAction {
    Auto,
    Create,
    Link { connection_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub connection_id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum AddResponse {
    Added {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        connection_id: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        connection_ids: Vec<String>,
        #[serde(default)]
        created: bool,
    },
    NeedsChoice {
        candidates: Vec<Candidate>,
    },
}

/// The server's list of who and what the user added, hid or removed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tracked {
    pub handles: Vec<String>,
    pub chat_guids: Vec<String>,
    #[serde(default)]
    pub hidden_handles: Vec<String>,
    #[serde(default)]
    pub removed_chat_guids: Vec<String>,
    pub hash: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PeopleErrorKind {
    NotPaired,
    Offline,
    Revoked,
    Server,
    Local,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PeopleError {
    pub kind: PeopleErrorKind,
    pub message: String,
}

impl PeopleError {
    fn new(kind: PeopleErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn not_paired() -> Self {
        Self::new(
            PeopleErrorKind::NotPaired,
            "Sign in to Overlook to add people.",
        )
    }

    pub fn local(message: String) -> Self {
        Self::new(PeopleErrorKind::Local, message)
    }

    pub fn is_revoked(&self) -> bool {
        self.kind == PeopleErrorKind::Revoked
    }

    fn transport(error: &reqwest::Error) -> Self {
        if error.is_connect() || error.is_timeout() {
            Self::new(
                PeopleErrorKind::Offline,
                "Can't reach Overlook. Check your internet connection and try again.",
            )
        } else {
            Self::new(PeopleErrorKind::Server, error.to_string())
        }
    }
}

#[derive(Deserialize)]
struct ErrorBody {
    error: Option<String>,
}

pub struct PeopleClient {
    http: reqwest::blocking::Client,
    base: String,
}

impl PeopleClient {
    pub fn new(base_url: &str) -> Result<Self, PeopleError> {
        let http = reqwest::blocking::Client::builder()
            .timeout(TIMEOUT)
            .build()
            .map_err(|e| PeopleError::local(e.to_string()))?;
        Ok(Self {
            http,
            base: base_url.trim_end_matches('/').to_string(),
        })
    }

    pub fn add(
        &self,
        device_token: &str,
        chat: &AddChat,
        action: &AddAction,
    ) -> Result<AddResponse, PeopleError> {
        let response = self
            .http
            .post(format!("{}/api/device/people/add", self.base))
            .header("x-device-token", device_token)
            .json(&serde_json::json!({ "chat": chat, "action": action }))
            .send()
            .map_err(|e| PeopleError::transport(&e))?;
        let response = check(response, "add this chat")?;
        response
            .json()
            .map_err(|e| PeopleError::new(PeopleErrorKind::Server, e.to_string()))
    }

    pub fn set_hidden(
        &self,
        device_token: &str,
        handle: &str,
        hidden: bool,
    ) -> Result<(), PeopleError> {
        let response = self
            .http
            .post(format!("{}/api/device/people/hide", self.base))
            .header("x-device-token", device_token)
            .json(&serde_json::json!({ "handle": handle, "hidden": hidden }))
            .send()
            .map_err(|e| PeopleError::transport(&e))?;
        let what = if hidden { "hide" } else { "show" };
        check(response, &format!("{what} this person")).map(|_| ())
    }

    pub fn tracked(&self, device_token: &str) -> Result<Tracked, PeopleError> {
        let response = self
            .http
            .get(format!("{}/api/imessage/tracked-handles", self.base))
            .header("x-device-token", device_token)
            .send()
            .map_err(|e| PeopleError::transport(&e))?;
        let response = check(response, "refresh the people you added")?;
        response
            .json()
            .map_err(|e| PeopleError::new(PeopleErrorKind::Server, e.to_string()))
    }
}

fn check(
    response: reqwest::blocking::Response,
    what: &str,
) -> Result<reqwest::blocking::Response, PeopleError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err(PeopleError::new(PeopleErrorKind::Revoked, REVOKED_ERROR));
    }
    let detail = response
        .json::<ErrorBody>()
        .ok()
        .and_then(|body| body.error)
        .filter(|error| !error.trim().is_empty());
    let message = match detail {
        Some(error) => format!("Overlook couldn't {what}: {error}"),
        // An unknown route: the server predates this endpoint.
        None if status == reqwest::StatusCode::NOT_FOUND => {
            "Overlook can't do this from the Mac yet. Try again after it updates.".into()
        }
        None => format!("Overlook couldn't {what} ({status})."),
    };
    Err(PeopleError::new(PeopleErrorKind::Server, message))
}
