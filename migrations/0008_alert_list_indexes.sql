-- Indexes for listing one monitor's or one custom pattern's alerts newest
-- first. Without them SQLite walks all of the user's alerts (by the
-- per-user index) until it finds enough for the one monitor or pattern.
CREATE INDEX market_alerts_monitor_recent ON market_alerts(monitor_id, id);
CREATE INDEX custom_pattern_alerts_pattern_recent ON custom_pattern_alerts(custom_pattern_id, id);

-- The dashboard counts a user's (active) monitors; the existing index
-- starts with `active`, so it would scan every user's active monitors.
CREATE INDEX market_monitors_user_active ON market_monitors(user_id, active);
