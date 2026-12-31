// @generated automatically by Diesel CLI.

diesel::table! {
    contact_name (value_norm) {
        value_norm -> Text,
        name -> Text,
    }
}

diesel::table! {
    conversation (id) {
        id -> BigInt,
        channel -> Text,
        external_account_id -> BigInt,
        external_conversation_id -> Text,
        is_group -> Bool,
        message_count -> BigInt,
        participant_count -> BigInt,
        last_activity_at -> BigInt,
        search_text -> Text,
        metadata -> Text,
    }
}

diesel::table! {
    conversation_message (id) {
        id -> BigInt,
        conversation_id -> BigInt,
        external_message_id -> Text,
        sender_type -> Text,
        sender_external_id -> Nullable<Text>,
        sender_name -> Nullable<Text>,
        body -> Nullable<Text>,
        delivered_at -> BigInt,
        is_reaction -> Bool,
        metadata -> Nullable<Text>,
    }
}

diesel::table! {
    conversation_participant (conversation_id, position) {
        conversation_id -> BigInt,
        position -> Integer,
        kind -> Text,
        value -> Text,
        value_norm -> Text,
        name -> Nullable<Text>,
    }
}

diesel::table! {
    embedding_chunk (id) {
        id -> BigInt,
        source_kind -> Text,
        source_id -> BigInt,
        chunk_key -> Text,
        first_message_id -> BigInt,
        last_message_id -> BigInt,
        span_start_at -> BigInt,
        span_end_at -> BigInt,
        content -> Text,
        model -> Nullable<Text>,
        embedding -> Nullable<Binary>,
    }
}

diesel::table! {
    embedding_job (source_kind, source_id) {
        source_kind -> Text,
        source_id -> BigInt,
        since -> BigInt,
    }
}

diesel::table! {
    source_account (id) {
        id -> BigInt,
        provider -> Text,
        external_id -> Text,
    }
}

diesel::table! {
    source_feed_item (feed, key) {
        feed -> Text,
        key -> Text,
        rev -> BigInt,
        hash -> Text,
        value -> Nullable<Text>,
        removed -> Bool,
    }
}

diesel::table! {
    source_stream (id) {
        id -> BigInt,
        source_account_id -> BigInt,
        kind -> Text,
        cursor -> Text,
    }
}

diesel::table! {
    store_state (id) {
        id -> BigInt,
        feed_epoch -> Text,
        feed_rev -> BigInt,
        chunk_rev -> BigInt,
    }
}

diesel::joinable!(conversation -> source_account (external_account_id));
diesel::joinable!(conversation_message -> conversation (conversation_id));
diesel::joinable!(conversation_participant -> conversation (conversation_id));
diesel::joinable!(embedding_chunk -> conversation (source_id));
diesel::joinable!(embedding_job -> conversation (source_id));
diesel::joinable!(source_stream -> source_account (source_account_id));

diesel::allow_tables_to_appear_in_same_query!(
    contact_name,
    conversation,
    conversation_message,
    conversation_participant,
    embedding_chunk,
    embedding_job,
    source_account,
    source_feed_item,
    source_stream,
    store_state,
);
