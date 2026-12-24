//! Integration tests for the CRM sync reads, against a synthetic `chat.db`
//! (same rationale as `tests/queries.rs`).

use crm_desktop_lib::chatdb::sync_queries::{
    last_message_preview, list_chat_summaries, list_messages_after,
};
use rusqlite::Connection;

mod common;

/// A 1:1 chat and a named group, with one attachment-carrying message.
fn fixture() -> Connection {
    let conn = common::empty_chat_db();

    conn.execute_batch(
        "INSERT INTO handle (ROWID, id) VALUES
            (1, '+15551234567'),
            (2, '+15559876543');

         INSERT INTO chat (ROWID, guid, chat_identifier, display_name, style, group_id, original_group_id) VALUES
            (1, 'iMessage;-;+15551234567', '+15551234567', NULL, 45, NULL, NULL),
            (2, 'iMessage;+;chat999', 'chat999', 'Weekend Plans', 43, 'B-EPOCH', 'A-ORIGIN'),
            (3, 'iMessage;+;chat555', 'chat555', 'Bet', 43, 'C-EPOCH', 'B-EPOCH');

         INSERT INTO chat_handle_join (chat_id, handle_id) VALUES
            (1, 1),
            (2, 1), (2, 2),
            (3, 1);

         INSERT INTO message (ROWID, guid, text, date, is_from_me, handle_id) VALUES
            (1, 'msg-1', 'hey', 700000000, 0, 1),
            (2, 'msg-2', 'trail or beach?', 700000060, 0, 2),
            (3, 'msg-3', 'here you go: \u{FFFC}', 700000120, 1, 0),
            (4, 'msg-4', NULL, 700000180, 0, 1);

         INSERT INTO chat_message_join (chat_id, message_id, message_date) VALUES
            (1, 1, 700000000), (2, 2, 700000060), (2, 3, 700000120), (3, 4, 700000180);

         INSERT INTO attachment (ROWID, mime_type, uti, transfer_name) VALUES
            (1, 'image/heic', 'public.heic', 'IMG_1234.heic'),
            (2, 'video/quicktime', 'com.apple.quicktime-movie', 'IMG_5678.mov');
         INSERT INTO message_attachment_join (message_id, attachment_id) VALUES (3, 1), (4, 2);
         UPDATE message SET cache_has_attachments = 1 WHERE ROWID IN (3, 4);",
    )
    .expect("seed");
    conn
}

#[test]
fn summaries_include_groups_with_participants() {
    let conn = fixture();
    let mut summaries = list_chat_summaries(&conn).expect("summaries");
    summaries.sort_by_key(|s| s.chat_id);

    assert_eq!(summaries.len(), 3);

    let direct = &summaries[0];
    assert!(!direct.is_group);
    assert_eq!(direct.handle, "+15551234567");
    assert_eq!(direct.display_name, None);

    let group = &summaries[1];
    assert!(group.is_group);
    assert_eq!(group.display_name.as_deref(), Some("Weekend Plans"));
    assert_eq!(group.participants.len(), 2);
    assert_eq!(group.group_id.as_deref(), Some("B-EPOCH"));
    assert_eq!(group.original_group_id.as_deref(), Some("A-ORIGIN"));

    // Segment chain: chat 3's original_group_id points at chat 2's group_id.
    let successor = &summaries[2];
    assert_eq!(successor.original_group_id, group.group_id);
}

/// A named group whose `chat_handle_join` rows are incomplete must still be a
/// group: `chat.style` decides, not the participant count.
#[test]
fn group_style_wins_over_missing_participants() {
    let conn = fixture();
    let summaries = list_chat_summaries(&conn).expect("summaries");

    let sparse_group = summaries.iter().find(|s| s.chat_id == 3).expect("chat 3");
    assert!(sparse_group.is_group);
    assert_eq!(sparse_group.display_name.as_deref(), Some("Bet"));
    assert_eq!(sparse_group.participants.len(), 1);
}

#[test]
fn preview_carries_attachments_for_attachment_only_messages() {
    let conn = fixture();

    let text_last = last_message_preview(&conn, 1).expect("chat 1 preview");
    assert_eq!(text_last.body.as_deref(), Some("hey"));
    assert!(text_last.attachments.is_empty());

    let attachment_only = last_message_preview(&conn, 3).expect("chat 3 preview");
    assert_eq!(attachment_only.body, None);
    assert_eq!(attachment_only.attachments.len(), 1);
    assert_eq!(
        attachment_only.attachments[0].mime_type.as_deref(),
        Some("video/quicktime")
    );
}

