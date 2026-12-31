use overlook_lib::store::Store;
use rusqlite::Connection;

/// Writes what `store` holds to `to`, as an app from before migrations kept it.
pub fn write_version_3(store: &Store, to: &std::path::Path) {
    let old = Connection::open(to).expect("open");
    old.execute_batch(include_str!("../../src/store/legacy/version_3.sql"))
        .expect("version 3");
    old.execute(
        "ATTACH ?1 AS new",
        [store.path().to_str().expect("text path")],
    )
    .expect("attach");
    old.execute_batch(
        "INSERT INTO chat
         SELECT id, external_conversation_id, metadata ->> 'chatIdentifier',
                CASE WHEN NOT is_group THEN (SELECT value_norm FROM new.conversation_participant
                                              WHERE conversation_id = conversation.id) END,
                is_group,
                metadata ->> 'name', metadata ->> 'groupId', metadata ->> 'originalGroupId',
                CASE WHEN NOT is_group THEN (SELECT name FROM new.conversation_participant
                                              WHERE conversation_id = conversation.id) END,
                CASE WHEN is_group THEN (
                    SELECT json_group_array(json_patch('{}', json_object('handle', value, 'contactName', name))
                                            ORDER BY position)
                      FROM new.conversation_participant WHERE conversation_id = conversation.id
                ) ELSE '[]' END,
                lower(CASE WHEN is_group THEN
                    concat_ws(char(10), metadata ->> 'name', (
                        SELECT group_concat(concat_ws(char(10), value, name), char(10) ORDER BY position)
                          FROM new.conversation_participant WHERE conversation_id = conversation.id))
                ELSE
                    concat_ws(char(10), metadata ->> 'name', (
                        SELECT concat_ws(char(10), name, value)
                          FROM new.conversation_participant WHERE conversation_id = conversation.id))
                END),
                message_count, last_activity_at
           FROM new.conversation;
         INSERT INTO message
         SELECT message.id, external_message_id, external_conversation_id, sender_external_id,
                sender_type = 'self', body, (
                    SELECT nullif(json_group_array(json_patch('{}', json_object(
                               'mimeType', value ->> 'mimeType', 'uti', value ->> 'uti',
                               'name', value ->> 'name')) ORDER BY key), '[]')
                      FROM json_each(message.metadata, '$.attachments')
                ), delivered_at, is_reaction
           FROM new.conversation_message message
           JOIN new.conversation ON conversation.id = conversation_id;
         INSERT INTO chunk
         SELECT chunk.id, external_conversation_id, first_message_id, last_message_id, span_start_at,
                span_end_at, content, model, embedding
           FROM new.embedding_chunk chunk JOIN new.conversation ON conversation.id = source_id;
         INSERT INTO contact_name SELECT * FROM new.contact_name;
         UPDATE meta SET value = (SELECT cursor ->> 'messageRowId' FROM new.source_stream)
          WHERE key = 'watermark';",
    )
    .expect("rows");
}
