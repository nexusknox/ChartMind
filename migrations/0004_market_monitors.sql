-- Market monitors: a user watching one pair and timeframe for chosen
-- patterns. `patterns` is a comma-separated list of pattern slugs (e.g.
-- `double-top,bullish-flag`), validated by the application.
-- `last_candle_time` is the open time (Unix ms) of the newest closed candle
-- already evaluated, so each candle is evaluated once, across restarts.
CREATE TABLE market_monitors (
    id               INTEGER PRIMARY KEY,
    user_id          INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    symbol           TEXT    NOT NULL CHECK (symbol IN ('btcusdt', 'ethusdt', 'solusdt')),
    interval         TEXT    NOT NULL CHECK (interval IN ('1m', '5m', '15m', '1h', '4h', '1d')),
    patterns         TEXT    NOT NULL CHECK (length(patterns) > 0),
    active           INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
    created_at       TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    last_checked_at  TEXT,
    last_candle_time INTEGER,
    last_error       TEXT,
    UNIQUE (user_id, symbol, interval)
);

CREATE INDEX market_monitors_active ON market_monitors(active, symbol, interval);

-- Alerts: one row per detected pattern occurrence. An occurrence is
-- identified by its monitor, pattern and the open time of its first swing
-- point, so the same detection is never stored twice. A pattern first seen
-- while developing is updated in place (not duplicated) when it confirms.
CREATE TABLE market_alerts (
    id              INTEGER PRIMARY KEY,
    monitor_id      INTEGER NOT NULL REFERENCES market_monitors(id) ON DELETE CASCADE,
    user_id         INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    symbol          TEXT    NOT NULL,
    interval        TEXT    NOT NULL,
    pattern         TEXT    NOT NULL,
    occurrence_time INTEGER NOT NULL,
    status          TEXT    NOT NULL CHECK (status IN ('developing', 'confirmed')),
    score           INTEGER NOT NULL CHECK (score BETWEEN 0 AND 100),
    start_time      INTEGER NOT NULL,
    end_time        INTEGER NOT NULL,
    breakout_time   INTEGER,
    breakout_price  REAL,
    summary         TEXT    NOT NULL,
    detected_at     TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    confirmed_at    TEXT,
    UNIQUE (monitor_id, pattern, occurrence_time)
);

CREATE INDEX market_alerts_user ON market_alerts(user_id, id);
CREATE INDEX market_alerts_monitor ON market_alerts(monitor_id, pattern, start_time);
