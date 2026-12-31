-- For tests: fails unless both text indexes hold exactly what their tables do.
BEGIN;
-- Not indexed, which the check would report.
DELETE FROM conversation_message WHERE body IS NULL;
INSERT INTO conversation_message_trigram(conversation_message_trigram, rank)
    VALUES ('integrity-check', 1);
INSERT INTO embedding_chunk_words(embedding_chunk_words, rank) VALUES ('integrity-check', 1);
ROLLBACK;
