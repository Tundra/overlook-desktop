//! What every reader of messages hands to the store. Times are Unix milliseconds.

pub mod imessage;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::chatdb::handle;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceConversationRecord {
    pub external_id: String,
    pub channel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub is_group: bool,
    /// Everyone but the user, in the source's order.
    pub participants: Vec<SourceParticipant>,
    /// What the source holds, which can be more than the store takes.
    pub message_count: i64,
    pub last_activity_at: i64,
    pub metadata: Map<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceParticipant {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// A phone number, or whatever else the source calls someone without an email address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParticipantKind {
    Phone,
    Email,
    Other,
}

impl ParticipantKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Phone => "phone",
            Self::Email => "email",
            Self::Other => "other",
        }
    }
}

impl SourceParticipant {
    pub fn from_handle(value: &str, name: Option<String>) -> Self {
        let value = Some(value.to_owned());
        if handle_kind(value.as_deref().unwrap_or_default()) == ParticipantKind::Email {
            Self {
                name,
                email: value,
                external_id: None,
            }
        } else {
            Self {
                name,
                email: None,
                external_id: value,
            }
        }
    }

    pub fn value(&self) -> &str {
        self.email
            .as_deref()
            .or(self.external_id.as_deref())
            .unwrap_or_default()
    }

    pub fn kind(&self) -> ParticipantKind {
        handle_kind(self.value())
    }

    pub fn value_norm(&self) -> String {
        handle::normalize(self.value())
    }
}

fn handle_kind(value: &str) -> ParticipantKind {
    if value.contains('@') {
        ParticipantKind::Email
    } else if value.contains(|c: char| c.is_ascii_alphabetic())
        || !value.contains(|c: char| c.is_ascii_digit())
    {
        ParticipantKind::Other
    } else {
        ParticipantKind::Phone
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SenderType {
    #[serde(rename = "self")]
    Me,
    Contact,
}

impl SenderType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Me => "self",
            Self::Contact => "contact",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceMessageRecord {
    pub conversation_external_id: String,
    pub external_id: String,
    pub sender_type: SenderType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_external_id: Option<String>,
    /// `None` for a message that is only attachments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    pub delivered_at: i64,
    /// Its text only quotes the message it reacts to.
    #[serde(default)]
    pub is_reaction: bool,
    pub metadata: Map<String, Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_handle_is_a_phone_an_email_or_something_else() {
        for (value, kind, norm) in [
            ("+15551234567", ParticipantKind::Phone, "+15551234567"),
            ("(555) 123-4567", ParticipantKind::Phone, "+15551234567"),
            ("72645", ParticipantKind::Phone, "+72645"),
            ("Ada@Example.com", ParticipantKind::Email, "ada@example.com"),
            ("BANK", ParticipantKind::Other, "BANK"),
        ] {
            let participant = SourceParticipant::from_handle(value, None);
            assert_eq!(participant.value(), value);
            assert_eq!(participant.kind(), kind, "{value}");
            assert_eq!(participant.value_norm(), norm);
            assert_eq!(participant.email.is_some(), kind == ParticipantKind::Email);
        }
    }

    #[test]
    fn records_use_the_shared_field_names() {
        let message = SourceMessageRecord {
            conversation_external_id: "c".into(),
            external_id: "m".into(),
            sender_type: SenderType::Me,
            sender_name: None,
            sender_external_id: Some("+15551234567".into()),
            body: Some("hi".into()),
            delivered_at: 1,
            is_reaction: false,
            metadata: Map::new(),
        };
        assert_eq!(
            serde_json::to_value(&message).expect("json"),
            serde_json::json!({
                "conversationExternalId": "c", "externalId": "m", "senderType": "self",
                "senderExternalId": "+15551234567", "body": "hi", "deliveredAt": 1,
                "isReaction": false, "metadata": {},
            })
        );
    }
}
