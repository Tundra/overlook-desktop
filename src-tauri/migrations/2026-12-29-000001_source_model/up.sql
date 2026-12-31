CREATE TABLE source_account (
    id INTEGER PRIMARY KEY NOT NULL,
    provider TEXT NOT NULL,
    external_id TEXT NOT NULL,
    UNIQUE (provider, external_id)
);

-- `cursor` is JSON that only the reader of that source understands.
CREATE TABLE source_stream (
    id INTEGER PRIMARY KEY NOT NULL,
    source_account_id BIGINT NOT NULL REFERENCES source_account(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('chat', 'mail')),
    cursor TEXT NOT NULL DEFAULT '{}',
    UNIQUE (source_account_id, kind)
);

-- `message_count` and `last_activity_at` are what the source says, not what is stored here.
CREATE TABLE conversation (
    id INTEGER PRIMARY KEY NOT NULL,
    channel TEXT NOT NULL,
    external_account_id BIGINT NOT NULL REFERENCES source_account(id) ON DELETE CASCADE,
    external_conversation_id TEXT NOT NULL,
    is_group BOOLEAN NOT NULL DEFAULT 0,
    message_count BIGINT NOT NULL DEFAULT 0,
    participant_count BIGINT NOT NULL DEFAULT 0,
    last_activity_at BIGINT NOT NULL,
    search_text TEXT NOT NULL DEFAULT '',
    metadata TEXT NOT NULL DEFAULT '{}',
    UNIQUE (channel, external_conversation_id)
);

CREATE TABLE conversation_participant (
    conversation_id BIGINT NOT NULL REFERENCES conversation(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('phone', 'email', 'other')),
    value TEXT NOT NULL,
    value_norm TEXT NOT NULL,
    name TEXT,
    PRIMARY KEY (conversation_id, position)
) WITHOUT ROWID;

CREATE TABLE conversation_message (
    id INTEGER PRIMARY KEY NOT NULL,
    conversation_id BIGINT NOT NULL REFERENCES conversation(id) ON DELETE CASCADE,
    external_message_id TEXT NOT NULL,
    sender_type TEXT NOT NULL CHECK (sender_type IN ('self', 'contact')),
    sender_external_id TEXT,
    sender_name TEXT,
    body TEXT,
    delivered_at BIGINT NOT NULL,
    is_reaction BOOLEAN NOT NULL DEFAULT 0,
    metadata TEXT,
    UNIQUE (conversation_id, external_message_id)
);

-- AUTOINCREMENT: a vector is saved by id, maybe after its chunk was rebuilt.
CREATE TABLE embedding_chunk (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    source_kind TEXT NOT NULL DEFAULT 'conversation' CHECK (source_kind = 'conversation'),
    source_id BIGINT NOT NULL REFERENCES conversation(id) ON DELETE CASCADE,
    chunk_key TEXT NOT NULL,
    first_message_id BIGINT NOT NULL,
    last_message_id BIGINT NOT NULL,
    span_start_at BIGINT NOT NULL,
    span_end_at BIGINT NOT NULL,
    content TEXT NOT NULL,
    model TEXT,
    embedding BLOB
);

CREATE TABLE embedding_job (
    source_kind TEXT NOT NULL DEFAULT 'conversation' CHECK (source_kind = 'conversation'),
    source_id BIGINT NOT NULL REFERENCES conversation(id) ON DELETE CASCADE,
    since BIGINT NOT NULL,
    PRIMARY KEY (source_kind, source_id)
) WITHOUT ROWID;

CREATE TABLE source_feed_item (
    feed TEXT NOT NULL,
    key TEXT NOT NULL,
    rev BIGINT NOT NULL,
    hash TEXT NOT NULL,
    value TEXT,
    removed BOOLEAN NOT NULL DEFAULT 0,
    PRIMARY KEY (feed, key)
) WITHOUT ROWID;

CREATE TABLE store_state (
    id INTEGER PRIMARY KEY NOT NULL CHECK (id = 1),
    feed_epoch TEXT NOT NULL,
    feed_rev BIGINT NOT NULL,
    chunk_rev BIGINT NOT NULL
);

INSERT INTO source_account (id, provider, external_id) VALUES (1, 'imessage', 'imessage');

