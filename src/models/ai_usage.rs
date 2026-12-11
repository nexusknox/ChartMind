//! Per-user limit on OpenAI requests. Every chart analysis and chart
//! question is a paid API call, so each user may start at most
//! `AI_DAILY_LIMIT` of them in any 24 hours.

use std::time::{SystemTime, UNIX_EPOCH};

use sqlx::SqlitePool;

/// The window the limit applies to.
pub const WINDOW_SECS: i64 = 24 * 60 * 60;

/// What an OpenAI request is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Analysis,
    Question,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Analysis => "analysis",
            Kind::Question => "question",
        }
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Records a request about to be made, unless the user has already made
/// `limit` in the last 24 hours. Returns whether the request may go ahead.
/// Counting and recording happen in one write transaction, so parallel
/// requests cannot pass the limit together.
pub async fn try_reserve(
    db: &SqlitePool,
    user_id: i64,
    kind: Kind,
    limit: u32,
) -> Result<bool, sqlx::Error> {
    let now = now();
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    let used: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM ai_requests WHERE user_id = ? AND created_at > ?")
            .bind(user_id)
            .bind(now - WINDOW_SECS)
            .fetch_one(&mut *tx)
            .await?;
    if used >= i64::from(limit) {
        return Ok(false);
    }
    sqlx::query("INSERT INTO ai_requests (user_id, kind, created_at) VALUES (?, ?, ?)")
        .bind(user_id)
        .bind(kind.as_str())
        .bind(now)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}

/// Deletes records too old to count, returning how many were removed.
pub async fn delete_expired(db: &SqlitePool) -> Result<u64, sqlx::Error> {
    let result = sqlx::query("DELETE FROM ai_requests WHERE created_at <= ?")
        .bind(now() - WINDOW_SECS)
        .execute(db)
        .await?;
    Ok(result.rows_affected())
}
