//! Market monitors and the alerts they produce.
//!
//! Queries made for a signed-in user take that user's id and filter on it
//! in SQL, so another user's monitor or alert is simply "not found". The
//! background evaluator uses [`list_active`] and [`record_check`], which
//! are not scoped to a user.

use sqlx::SqlitePool;

use crate::market::{Interval, Symbol, market_label};
use crate::models::notification::{self, Source};
use crate::patterns::PatternKind;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Monitor {
    pub id: i64,
    pub user_id: i64,
    pub symbol: String,
    pub interval: String,
    /// Comma-separated pattern slugs; see [`Monitor::pattern_kinds`].
    pub patterns: String,
    pub active: bool,
    pub created_at: String,
    pub last_checked_at: Option<String>,
    pub last_candle_time: Option<i64>,
    pub last_error: Option<String>,
}

impl Monitor {
    /// The market, or `None` if the row holds an unsupported value (the
    /// table's CHECK constraints make that impossible in practice).
    pub fn market(&self) -> Option<(Symbol, Interval)> {
        Some((
            Symbol::parse(&self.symbol)?,
            Interval::parse(&self.interval)?,
        ))
    }

    /// The monitored patterns, in the engine's order. Unknown slugs are
    /// skipped.
    pub fn pattern_kinds(&self) -> Vec<PatternKind> {
        let slugs: Vec<&str> = self.patterns.split(',').collect();
        PatternKind::ALL
            .into_iter()
            .filter(|k| slugs.contains(&k.slug()))
            .collect()
    }
}

/// Stores a set of patterns as the comma-separated column value.
pub fn patterns_column(kinds: &[PatternKind]) -> String {
    PatternKind::ALL
        .into_iter()
        .filter(|k| kinds.contains(k))
        .map(PatternKind::slug)
        .collect::<Vec<_>>()
        .join(",")
}

/// Creates a monitor, or returns `None` if the user already monitors this
/// pair and timeframe (one monitor per market keeps alerts in one place;
/// with 3 pairs and 6 timeframes that also caps each user at 18).
pub async fn create(
    db: &SqlitePool,
    user_id: i64,
    symbol: Symbol,
    interval: Interval,
    kinds: &[PatternKind],
) -> Result<Option<Monitor>, sqlx::Error> {
    sqlx::query_as::<_, Monitor>(
        "INSERT INTO market_monitors (user_id, symbol, interval, patterns) VALUES (?, ?, ?, ?)          ON CONFLICT (user_id, symbol, interval) DO NOTHING          RETURNING id, user_id, symbol, interval, patterns, active, created_at,          last_checked_at, last_candle_time, last_error",
    )
    .bind(user_id)
    .bind(symbol.slug())
    .bind(interval.as_str())
    .bind(patterns_column(kinds))
    .fetch_optional(db)
    .await
}

/// A user's monitors with how many alerts each has produced.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct MonitorSummary {
    #[sqlx(flatten)]
    pub monitor: Monitor,
    pub alert_count: i64,
}

pub async fn list_for_user(
    db: &SqlitePool,
    user_id: i64,
) -> Result<Vec<MonitorSummary>, sqlx::Error> {
    sqlx::query_as::<_, MonitorSummary>(
        "SELECT m.id, m.user_id, m.symbol, m.interval, m.patterns, m.active, m.created_at, \
         m.last_checked_at, m.last_candle_time, m.last_error, \
         (SELECT COUNT(*) FROM market_alerts a WHERE a.monitor_id = m.id) AS alert_count \
         FROM market_monitors m WHERE m.user_id = ? ORDER BY m.id",
    )
    .bind(user_id)
    .fetch_all(db)
    .await
}