-- A first read cut short left messages without a chat. They are not copied, so they are read again.
INSERT INTO source_stream (id, source_account_id, kind, cursor)
SELECT 1, 1, 'chat', json_object('messageRowId', max(0, min(value, coalesce(
           (SELECT min(id) - 1 FROM message WHERE chat_guid NOT IN (SELECT guid FROM chat)),
           value))))
  FROM meta WHERE key = 'watermark';

INSERT INTO store_state (id, feed_epoch, feed_rev, chunk_rev)
SELECT 1,
       (SELECT value FROM meta WHERE key = 'feed_epoch'),
       (SELECT value FROM meta WHERE key = 'feed_rev'),
       (SELECT value FROM meta WHERE key = 'chunk_rev');

-- `json_patch` leaves out the keys whose value is null.
INSERT INTO conversation (id, channel, external_account_id, external_conversation_id, is_group,
                          message_count, participant_count, last_activity_at, search_text, metadata)
SELECT id, 'imessage', 1, guid, is_group, message_count,
       CASE WHEN is_group THEN json_array_length(participants) ELSE 1 END,
       last_message_at, search_text,
       json_patch('{}', json_object('chatIdentifier', handle, 'name', display_name,
                                    'groupId', group_id, 'originalGroupId', original_group_id))
  FROM chat;

-- The next ingest corrects a group member's `value_norm` this cannot work out: "(555) 123-4567".
INSERT INTO conversation_participant (conversation_id, position, kind, value, value_norm, name)
WITH person (conversation_id, position, value, value_norm, name) AS (
    SELECT id, 0, handle, handle_norm, contact_name FROM chat WHERE NOT is_group
    UNION ALL
    SELECT chat.id, member.key, json_extract(member.value, '$.handle'), NULL,
           json_extract(member.value, '$.contactName')
      FROM chat, json_each(chat.participants) member
     WHERE chat.is_group
)
SELECT conversation_id, position,
       CASE WHEN instr(value, '@') THEN 'email'
            WHEN value GLOB '*[A-Za-z]*' OR value NOT GLOB '*[0-9]*' THEN 'other'
            ELSE 'phone' END,
       value,
       CASE WHEN value_norm IS NOT NULL THEN value_norm
            WHEN instr(value, '@') THEN lower(trim(value))
            WHEN value GLOB '*[^0-9]*' THEN value
            WHEN length(value) = 10 THEN '+1' || value
            ELSE '+' || value END,
       name
  FROM person;

-- One message can have been stored twice under one guid. The first copy stays.
INSERT OR IGNORE INTO conversation_message (id, conversation_id, external_message_id, sender_type,
                                            sender_external_id, body, delivered_at, is_reaction,
                                            metadata)
SELECT message.id, chat.id, message.guid,
       CASE WHEN message.is_from_me THEN 'self' ELSE 'contact' END,
       message.sender_handle, message.body, message.delivered_at, message.is_reaction,
       CASE WHEN message.attachments IS NOT NULL
            THEN json_object('attachments', json(message.attachments)) END
  FROM message JOIN chat ON chat.guid = message.chat_guid
 ORDER BY message.id;

INSERT INTO embedding_chunk (id, source_id, chunk_key, first_message_id, last_message_id,
                             span_start_at, span_end_at, content, model, embedding)
SELECT chunk.id, chat.id, chunk.key, chunk.first_message_id, chunk.last_message_id,
       chunk.span_start_at, chunk.span_end_at, chunk.content, chunk.model, chunk.embedding
  FROM chunk JOIN chat ON chat.guid = chunk.chat_guid
 ORDER BY chunk.id;

INSERT INTO embedding_job (source_id, since)
SELECT source_id, min(since)
  FROM (
    SELECT chat.id AS source_id, chunk_dirty.since AS since
      FROM chunk_dirty JOIN chat ON chat.guid = chunk_dirty.chat_guid
    UNION ALL
    SELECT chat.id, message.delivered_at
      FROM message JOIN chat ON chat.guid = message.chat_guid
     WHERE message.id NOT IN (SELECT id FROM conversation_message)
  )
 GROUP BY source_id;

