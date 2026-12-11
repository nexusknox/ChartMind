-- One row per OpenAI request a user starts (a chart analysis or a chart
-- question), successful or not, since each is a paid API call. Used to
-- enforce the per-user daily limit (`AI_DAILY_LIMIT`). `created_at` is Unix
-- seconds; rows older than a day no longer count and are pruned.
CREATE TABLE ai_requests (
    id         INTEGER PRIMARY KEY,
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    kind       TEXT    NOT NULL CHECK (kind IN ('analysis', 'question')),
    created_at INTEGER NOT NULL
);

CREATE INDEX ai_requests_user_time ON ai_requests(user_id, created_at);
CREATE INDEX ai_requests_time ON ai_requests(created_at);