pub async fn find_for_user(
    db: &SqlitePool,
    id: i64,
    user_id: i64,
) -> Result<Option<Monitor>, sqlx::Error> {
    sqlx::query_as::<_, Monitor>(
        "SELECT id, user_id, symbol, interval, patterns, active, created_at, \
         last_checked_at, last_candle_time, last_error \
         FROM market_monitors WHERE id = ? AND user_id = ?",
    )
    .bind(id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// Turns monitoring on or off. Turning it on (or changing the patterns)
/// clears `last_candle_time` so the next evaluation runs straight away.
/// Returns `false` if the monitor does not belong to the user.
pub async fn set_active(
    db: &SqlitePool,
    id: i64,
    user_id: i64,
    active: bool,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE market_monitors \
         SET active = ?, last_candle_time = CASE WHEN ? THEN NULL ELSE last_candle_time END \
         WHERE id = ? AND user_id = ?",
    )
    .bind(active)
    .bind(active)
    .bind(id)
    .bind(user_id)
    .execute(db)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub async fn update_patterns(
    db: &SqlitePool,
    id: i64,
    user_id: i64,
    kinds: &[PatternKind],
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE market_monitors SET patterns = ?, last_candle_time = NULL \
         WHERE id = ? AND user_id = ?",
    )
    .bind(patterns_column(kinds))
    .bind(id)
    .bind(user_id)
    .execute(db)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Deletes a monitor and (by cascade) its alerts.
pub async fn delete(db: &SqlitePool, id: i64, user_id: i64) -> Result<bool, sqlx::Error> {
    let result = sqlx::query("DELETE FROM market_monitors WHERE id = ? AND user_id = ?")
        .bind(id)
        .bind(user_id)
        .execute(db)
        .await?;
    Ok(result.rows_affected() == 1)
}

/// Every active monitor, for the background evaluator.
pub async fn list_active(db: &SqlitePool) -> Result<Vec<Monitor>, sqlx::Error> {
    sqlx::query_as::<_, Monitor>(
        "SELECT id, user_id, symbol, interval, patterns, active, created_at, \
         last_checked_at, last_candle_time, last_error \
         FROM market_monitors WHERE active = 1 ORDER BY id",
    )
    .fetch_all(db)
    .await
}

/// Records an evaluation: when it ran, the newest candle it covered (kept
/// unchanged when `None`) and the error, if it failed.
pub async fn record_check(
    db: &SqlitePool,
    id: i64,
    last_candle_time: Option<i64>,
    error: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE market_monitors \
         SET last_checked_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now'), \
         last_candle_time = COALESCE(?, last_candle_time), last_error = ? \
         WHERE id = ?",
    )
    .bind(last_candle_time)
    .bind(error)
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// A detection about to be stored as an alert. Times are Unix ms.
#[derive(Debug, Clone, PartialEq)]
pub struct NewAlert {
    pub pattern: PatternKind,
    pub confirmed: bool,
    pub score: u8,
    /// Open time of the pattern's first swing point: identifies the
    /// occurrence.
    pub occurrence_time: i64,
    pub start_time: i64,
    pub end_time: i64,
    pub breakout_time: Option<i64>,
    pub breakout_price: Option<f64>,
    pub summary: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Alert {
    pub id: i64,
    pub monitor_id: i64,
    pub symbol: String,
    pub interval: String,
    pub pattern: String,
    pub status: String,
    pub score: i64,
    pub start_time: i64,
    pub end_time: i64,
    pub breakout_time: Option<i64>,
    pub breakout_price: Option<f64>,
    pub summary: String,
    pub detected_at: String,
    pub confirmed_at: Option<String>,
}

/// What [`record_alert`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recorded {
    /// A new alert was stored.
    Created,
    /// An alert stored while the pattern was developing is now confirmed.
    Confirmed,
    /// This occurrence was already stored; nothing changed.
    Duplicate,
}

/// Whether two time ranges share more than half of the shorter one. The
/// engine uses the same rule to merge overlapping detections; here it
/// recognises an occurrence whose first swing point moved slightly as the
/// pattern developed (a triangle redrawn wider, for example).
fn same_occurrence(a: (i64, i64), b: (i64, i64)) -> bool {
    let shared = a.1.min(b.1) - a.0.max(b.0);
    let shorter = (a.1 - a.0).min(b.1 - b.0).max(1);
    shared * 2 > shorter
}

/// Notification title for an alert, e.g. `Double top confirmed on
/// BTC/USDT · 1 hour`.
fn notification_title(monitor: &Monitor, alert: &NewAlert) -> String {
    format!(
        "{} {} on {}",
        alert.pattern.name(),
        if alert.confirmed {
            "confirmed"
        } else {
            "developing"
        },
        market_label(&monitor.symbol, &monitor.interval)
    )
}

/// Stores a detection unless the same occurrence is already stored. A
/// developing alert is upgraded when its pattern confirms, so users see
/// one alert per occurrence rather than one per evaluation. A new alert
/// and a confirmation each notify the user, in the same transaction.
pub async fn record_alert(
    db: &SqlitePool,
    monitor: &Monitor,
    alert: &NewAlert,
) -> Result<Recorded, sqlx::Error> {
    // IMMEDIATE takes the write lock up front. A deferred transaction that
    // reads and then writes can fail with "database is locked" when another
    // monitor's alert is being written at the same time.
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    let existing: Vec<(i64, String, i64, i64, i64)> = sqlx::query_as(
        "SELECT id, status, occurrence_time, start_time, end_time FROM market_alerts \
         WHERE monitor_id = ? AND pattern = ? AND start_time <= ? AND end_time >= ? \
         ORDER BY id DESC LIMIT 20",
    )
    .bind(monitor.id)
    .bind(alert.pattern.slug())
    .bind(alert.end_time)
    .bind(alert.start_time)
    .fetch_all(&mut *tx)
    .await?;
    let matching = existing.into_iter().find(|(_, _, occurrence, start, end)| {
        *occurrence == alert.occurrence_time
            || same_occurrence((*start, *end), (alert.start_time, alert.end_time))
    });

    let outcome = match matching {
        Some((id, status, ..)) if status == "developing" && alert.confirmed => {
            sqlx::query(
                "UPDATE market_alerts SET status = 'confirmed', score = ?, end_time = ?, \
                 breakout_time = ?, breakout_price = ?, summary = ?, \
                 confirmed_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now') WHERE id = ?",
            )
            .bind(i64::from(alert.score))
            .bind(alert.end_time)
            .bind(alert.breakout_time)
            .bind(alert.breakout_price)
            .bind(&alert.summary)
            .bind(id)
            .execute(&mut *tx)
            .await?;
            notification::insert(
                &mut tx,
                monitor.user_id,
                Source::MarketAlert(id),
                &notification_title(monitor, alert),
                &alert.summary,
            )
            .await?;
            Recorded::Confirmed
        }
        Some(_) => Recorded::Duplicate,
        None => {
            let result = sqlx::query(
                "INSERT INTO market_alerts (monitor_id, user_id, symbol, interval, pattern, \
                 occurrence_time, status, score, start_time, end_time, breakout_time, \
                 breakout_price, summary, confirmed_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, \
                 CASE WHEN ? THEN strftime('%Y-%m-%dT%H:%M:%SZ', 'now') END) \
                 ON CONFLICT (monitor_id, pattern, occurrence_time) DO NOTHING",
            )
            .bind(monitor.id)
            .bind(monitor.user_id)
            .bind(&monitor.symbol)
            .bind(&monitor.interval)
            .bind(alert.pattern.slug())
            .bind(alert.occurrence_time)
            .bind(if alert.confirmed {
                "confirmed"
            } else {
                "developing"
            })
            .bind(i64::from(alert.score))
            .bind(alert.start_time)
            .bind(alert.end_time)
            .bind(alert.breakout_time)
            .bind(alert.breakout_price)
            .bind(&alert.summary)
            .bind(alert.confirmed)
            .execute(&mut *tx)
            .await?;
            if result.rows_affected() == 1 {
                notification::insert(
                    &mut tx,
                    monitor.user_id,
                    Source::MarketAlert(result.last_insert_rowid()),
                    &notification_title(monitor, alert),
                    &alert.summary,
                )
                .await?;
                Recorded::Created
            } else {
                Recorded::Duplicate
            }
        }
    };
    tx.commit().await?;
    Ok(outcome)
}

/// Deletes alerts detected more than `days` days ago (and, by cascade,
/// their notifications). Returns how many alerts were removed.
pub async fn delete_alerts_older_than(db: &SqlitePool, days: i64) -> Result<u64, sqlx::Error> {
    let result = sqlx::query(
        "DELETE FROM market_alerts \
         WHERE detected_at < strftime('%Y-%m-%dT%H:%M:%SZ', 'now', ?)",
    )
    .bind(format!("-{days} days"))
    .execute(db)
    .await?;
    Ok(result.rows_affected())
}

/// A monitor's alerts, newest first.
pub async fn alerts_for_monitor(
    db: &SqlitePool,
    monitor_id: i64,
    user_id: i64,
    limit: i64,
) -> Result<Vec<Alert>, sqlx::Error> {
    sqlx::query_as::<_, Alert>(
        "SELECT id, monitor_id, symbol, interval, pattern, status, score, start_time, end_time, \
         breakout_time, breakout_price, summary, detected_at, confirmed_at \
         FROM market_alerts WHERE monitor_id = ? AND user_id = ? ORDER BY id DESC LIMIT ?",
    )
    .bind(monitor_id)
    .bind(user_id)
    .bind(limit)
    .fetch_all(db)
    .await
}

/// A user's most recent alerts across all monitors, newest first.
pub async fn recent_alerts_for_user(
    db: &SqlitePool,
    user_id: i64,
    limit: i64,
) -> Result<Vec<Alert>, sqlx::Error> {
    sqlx::query_as::<_, Alert>(
        "SELECT id, monitor_id, symbol, interval, pattern, status, score, start_time, end_time, \
         breakout_time, breakout_price, summary, detected_at, confirmed_at \
         FROM market_alerts WHERE user_id = ? ORDER BY id DESC LIMIT ?",
    )
    .bind(user_id)
    .bind(limit)
    .fetch_all(db)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_column_is_ordered_and_parsed_back() {
        let kinds = [PatternKind::BearishFlag, PatternKind::DoubleTop];
        let column = patterns_column(&kinds);
        assert_eq!(column, "double-top,bearish-flag");
        let monitor = Monitor {
            id: 1,
            user_id: 1,
            symbol: "btcusdt".into(),
            interval: "1h".into(),
            patterns: format!("{column},not-a-pattern"),
            active: true,
            created_at: String::new(),
            last_checked_at: None,
            last_candle_time: None,
            last_error: None,
        };
        assert_eq!(
            monitor.pattern_kinds(),
            vec![PatternKind::DoubleTop, PatternKind::BearishFlag]
        );
        assert_eq!(monitor.market(), Some((Symbol::BtcUsdt, Interval::H1)));
    }

    #[test]
    fn occurrences_overlap_by_more_than_half() {
        assert!(same_occurrence((0, 100), (10, 110)));
        assert!(same_occurrence((0, 100), (40, 90)));
        assert!(!same_occurrence((0, 100), (60, 200)));
        assert!(!same_occurrence((0, 100), (200, 300)));
    }
}
