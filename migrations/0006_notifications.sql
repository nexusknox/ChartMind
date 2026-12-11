-- In-app notifications: one row per thing a user should hear about. A new
-- market alert or custom pattern alert creates one, and so does a developing
-- pattern that later confirms. Each row points at exactly one alert; the
-- alert (and through it the monitor or custom pattern) gives the market and
-- the page to open. Deleting the alert deletes its notifications.
--
-- `title` and `body` are written when the notification is created, so they
-- describe the alert as it was then, like a message in an inbox.
-- `read_at` is NULL until the user marks the notification as read.
CREATE TABLE notifications (
    id              INTEGER PRIMARY KEY,
    user_id         INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    market_alert_id INTEGER REFERENCES market_alerts(id) ON DELETE CASCADE,
    custom_alert_id INTEGER REFERENCES custom_pattern_alerts(id) ON DELETE CASCADE,
    title           TEXT    NOT NULL,
    body            TEXT    NOT NULL,
    created_at      TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    read_at         TEXT,
    CHECK ((market_alert_id IS NULL) <> (custom_alert_id IS NULL))
);

-- The inbox lists a user's notifications newest first, all or unread only,
-- and every page shows the unread count.
CREATE INDEX notifications_user ON notifications(user_id, id);
CREATE INDEX notifications_unread ON notifications(user_id, id) WHERE read_at IS NULL;
-- Cascading deletes from the alert tables look notifications up by alert.
CREATE INDEX notifications_market_alert ON notifications(market_alert_id);
CREATE INDEX notifications_custom_alert ON notifications(custom_alert_id);