#[test]
fn drain_includes_group_messages_with_sender_handles() {
    let conn = fixture();
    let messages = list_messages_after(&conn, 0, 100).expect("messages");

    assert_eq!(messages.len(), 4);
    let group_msg = messages.iter().find(|m| m.guid == "msg-2").expect("msg-2");
    assert_eq!(group_msg.chat_guid, "iMessage;+;chat999");
    assert_eq!(group_msg.sender_handle.as_deref(), Some("+15559876543"));
    assert!(!group_msg.is_from_me);
}

#[test]
fn attachment_metadata_rides_along_and_placeholder_is_stripped() {
    let conn = fixture();
    let messages = list_messages_after(&conn, 0, 100).expect("messages");

    let with_attachment = messages.iter().find(|m| m.guid == "msg-3").expect("msg-3");
    assert_eq!(with_attachment.body.as_deref(), Some("here you go:"));
    assert_eq!(with_attachment.attachments.len(), 1);
    let meta = &with_attachment.attachments[0];
    assert_eq!(meta.mime_type.as_deref(), Some("image/heic"));
    assert_eq!(meta.uti.as_deref(), Some("public.heic"));
    assert_eq!(meta.name.as_deref(), Some("IMG_1234.heic"));

    let plain = messages.iter().find(|m| m.guid == "msg-1").expect("msg-1");
    assert!(plain.attachments.is_empty());
}

/// A message that lands in chat.db while an upload request is in flight must be read next time.
#[test]
fn the_live_drain_keeps_a_message_that_arrived_during_the_request() {
    use crm_desktop_lib::sync::next_watermark;

    let conn = fixture();
    let page = list_messages_after(&conn, 0, 500).expect("page");
    assert_eq!(page.last().map(|m| m.row_id), Some(4));

    conn.execute_batch(
        "INSERT INTO message (ROWID, guid, text, date, is_from_me, handle_id) VALUES
            (5, 'msg-5', 'arrived mid-request', 700000240, 0, 1);
         INSERT INTO chat_message_join (chat_id, message_id, message_date) VALUES (1, 5, 700000240);",
    )
    .expect("new message");

    let watermark = next_watermark(0, &page);
    let next = list_messages_after(&conn, watermark, 500).expect("next page");
    assert_eq!(
        next.iter().map(|m| m.guid.as_str()).collect::<Vec<_>>(),
        ["msg-5"]
    );
}

#[test]
fn a_message_not_yet_joined_to_its_chat_is_read_once_it_is() {
    use crm_desktop_lib::sync::next_watermark;

    let conn = fixture();
    conn.execute(
        "INSERT INTO message (ROWID, guid, text, date, is_from_me, handle_id)
         VALUES (5, 'msg-5', 'joined later', 700000240, 0, 1)",
        [],
    )
    .expect("message without its chat");
    let page = list_messages_after(&conn, 4, 500).expect("page");
    assert_eq!(page.len(), 0);
    let watermark = next_watermark(4, &page);
    assert_eq!(watermark, 4);

    conn.execute(
        "INSERT INTO chat_message_join (chat_id, message_id, message_date) VALUES (1, 5, 700000240)",
        [],
    )
    .expect("join");
    let next = list_messages_after(&conn, watermark, 500).expect("next page");
    assert_eq!(next.len(), 1);
}

#[test]
fn a_page_counts_only_messages_of_a_chat_it_can_upload() {
    let conn = fixture();
    conn.execute_batch(
        "INSERT INTO chat (ROWID, guid, chat_identifier, style) VALUES (4, '', 'nameless', 45);
         INSERT INTO message (ROWID, guid, text, date, is_from_me, handle_id) VALUES
            (5, 'msg-5', 'in a chat without a guid', 700000240, 0, 1),
            (6, 'msg-6', 'after it', 700000300, 0, 1);
         INSERT INTO chat_message_join (chat_id, message_id, message_date) VALUES
            (4, 5, 700000240), (1, 6, 700000300);",
    )
    .expect("seed");
    let page = list_messages_after(&conn, 4, 1).expect("page");
    assert_eq!(page.iter().map(|m| m.row_id).collect::<Vec<_>>(), [6]);
}