INSERT INTO source_feed_item (feed, key, rev, hash, value, removed)
SELECT feed, key, rev, hash, value, removed FROM feed_item;

DELETE FROM sqlite_sequence WHERE name = 'embedding_chunk';
INSERT INTO sqlite_sequence (name, seq)
SELECT 'embedding_chunk', seq FROM sqlite_sequence WHERE name = 'chunk';

DROP TABLE message_trigram;
DROP TABLE chunk_words;
DROP TABLE message;
DROP TABLE chunk;
DROP TABLE chunk_dirty;
DROP TABLE chat;
DROP TABLE feed_item;
DROP TABLE meta;

ALTER TABLE contact_name RENAME COLUMN handle_norm TO value_norm;

CREATE INDEX conversation_participant_value ON conversation_participant(value_norm);
CREATE INDEX conversation_message_time ON conversation_message(conversation_id, delivered_at);
CREATE INDEX conversation_message_delivered ON conversation_message(delivered_at);
CREATE INDEX embedding_chunk_span ON embedding_chunk(source_id, span_start_at, first_message_id);
CREATE INDEX embedding_chunk_key ON embedding_chunk(source_id, chunk_key);
CREATE INDEX embedding_chunk_pending ON embedding_chunk(span_end_at) WHERE embedding IS NULL;
CREATE INDEX source_feed_item_rev ON source_feed_item(feed, rev);

CREATE VIRTUAL TABLE conversation_message_trigram USING fts5(
    body, content='conversation_message', content_rowid='id', tokenize='trigram'
);
INSERT INTO conversation_message_trigram (rowid, body)
SELECT id, body FROM conversation_message WHERE body IS NOT NULL ORDER BY id;

CREATE VIRTUAL TABLE embedding_chunk_words USING fts5(
    content, content='embedding_chunk', content_rowid='id',
    tokenize='porter unicode61 remove_diacritics 2'
);
INSERT INTO embedding_chunk_words (rowid, content)
SELECT id, content FROM embedding_chunk ORDER BY id;

-- NULL bodies are skipped on insert and delete alike.
CREATE TRIGGER conversation_message_fts_insert AFTER INSERT ON conversation_message
WHEN new.body IS NOT NULL BEGIN
    INSERT INTO conversation_message_trigram(rowid, body) VALUES (new.id, new.body);
END;
CREATE TRIGGER conversation_message_fts_delete AFTER DELETE ON conversation_message
WHEN old.body IS NOT NULL BEGIN
    INSERT INTO conversation_message_trigram(conversation_message_trigram, rowid, body)
        VALUES ('delete', old.id, old.body);
END;
CREATE TRIGGER conversation_message_fts_update AFTER UPDATE OF body ON conversation_message BEGIN
    INSERT INTO conversation_message_trigram(conversation_message_trigram, rowid, body)
        SELECT 'delete', old.id, old.body WHERE old.body IS NOT NULL;
    INSERT INTO conversation_message_trigram(rowid, body)
        SELECT new.id, new.body WHERE new.body IS NOT NULL;
END;

CREATE TRIGGER embedding_chunk_fts_insert AFTER INSERT ON embedding_chunk BEGIN
    INSERT INTO embedding_chunk_words(rowid, content) VALUES (new.id, new.content);
END;
CREATE TRIGGER embedding_chunk_fts_delete AFTER DELETE ON embedding_chunk BEGIN
    INSERT INTO embedding_chunk_words(embedding_chunk_words, rowid, content)
        VALUES ('delete', old.id, old.content);
END;

-- `chunk_rev` moves on every chunk change, whichever process makes it.
CREATE TRIGGER embedding_chunk_rev_insert AFTER INSERT ON embedding_chunk BEGIN
    UPDATE store_state SET chunk_rev = chunk_rev + 1;
END;
CREATE TRIGGER embedding_chunk_rev_delete AFTER DELETE ON embedding_chunk BEGIN
    UPDATE store_state SET chunk_rev = chunk_rev + 1;
END;
CREATE TRIGGER embedding_chunk_rev_embed AFTER UPDATE OF model, embedding ON embedding_chunk BEGIN
    UPDATE store_state SET chunk_rev = chunk_rev + 1;
END;
