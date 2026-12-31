CREATE TABLE meta (
    key TEXT PRIMARY KEY,
    value
) WITHOUT ROWID;

-- `chat.id` and `message.id` are chat.db ROWIDs.
CREATE TABLE chat (
    id INTEGER PRIMARY KEY,
    guid TEXT NOT NULL UNIQUE,
    handle TEXT NOT NULL,
    handle_norm TEXT,
    is_group INTEGER NOT NULL,
    display_name TEXT,
    group_id TEXT,
    original_group_id TEXT,
    contact_name TEXT,
    participants TEXT NOT NULL,
    search_text TEXT NOT NULL,
    message_count INTEGER NOT NULL,
    last_message_at INTEGER NOT NULL
);

CREATE TABLE contact_name (
    handle_norm TEXT PRIMARY KEY,
    name TEXT NOT NULL
) WITHOUT ROWID;

CREATE TABLE message (
    id INTEGER PRIMARY KEY,
    guid TEXT NOT NULL,
    chat_guid TEXT NOT NULL,
    sender_handle TEXT,
    is_from_me INTEGER NOT NULL,
    body TEXT,
    attachments TEXT,
    delivered_at INTEGER NOT NULL,
    is_reaction INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX message_chat_time ON message(chat_guid, delivered_at);
CREATE INDEX message_time ON message(delivered_at);

CREATE VIRTUAL TABLE message_trigram USING fts5(
    body, content='message', content_rowid='id', tokenize='trigram'
);

-- NULL bodies are skipped on insert and delete alike.
CREATE TRIGGER message_fts_insert AFTER INSERT ON message WHEN new.body IS NOT NULL BEGIN
    INSERT INTO message_trigram(rowid, body) VALUES (new.id, new.body);
END;
CREATE TRIGGER message_fts_delete AFTER DELETE ON message WHEN old.body IS NOT NULL BEGIN
    INSERT INTO message_trigram(message_trigram, rowid, body) VALUES ('delete', old.id, old.body);
END;
CREATE TRIGGER message_fts_update AFTER UPDATE OF body ON message BEGIN
    INSERT INTO message_trigram(message_trigram, rowid, body)
        SELECT 'delete', old.id, old.body WHERE old.body IS NOT NULL;
    INSERT INTO message_trigram(rowid, body) SELECT new.id, new.body WHERE new.body IS NOT NULL;
END;

-- `embedding` is little-endian `f32`s, L2-normalized. The cloud copy names chunks by `key`.
CREATE TABLE chunk (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    chat_guid TEXT NOT NULL,
    first_message_id INTEGER NOT NULL,
    last_message_id INTEGER NOT NULL,
    span_start_at INTEGER NOT NULL,
    span_end_at INTEGER NOT NULL,
    content TEXT NOT NULL,
    model TEXT,
    embedding BLOB,
    key TEXT NOT NULL DEFAULT ''
);
CREATE INDEX chunk_chat ON chunk(chat_guid, span_start_at, first_message_id);

CREATE TABLE chunk_dirty (
    chat_guid TEXT PRIMARY KEY,
    since INTEGER NOT NULL
) WITHOUT ROWID;
CREATE INDEX chunk_pending ON chunk(span_end_at) WHERE embedding IS NULL;

CREATE VIRTUAL TABLE chunk_words USING fts5(
    content, content='chunk', content_rowid='id', tokenize='porter unicode61 remove_diacritics 2'
);
CREATE TRIGGER chunk_fts_insert AFTER INSERT ON chunk BEGIN
    INSERT INTO chunk_words(rowid, content) VALUES (new.id, new.content);
END;
CREATE TRIGGER chunk_fts_delete AFTER DELETE ON chunk BEGIN
    INSERT INTO chunk_words(chunk_words, rowid, content) VALUES ('delete', old.id, old.content);
END;

-- `removed = 1` is a tombstone: its `value` is gone, its `hash` is the last one.
CREATE TABLE feed_item (
    feed TEXT NOT NULL,
    key TEXT NOT NULL,
    rev INTEGER NOT NULL,
    hash TEXT NOT NULL,
    value TEXT,
    removed INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (feed, key)
) WITHOUT ROWID;
CREATE INDEX feed_item_rev ON feed_item(feed, rev);

CREATE INDEX chunk_key ON chunk(chat_guid, key);
-- `chunk_rev` moves on every chunk change, whichever process makes it.
CREATE TRIGGER chunk_rev_insert AFTER INSERT ON chunk BEGIN
    UPDATE meta SET value = value + 1 WHERE key = 'chunk_rev';
END;
CREATE TRIGGER chunk_rev_delete AFTER DELETE ON chunk BEGIN
    UPDATE meta SET value = value + 1 WHERE key = 'chunk_rev';
END;
CREATE TRIGGER chunk_rev_embed AFTER UPDATE OF model, embedding ON chunk BEGIN
    UPDATE meta SET value = value + 1 WHERE key = 'chunk_rev';
END;

INSERT INTO meta (key, value) VALUES
    ('schema_version', 5),
    ('watermark', 0),
    ('feed_epoch', lower(hex(randomblob(16)))),
    ('feed_rev', 0),
    ('chunk_rev', 0);
