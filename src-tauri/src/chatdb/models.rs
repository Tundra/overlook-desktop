use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub chat_id: i64,
    pub guid: String,
    pub chat_identifier: String,
    /// Resolved label: group name, the AddressBook contact name, or the
    /// formatted handle.
    pub display_name: String,
    /// The participants' handles, formatted — shown alongside a resolved name
    /// so it stays clear which number/email a conversation covers.
    pub handle_label: String,
    pub is_group: bool,
    pub participants: Vec<String>,
    pub message_count: i64,
    /// Unix milliseconds.
    pub last_message_at: i64,
    pub last_message_preview: Option<String>,
    pub last_message_from_me: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    /// `message.ROWID`. Unused by the UI, but this is the watermark that
    /// incremental sync will page on later.
    pub row_id: i64,
    pub guid: String,
    pub text: Option<String>,
    pub is_from_me: bool,
    pub sender: String,
    pub sender_handle: Option<String>,
    /// Unix milliseconds.
    pub delivered_at: i64,
    pub service: Option<String>,
    pub has_attachments: bool,
    /// App/balloon payload (Apple Pay, polls, link previews). These legitimately
    /// have no decodable text.
    pub is_app_message: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DbStatus {
    pub path: String,
    pub accessible: bool,
    pub message_count: i64,
    pub chat_count: i64,
    /// Present when `accessible` is false.
    pub error: Option<String>,
}
