//! HTTP client for the server endpoints. Blocking on purpose — every call
//! site runs on a blocking thread (`spawn_blocking`), which keeps the sync
//! code linear and free of async plumbing.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::server;

pub const CLIENT_ID: &str = "overlook-mac";

pub const REVOKED_ERROR: &str = "device token revoked — reconnect to Overlook";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uti: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncMessageDto {
    pub external_message_id: String,
    pub chat_guid: String,
    pub handle: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender_handle: Option<String>,
    /// Group chats only: the sender may not be a contact on the server.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    pub is_from_me: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentDto>,
    pub delivered_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatParticipantDto {
    pub handle: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contact_name: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncChatDto {
    pub chat_guid: String,
    pub handle: String,
    pub is_group: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_group_id: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub participants: Vec<ChatParticipantDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contact_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_message_at: Option<String>,
    pub message_count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_preview: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub last_attachments: Vec<AttachmentDto>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncRequest {
    pub app_version: String,
    pub watermark: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tracked_handles_hash: Option<String>,
    pub messages: Vec<SyncMessageDto>,
    pub chats: Vec<SyncChatDto>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncResponse {
    pub ok: bool,
    pub required_version: String,
    /// False once the cloud copy was deleted on the web.
    #[serde(default)]
    pub stores_messages: Option<bool>,
    pub tracked_handles_hash: String,
    pub tracked_handles: Option<Vec<String>>,
    pub tracked_chat_guids: Option<Vec<String>>,
    pub hidden_handles: Option<Vec<String>>,
    pub removed_chat_guids: Option<Vec<String>>,
}

/// One chat's whole chunk list: `(key, embedded)` pairs, serialized as two-element arrays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChunkManifestDto {
    pub chat_guid: String,
    pub entries: Vec<(String, bool)>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChunkManifestRequest {
    pub app_version: String,
    pub model: String,
    pub manifests: Vec<ChunkManifestDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadedChunkDto {
    pub chat_guid: String,
    pub key: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vector: Option<Vec<f32>>,
    pub span_start_at: String,
    pub span_end_at: String,
    pub first_message_guid: String,
    pub last_message_guid: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChunkUploadRequest {
    pub app_version: String,
    pub model: String,
    pub chunks: Vec<UploadedChunkDto>,
}

/// `status` is `ok` or `refused`. A manifest answer carries `need`, an upload answer `stored`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ChunkChatResult {
    pub chat_guid: String,
    pub status: String,
    pub reason: Option<String>,
    pub need: Vec<String>,
    pub stored: Vec<String>,
}

impl ChunkChatResult {
    pub fn is_ok(&self) -> bool {
        self.status == "ok"
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChunkSyncResponse {
    pub required_version: String,
    pub chats: Vec<ChunkChatResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChunkSyncError {
    #[error("{REVOKED_ERROR}")]
    Revoked,
    #[error("cloud storage is off on the server")]
    CloudStorageOff,
    #[error("another Mac is the active one for this account")]
    NotActiveDevice,
    #[error("search index upload failed: {0}")]
    Failed(String),
}

#[derive(Debug, Deserialize)]
pub struct DeviceCodeResponse {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: Option<String>,
    pub expires_in: Option<u64>,
    pub interval: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct DeviceTokenResponse {
    access_token: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

pub enum TokenPoll {
    Approved { session_token: String },
    Pending,
    SlowDown,
    Failed(String),
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterResponse {
    pub device_id: String,
    pub token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountInfo {
    /// Only for the fingerprint: never saved or shown.
    #[serde(default, skip_serializing)]
    pub id: Option<String>,
    pub name: String,
    pub email: String,
}

/// What the server applies for this device: the cloud copy, pause, and which added chats are hidden.
/// What is left out stays as it is, so [`DeviceAccess::question`] changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceAccess {
    /// Always true: the server then refuses settings if another Mac was in charge meanwhile.
    pub asks_first: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloud_storage: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_paused: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hidden_chat_guids: Option<Vec<String>>,
}

impl DeviceAccess {
    pub fn question() -> Self {
        Self {
            asks_first: true,
            cloud_storage: None,
            ai_paused: None,
            hidden_chat_guids: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceAccessResponse {
    pub stores_messages: bool,
    pub ai_paused: bool,
    /// Only in answer to a question.
    #[serde(default)]
    pub hidden_chat_guids: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ErrorBody {
    error: Option<String>,
}

/// Why the server has not taken this Mac's access settings.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AccessError {
    #[error("{REVOKED_ERROR}")]
    Revoked,
    #[error("Another Mac is the active one for your Overlook account, so this Mac's settings were not applied.")]
    NotActiveDevice,
    #[error("This Mac has to read your account's settings first. It keeps trying.")]
    AskFirst,
    #[error(
        "Can't reach Overlook. Your settings are saved on this Mac and apply when it reconnects."
    )]
    Offline,
    #[error("Overlook couldn't apply your settings ({0}). This Mac keeps trying.")]
    Server(String),
    #[error("This Mac couldn't read its chats ({0}). It keeps trying.")]
    Local(String),
}

pub struct ServerClient {
    http: reqwest::blocking::Client,
    base: String,
}

impl ServerClient {
    pub fn new(base_url: &str) -> Result<Self, String> {
        Ok(Self {
            http: server::http_client(Duration::from_secs(30)).map_err(|e| e.to_string())?,
            base: server::normalize(base_url).map_err(|e| e.to_string())?,
        })
    }

    pub fn device_code(&self) -> Result<DeviceCodeResponse, String> {
        let response = self
            .http
            .post(format!("{}/api/auth/device/code", self.base))
            .json(&serde_json::json!({ "client_id": CLIENT_ID }))
            .send()
            .map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(format!("device code request failed: {}", response.status()));
        }
        response.json().map_err(|e| e.to_string())
    }

    pub fn poll_device_token(&self, device_code: &str) -> Result<TokenPoll, String> {
        let response = self
            .http
            .post(format!("{}/api/auth/device/token", self.base))
            .json(&serde_json::json!({
                "grant_type": "urn:ietf:params:oauth:grant-type:device_code",
                "device_code": device_code,
                "client_id": CLIENT_ID,
            }))
            .send()
            .map_err(|e| e.to_string())?;

        let body: DeviceTokenResponse = response.json().map_err(|e| e.to_string())?;
        if let Some(token) = body.access_token {
            return Ok(TokenPoll::Approved {
                session_token: token,
            });
        }
        match body.error.as_deref() {
            Some("authorization_pending") => Ok(TokenPoll::Pending),
            Some("slow_down") => Ok(TokenPoll::SlowDown),
            Some(error) => Ok(TokenPoll::Failed(
                body.error_description.unwrap_or_else(|| error.to_string()),
            )),
            None => Ok(TokenPoll::Failed("unexpected token response".into())),
        }
    }

    pub fn register(
        &self,
        session_token: &str,
        hostname: &str,
        app_version: &str,
    ) -> Result<RegisterResponse, String> {
        let response = self
            .http
            .post(format!("{}/api/device/register", self.base))
            .bearer_auth(session_token)
            .json(&serde_json::json!({ "hostname": hostname, "appVersion": app_version }))
            .send()
            .map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(format!("register failed: {}", response.status()));
        }
        response.json().map_err(|e| e.to_string())
    }

    pub fn unregister(&self, device_token: &str) -> Result<(), String> {
        let response = self
            .http
            .post(format!("{}/api/device/unregister", self.base))
            .header("x-device-token", device_token)
            .send()
            .map_err(|e| e.to_string())?;
        let status = response.status();
        // 401 means the device row is already gone — the goal state.
        if !status.is_success() && status != reqwest::StatusCode::UNAUTHORIZED {
            return Err(format!("unregister failed: {status}"));
        }
        Ok(())
    }

    pub fn me(&self, device_token: &str) -> Result<AccountInfo, String> {
        let response = self
            .http
            .get(format!("{}/api/device/me", self.base))
            .header("x-device-token", device_token)
            .send()
            .map_err(|e| e.to_string())?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(REVOKED_ERROR.into());
        }
        if !status.is_success() {
            return Err(format!("account fetch failed: {status}"));
        }
        response.json().map_err(|e| e.to_string())
    }

    /// Passed through untyped: the webview renders it and the server owns
    /// the shape.
    pub fn sources(&self, device_token: &str) -> Result<serde_json::Value, String> {
        let response = self
            .http
            .get(format!("{}/api/device/sources", self.base))
            .header("x-device-token", device_token)
            .send()
            .map_err(|e| e.to_string())?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(REVOKED_ERROR.into());
        }
        if !status.is_success() {
            return Err(format!("sources fetch failed: {status}"));
        }
        response.json().map_err(|e| e.to_string())
    }

    /// Applies cloud storage, pause and hidden chats at once; idempotent on the server.
    pub fn set_access(
        &self,
        device_token: &str,
        access: &DeviceAccess,
    ) -> Result<DeviceAccessResponse, AccessError> {
        let response = self
            .http
            .post(format!("{}/api/device/access", self.base))
            .header("x-device-token", device_token)
            .json(access)
            .send()
            .map_err(|e| {
                if e.is_connect() || e.is_timeout() {
                    AccessError::Offline
                } else {
                    AccessError::Server(e.to_string())
                }
            })?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(AccessError::Revoked);
        }
        if status == reqwest::StatusCode::CONFLICT {
            let body = response.json::<ErrorBody>().ok().and_then(|b| b.error);
            return Err(match body.as_deref() {
                Some("not_active_device") => AccessError::NotActiveDevice,
                Some("ask_first") => AccessError::AskFirst,
                _ => AccessError::Server(status.to_string()),
            });
        }
        if !status.is_success() {
            return Err(AccessError::Server(status.to_string()));
        }
        response
            .json::<DeviceAccessResponse>()
            .map_err(|e| AccessError::Server(e.to_string()))
    }

    pub fn chunk_manifest(
        &self,
        device_token: &str,
        request: &ChunkManifestRequest,
    ) -> Result<ChunkSyncResponse, ChunkSyncError> {
        self.chunk_call(device_token, "manifest", request)
    }

    pub fn chunk_upload(
        &self,
        device_token: &str,
        request: &ChunkUploadRequest,
    ) -> Result<ChunkSyncResponse, ChunkSyncError> {
        self.chunk_call(device_token, "upload", request)
    }

    fn chunk_call(
        &self,
        device_token: &str,
        path: &str,
        request: &impl Serialize,
    ) -> Result<ChunkSyncResponse, ChunkSyncError> {
        let response = self
            .http
            .post(format!("{}/api/imessage/chunks/{path}", self.base))
            .header("x-device-token", device_token)
            .json(request)
            .send()
            .map_err(|e| ChunkSyncError::Failed(e.to_string()))?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(ChunkSyncError::Revoked);
        }
        if status == reqwest::StatusCode::CONFLICT {
            let body = response.json::<ErrorBody>().ok().and_then(|b| b.error);
            return Err(match body.as_deref() {
                Some("not_active_device") => ChunkSyncError::NotActiveDevice,
                Some("cloud_storage_off") => ChunkSyncError::CloudStorageOff,
                _ => ChunkSyncError::Failed(status.to_string()),
            });
        }
        if !status.is_success() {
            return Err(ChunkSyncError::Failed(status.to_string()));
        }
        response
            .json()
            .map_err(|e| ChunkSyncError::Failed(e.to_string()))
    }

    pub fn sync(&self, device_token: &str, request: &SyncRequest) -> Result<SyncResponse, String> {
        let response = self
            .http
            .post(format!("{}/api/imessage/sync", self.base))
            .header("x-device-token", device_token)
            .json(request)
            .send()
            .map_err(|e| e.to_string())?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(REVOKED_ERROR.into());
        }
        if !status.is_success() {
            return Err(format!("sync failed: {status}"));
        }
        response.json().map_err(|e| e.to_string())
    }
}
