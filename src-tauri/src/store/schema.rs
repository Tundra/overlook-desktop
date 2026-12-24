//! Schema of the local store. Bump [`SCHEMA_VERSION`] on any change: the file
//! is a derived index, so a mismatch deletes it and the next ingest rebuilds it,
//! unless the store knows how to upgrade that version in place.

pub(super) const SCHEMA_VERSION: i64 = 5;
/// Version 4 added the feed tables and version 5 the chunk keys, so older stores keep their
/// messages and embeddings.
pub(super) const UPGRADABLE_FROM: i64 = 3;

pub(super) const META_SCHEMA_VERSION: &str = "schema_version";
pub(super) const META_WATERMARK: &str = "watermark";
pub(super) const META_FEED_EPOCH: &str = "feed_epoch";
pub(super) const META_FEED_REV: &str = "feed_rev";
pub(super) const META_CHUNK_REV: &str = "chunk_rev";

/// `chat.id` and `message.id` are chat.db ROWIDs. The message FTS triggers skip NULL bodies on
/// insert and delete alike. A chunk's `embedding` is little-endian `f32`s, L2-normalized.
/// A `feed_item` with `removed = 1` is a tombstone: its `value` is gone, its `hash` is the last one.
/// A chunk's `key` names it across rebuilds and Macs, for the cloud copy; `chunk_rev` in `meta`
/// moves on every chunk change, whichever process makes it.
pub(super) const SCHEMA: &str = "
CREATE TABLE meta (
    key TEXT PRIMARY KEY,
    value
) WITHOUT ROWID;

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

CREATE TABLE chunk (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    chat_guid TEXT NOT NULL,
    first_message_id INTEGER NOT NULL,
    last_message_id INTEGER NOT NULL,
    span_start_at INTEGER NOT NULL,
    span_end_at INTEGER NOT NULL,
    content TEXT NOT NULL,
    model TEXT,
    embedding BLOB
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
";

/// Part of [`SCHEMA`] since version 4; idempotent so the version 3 upgrade can run it.
pub(super) const FEED_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS feed_item (
    feed TEXT NOT NULL,
    key TEXT NOT NULL,
    rev INTEGER NOT NULL,
    hash TEXT NOT NULL,
    value TEXT,
    removed INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (feed, key)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS feed_item_rev ON feed_item(feed, rev);
";

/// Part of [`SCHEMA`] since version 5; the upgrade fills `key` for existing chunks before the triggers exist.
pub(super) const CHUNK_KEY_SCHEMA: &str = "
ALTER TABLE chunk ADD COLUMN key TEXT NOT NULL DEFAULT '';
CREATE INDEX chunk_key ON chunk(chat_guid, key);
";

pub(super) const CHUNK_REV_TRIGGERS: &str = "
CREATE TRIGGER chunk_rev_insert AFTER INSERT ON chunk BEGIN
    UPDATE meta SET value = value + 1 WHERE key = 'chunk_rev';
END;
CREATE TRIGGER chunk_rev_delete AFTER DELETE ON chunk BEGIN
    UPDATE meta SET value = value + 1 WHERE key = 'chunk_rev';
END;
CREATE TRIGGER chunk_rev_embed AFTER UPDATE OF model, embedding ON chunk BEGIN
    UPDATE meta SET value = value + 1 WHERE key = 'chunk_rev';
END;
";
