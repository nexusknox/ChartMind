//! Custom patterns (a user's combination of predefined conditions on one
//! market) and the alerts they produce.
//!
//! As with monitors, queries made for a signed-in user filter on that
//! user's id in SQL, so another user's pattern is simply "not found". The
//! background evaluator uses [`list_active`], [`record_check`] and
//! [`record_alert`], which are not scoped to a user.

use sqlx::SqlitePool;

use crate::market::{Interval, Symbol, market_label};
use crate::models::notification::{self, Source};
use crate::patterns::conditions::{Combine, Condition, Rule};

/// The most custom patterns one user can keep.
pub const MAX_PER_USER: i64 = 20;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CustomPattern {
    pub id: i64,
    pub user_id: i64,
    pub name: String,
    pub symbol: String,
    pub interval: String,
    /// `all` or `any`; see [`CustomPattern::rule`].
    pub match_mode: String,
    /// Comma-separated condition slugs; see [`CustomPattern::rule`].
    pub conditions: String,
    pub active: bool,
    pub created_at: String,
    pub last_checked_at: Option<String>,
    pub last_candle_time: Option<i64>,
    pub last_error: Option<String>,
}

impl CustomPattern {
    /// The market, or `None` if the row holds an unsupported value (the
    /// table's CHECK constraints make that impossible in practice).
    pub fn market(&self) -> Option<(Symbol, Interval)> {
        Some((
            Symbol::parse(&self.symbol)?,
            Interval::parse(&self.interval)?,
        ))
    }

    /// The stored rule. Unknown condition slugs are skipped; an unknown
    /// match mode reads as `all`, the stricter choice.
    pub fn rule(&self) -> Rule {
        Rule {
            combine: Combine::from_slug(&self.match_mode).unwrap_or(Combine::All),
            conditions: self
                .conditions
                .split(',')
                .filter_map(Condition::from_slug)
                .collect(),
        }
    }
}

/// What a user entered for a custom pattern, already validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Definition {
    pub name: String,
    pub symbol: Symbol,
    pub interval: Interval,
    pub rule: Rule,
}

fn conditions_column(rule: &Rule) -> String {
    rule.conditions
        .iter()
        .map(|c| c.slug())
        .collect::<Vec<_>>()
        .join(",")
}

/// Creates a custom pattern, or returns `None` if the user already has
/// [`MAX_PER_USER`]. The count and insert run in one write transaction so
/// two simultaneous submissions cannot pass the limit together.
pub async fn create(
    db: &SqlitePool,
    user_id: i64,
    def: &Definition,
) -> Result<Option<CustomPattern>, sqlx::Error> {
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM custom_patterns WHERE user_id = ?")
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await?;
    if count >= MAX_PER_USER {
        return Ok(None);
    }
    let created = sqlx::query_as::<_, CustomPattern>(
        "INSERT INTO custom_patterns (user_id, name, symbol, interval, match_mode, conditions) \
         VALUES (?, ?, ?, ?, ?, ?) RETURNING id, user_id, name, symbol, interval, match_mode, \
         conditions, active, created_at, last_checked_at, last_candle_time, last_error",
    )
    .bind(user_id)
    .bind(&def.name)
    .bind(def.symbol.slug())
    .bind(def.interval.as_str())
    .bind(def.rule.combine.slug())
    .bind(conditions_column(&def.rule))
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(created))
}

/// A user's custom patterns with how many alerts each has produced.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CustomPatternSummary {
    #[sqlx(flatten)]
    pub pattern: CustomPattern,
    pub alert_count: i64,
}

pub async fn list_for_user(
    db: &SqlitePool,
    user_id: i64,
) -> Result<Vec<CustomPatternSummary>, sqlx::Error> {
    sqlx::query_as::<_, CustomPatternSummary>(
        "SELECT p.id, p.user_id, p.name, p.symbol, p.interval, p.match_mode, p.conditions, \
         p.active, p.created_at, p.last_checked_at, p.last_candle_time, p.last_error, \
         (SELECT COUNT(*) FROM custom_pattern_alerts a WHERE a.custom_pattern_id = p.id) \
         AS alert_count \
         FROM custom_patterns p WHERE p.user_id = ? ORDER BY p.id",
    )
    .bind(user_id)
    .fetch_all(db)
    .await
}

