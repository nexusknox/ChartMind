-- Uploaded chart screenshots. The image itself lives on disk under the
-- upload directory with a generated name (`stored_name`); the name the user
-- uploaded it with is kept only for display.
CREATE TABLE charts (
    id            INTEGER PRIMARY KEY,
    user_id       INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    stored_name   TEXT    NOT NULL UNIQUE,
    original_name TEXT    NOT NULL,
    content_type  TEXT    NOT NULL CHECK (content_type IN ('image/png', 'image/jpeg', 'image/webp')),
    size_bytes    INTEGER NOT NULL CHECK (size_bytes > 0),
    created_at    TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

CREATE INDEX charts_user_id ON charts(user_id, id);

-- The AI analysis of a chart: at most one per chart. A failed attempt is
-- stored too (with a user-facing error) so it can be shown and retried.
-- `result_json` holds the validated analysis; it is NULL unless completed.
CREATE TABLE chart_analyses (
    chart_id    INTEGER PRIMARY KEY REFERENCES charts(id) ON DELETE CASCADE,
    status      TEXT    NOT NULL CHECK (status IN ('completed', 'failed')),
    model       TEXT    NOT NULL,
    result_json TEXT,
    error       TEXT,
    updated_at  TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    CHECK ((status = 'completed') = (result_json IS NOT NULL))
);
