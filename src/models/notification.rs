//! In-app notifications: the user's alert inbox.
//!
//! Notifications are created by the alert models in the same transaction as
//! the alert they describe ([`insert`]), so an alert never exists without
//! its notification. Every query made for a signed-in user filters on that
//! user's id in SQL; another user's notification is "not found".

use sqlx::{SqliteConnection, SqlitePool};

/// The alert a notification is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A row in `market_alerts` (a monitor's built-in pattern).
    MarketAlert(i64),
    /// A row in `custom_pattern_alerts`.
    CustomAlert(i64),
}

/// Stores a notification for `user_id`. Called inside the transaction that
/// stores the alert.
pub async fn insert(
    conn: &mut SqliteConnection,
    user_id: i64,
    source: Source,
    title: &str,
    body: &str,
) -> Result<(), sqlx::Error> {
    let (market, custom) = match source {
        Source::MarketAlert(id) => (Some(id), None),
        Source::CustomAlert(id) => (None, Some(id)),
    };
    sqlx::query(
        "INSERT INTO notifications (user_id, market_alert_id, custom_alert_id, title, body) \
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(user_id)
    .bind(market)
    .bind(custom)
    .bind(title)
    .bind(body)
    .execute(conn)
    .await?;
    Ok(())
}

/// A notification with what is needed to link to its market and to the
/// monitor or custom pattern that raised it.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Notification {
    pub id: i64,
    pub title: String,
    pub body: String,
    pub created_at: String,
    pub read_at: Option<String>,
    /// Set for market alerts.
    pub monitor_id: Option<i64>,
    /// Set for custom pattern alerts.
    pub custom_pattern_id: Option<i64>,
    pub symbol: String,
    pub interval: String,
}

impl Notification {
    pub fn is_read(&self) -> bool {
        self.read_at.is_some()
    }

    /// The page of the monitor or custom pattern that raised it.
    pub fn source_href(&self) -> String {
        match (self.monitor_id, self.custom_pattern_id) {
            (Some(id), _) => format!("/monitors/{id}"),
            (None, Some(id)) => format!("/custom-patterns/{id}"),
            (None, None) => "/notifications".to_owned(),
        }
    }

    /// What [`Notification::source_href`] opens, for link text.
    pub fn source_label(&self) -> &'static str {
        if self.monitor_id.is_some() {
            "Open monitor"
        } else {
            "Open custom pattern"
        }
    }
}

/// The columns of [`Notification`], joined to the alert it is about. A
/// macro so each query stays one static string (SQLx requires that).
macro_rules! select_notifications {
    () => {
        "SELECT n.id, n.title, n.body, n.created_at, n.read_at, \
         ma.monitor_id, ca.custom_pattern_id, \
         COALESCE(ma.symbol, ca.symbol) AS symbol, \
         COALESCE(ma.interval, ca.interval) AS interval \
         FROM notifications n \
         LEFT JOIN market_alerts ma ON ma.id = n.market_alert_id \
         LEFT JOIN custom_pattern_alerts ca ON ca.id = n.custom_alert_id "
    };
}

/// Which notifications to list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    Unread,
    All,
}

/// A page of a user's notifications, newest first.
pub async fn list_for_user(
    db: &SqlitePool,
    user_id: i64,
    filter: Filter,
    limit: i64,
    offset: i64,
) -> Result<Vec<Notification>, sqlx::Error> {
    // One literal query per filter: written as `read_at IS NULL`, the
    // unread query can use the partial index of unread notifications.
    let sql = match filter {
        Filter::Unread => concat!(
            select_notifications!(),
            "WHERE n.user_id = ? AND n.read_at IS NULL ORDER BY n.id DESC LIMIT ? OFFSET ?"
        ),
        Filter::All => concat!(
            select_notifications!(),
            "WHERE n.user_id = ? ORDER BY n.id DESC LIMIT ? OFFSET ?"
        ),
    };
    sqlx::query_as::<_, Notification>(sql)
        .bind(user_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(db)
        .await
}

/// How many notifications [`list_for_user`] can return in total.
pub async fn count_for_user(
    db: &SqlitePool,
    user_id: i64,
    filter: Filter,
) -> Result<i64, sqlx::Error> {
    let sql = match filter {
        Filter::Unread => {
            "SELECT COUNT(*) FROM notifications WHERE user_id = ? AND read_at IS NULL"
        }
        Filter::All => "SELECT COUNT(*) FROM notifications WHERE user_id = ?",
    };
    sqlx::query_scalar(sql).bind(user_id).fetch_one(db).await
}

pub async fn find_for_user(
    db: &SqlitePool,
    id: i64,
    user_id: i64,
) -> Result<Option<Notification>, sqlx::Error> {
    sqlx::query_as::<_, Notification>(concat!(
        select_notifications!(),
        "WHERE n.id = ? AND n.user_id = ?"
    ))
    .bind(id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// Marks one notification as read. Marking a read notification again keeps
/// its first read time. Returns `false` if it does not belong to the user.
pub async fn mark_read(db: &SqlitePool, id: i64, user_id: i64) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE notifications \
         SET read_at = COALESCE(read_at, strftime('%Y-%m-%dT%H:%M:%SZ', 'now')) \
         WHERE id = ? AND user_id = ?",
    )
    .bind(id)
    .bind(user_id)
    .execute(db)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Marks every unread notification up to `up_to_id` as read, and returns
/// how many changed. The bound stops a notification that arrived after the
/// page was shown from being marked read unseen.
pub async fn mark_all_read(
    db: &SqlitePool,
    user_id: i64,
    up_to_id: i64,
) -> Result<u64, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE notifications SET read_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now') \
         WHERE user_id = ? AND read_at IS NULL AND id <= ?",
    )
    .bind(user_id)
    .bind(up_to_id)
    .execute(db)
    .await?;
    Ok(result.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notification(monitor_id: Option<i64>, custom_pattern_id: Option<i64>) -> Notification {
        Notification {
            id: 1,
            title: String::new(),
            body: String::new(),
            created_at: String::new(),
            read_at: None,
            monitor_id,
            custom_pattern_id,
            symbol: "btcusdt".into(),
            interval: "1h".into(),
        }
    }

    #[test]
    fn links_point_at_the_source() {
        let m = notification(Some(4), None);
        assert_eq!(m.source_href(), "/monitors/4");
        assert_eq!(m.source_label(), "Open monitor");
        let c = notification(None, Some(9));
        assert_eq!(c.source_href(), "/custom-patterns/9");
        assert_eq!(c.source_label(), "Open custom pattern");
        assert!(!c.is_read());
    }
}
