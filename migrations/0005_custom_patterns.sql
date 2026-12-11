-- Custom patterns: a user's own combination of predefined conditions,
-- watched on one pair and timeframe. `conditions` is a comma-separated list
-- of condition slugs (e.g. `bullish-engulfing,return-to-ma-50`) and
-- `match_mode` says whether all of them must happen on the same candle
-- ('all', AND) or any one is enough ('any', OR); both are validated by the
-- application. `last_candle_time` is the open time (Unix ms) of the newest
-- closed candle already evaluated, so each candle is evaluated once.
CREATE TABLE custom_patterns (
    id               INTEGER PRIMARY KEY,
    user_id          INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name             TEXT    NOT NULL CHECK (length(name) BETWEEN 1 AND 80),
    symbol           TEXT    NOT NULL CHECK (symbol IN ('btcusdt', 'ethusdt', 'solusdt')),
    interval         TEXT    NOT NULL CHECK (interval IN ('1m', '5m', '15m', '1h', '4h', '1d')),
    match_mode       TEXT    NOT NULL CHECK (match_mode IN ('all', 'any')),
    conditions       TEXT    NOT NULL CHECK (length(conditions) > 0),
    active           INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
    created_at       TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    last_checked_at  TEXT,
    last_candle_time INTEGER,
    last_error       TEXT
);

CREATE INDEX custom_patterns_user ON custom_patterns(user_id, id);
CREATE INDEX custom_patterns_active ON custom_patterns(active, symbol, interval);

-- One alert per custom pattern and matching candle (`candle_time` is the
-- candle's open time, Unix ms), so a candle never alerts twice.
CREATE TABLE custom_pattern_alerts (
    id                INTEGER PRIMARY KEY,
    custom_pattern_id INTEGER NOT NULL REFERENCES custom_patterns(id) ON DELETE CASCADE,
    user_id           INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    symbol            TEXT    NOT NULL,
    interval          TEXT    NOT NULL,
    candle_time       INTEGER NOT NULL,
    close             REAL    NOT NULL,
    summary           TEXT    NOT NULL,
    detected_at       TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    UNIQUE (custom_pattern_id, candle_time)
);

CREATE INDEX custom_pattern_alerts_user ON custom_pattern_alerts(user_id, id);