pub async fn find_for_user(
    db: &SqlitePool,
    id: i64,
    user_id: i64,
) -> Result<Option<CustomPattern>, sqlx::Error> {
    sqlx::query_as::<_, CustomPattern>(
        "SELECT id, user_id, name, symbol, interval, match_mode, conditions, active, \
         created_at, last_checked_at, last_candle_time, last_error \
         FROM custom_patterns WHERE id = ? AND user_id = ?",
    )
    .bind(id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// Replaces a pattern's definition. Clears `last_candle_time` and the last
/// error so the new definition is evaluated on the next closed candle.
/// Returns `false` if the pattern does not belong to the user.
pub async fn update(
    db: &SqlitePool,
    id: i64,
    user_id: i64,
    def: &Definition,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE custom_patterns SET name = ?, symbol = ?, interval = ?, match_mode = ?, \
         conditions = ?, last_candle_time = NULL, last_error = NULL \
         WHERE id = ? AND user_id = ?",
    )
    .bind(&def.name)
    .bind(def.symbol.slug())
    .bind(def.interval.as_str())
    .bind(def.rule.combine.slug())
    .bind(conditions_column(&def.rule))
    .bind(id)
    .bind(user_id)
    .execute(db)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Turns watching on or off. Turning it on clears `last_candle_time`, so
/// candles that closed while paused are not evaluated after the fact.
pub async fn set_active(
    db: &SqlitePool,
    id: i64,
    user_id: i64,
    active: bool,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE custom_patterns \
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

/// Deletes a pattern and (by cascade) its alerts.
pub async fn delete(db: &SqlitePool, id: i64, user_id: i64) -> Result<bool, sqlx::Error> {
    let result = sqlx::query("DELETE FROM custom_patterns WHERE id = ? AND user_id = ?")
        .bind(id)
        .bind(user_id)
        .execute(db)
        .await?;
    Ok(result.rows_affected() == 1)
}

/// Every active custom pattern, for the background evaluator.
pub async fn list_active(db: &SqlitePool) -> Result<Vec<CustomPattern>, sqlx::Error> {
    sqlx::query_as::<_, CustomPattern>(
        "SELECT id, user_id, name, symbol, interval, match_mode, conditions, active, \
         created_at, last_checked_at, last_candle_time, last_error \
         FROM custom_patterns WHERE active = 1 ORDER BY id",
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
        "UPDATE custom_patterns \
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

/// A match about to be stored as an alert.
#[derive(Debug, Clone, PartialEq)]
pub struct NewAlert {
    /// Open time (Unix ms) of the matching candle.
    pub candle_time: i64,
    pub close: f64,
    pub summary: String,
}

/// Stores an alert and notifies the user, in one transaction. Returns
/// `false` if this candle already alerted for the pattern.
pub async fn record_alert(
    db: &SqlitePool,
    pattern: &CustomPattern,
    alert: &NewAlert,
) -> Result<bool, sqlx::Error> {
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    let result = sqlx::query(
        "INSERT INTO custom_pattern_alerts \
         (custom_pattern_id, user_id, symbol, interval, candle_time, close, summary) \
         VALUES (?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT (custom_pattern_id, candle_time) DO NOTHING",
    )
    .bind(pattern.id)
    .bind(pattern.user_id)
    .bind(&pattern.symbol)
    .bind(&pattern.interval)
    .bind(alert.candle_time)
    .bind(alert.close)
    .bind(&alert.summary)
    .execute(&mut *tx)
    .await?;
    let created = result.rows_affected() == 1;
    if created {
        notification::insert(
            &mut tx,
            pattern.user_id,
            Source::CustomAlert(result.last_insert_rowid()),
            &format!(
                "{} matched on {}",
                pattern.name,
                market_label(&pattern.symbol, &pattern.interval)
            ),
            &alert.summary,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(created)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Alert {
    pub id: i64,
    pub custom_pattern_id: i64,
    pub symbol: String,
    pub interval: String,
    pub candle_time: i64,
    pub close: f64,
    pub summary: String,
    pub detected_at: String,
}

/// Deletes alerts detected more than `days` days ago (and, by cascade,
/// their notifications). Returns how many alerts were removed.
pub async fn delete_alerts_older_than(db: &SqlitePool, days: i64) -> Result<u64, sqlx::Error> {
    let result = sqlx::query(
        "DELETE FROM custom_pattern_alerts \
         WHERE detected_at < strftime('%Y-%m-%dT%H:%M:%SZ', 'now', ?)",
    )
    .bind(format!("-{days} days"))
    .execute(db)
    .await?;
    Ok(result.rows_affected())
}

/// A pattern's alerts, newest first.
pub async fn alerts_for_pattern(
    db: &SqlitePool,
    pattern_id: i64,
    user_id: i64,
    limit: i64,
) -> Result<Vec<Alert>, sqlx::Error> {
    sqlx::query_as::<_, Alert>(
        "SELECT id, custom_pattern_id, symbol, interval, candle_time, close, summary, \
         detected_at FROM custom_pattern_alerts \
         WHERE custom_pattern_id = ? AND user_id = ? ORDER BY id DESC LIMIT ?",
    )
    .bind(pattern_id)
    .bind(user_id)
    .bind(limit)
    .fetch_all(db)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rule_is_read_back_from_its_columns() {
        let rule = Rule {
            combine: Combine::Any,
            conditions: vec![
                Condition::BullishEngulfing,
                Condition::ReturnToMovingAverage(50),
            ],
        };
        let column = conditions_column(&rule);
        assert_eq!(column, "bullish-engulfing,return-to-ma-50");
        let pattern = CustomPattern {
            id: 1,
            user_id: 1,
            name: "Dip buy".into(),
            symbol: "ethusdt".into(),
            interval: "4h".into(),
            match_mode: "any".into(),
            conditions: format!("{column},not-a-condition"),
            active: true,
            created_at: String::new(),
            last_checked_at: None,
            last_candle_time: None,
            last_error: None,
        };
        assert_eq!(pattern.rule(), rule);
        assert_eq!(pattern.market(), Some((Symbol::EthUsdt, Interval::H4)));
    }
}
