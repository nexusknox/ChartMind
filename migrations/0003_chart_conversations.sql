-- One follow-up conversation per uploaded chart. `user_id` repeats the
-- chart's owner so ownership can be checked on the conversation itself.
CREATE TABLE chart_conversations (
    id         INTEGER PRIMARY KEY,
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    chart_id   INTEGER NOT NULL UNIQUE REFERENCES charts(id) ON DELETE CASCADE,
    created_at TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

CREATE INDEX chart_conversations_user_id ON chart_conversations(user_id);

-- Messages in a conversation, oldest first by id. `role` is who wrote it:
-- the signed-in user or the AI tutor.
CREATE TABLE chart_messages (
    id              INTEGER PRIMARY KEY,
    conversation_id INTEGER NOT NULL REFERENCES chart_conversations(id) ON DELETE CASCADE,
    role            TEXT    NOT NULL CHECK (role IN ('user', 'assistant')),
    content         TEXT    NOT NULL CHECK (length(content) > 0),
    created_at      TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

CREATE INDEX chart_messages_conversation_id ON chart_messages(conversation_id, id);
