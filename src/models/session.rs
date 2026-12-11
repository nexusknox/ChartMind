//! Login sessions stored in SQLite.
//!
//! The browser holds a random token in a cookie; the database holds only
//! the token's SHA-256 hash. Looking a session up means hashing the cookie
//! value and finding the matching row.

use std::time::{SystemTime, UNIX_EPOCH};

use sqlx::SqlitePool;

use crate::auth::{hash_token, new_token};
use crate::models::user::User;

/// How long a login lasts before the user must sign in again.
pub const SESSION_TTL_SECS: i64 = 7 * 24 * 60 * 60;

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

/// Starts a session for `user_id` and returns the token for the cookie.
pub async fn create(db: &SqlitePool, user_id: i64) -> Result<String, sqlx::Error> {
    let token = new_token();
    let now = now();
    sqlx::query(
        "INSERT INTO sessions (token_hash, user_id, created_at, expires_at) VALUES (?, ?, ?, ?)",
    )
    .bind(hash_token(&token))
    .bind(user_id)
    .bind(now)
    .bind(now + SESSION_TTL_SECS)
    .execute(db)
    .await?;
    Ok(token)
}

/// Returns the user owning an unexpired session, if any, with their
/// unread notification count (one indexed lookup, so every page can show
/// it without a second query).
pub async fn find_user(db: &SqlitePool, token: &str) -> Result<Option<User>, sqlx::Error> {
    sqlx::query_as::<_, User>(
        "SELECT users.id, users.email, \
         (SELECT COUNT(*) FROM notifications n \
          WHERE n.user_id = users.id AND n.read_at IS NULL) AS unread_alerts \
         FROM sessions \
         JOIN users ON users.id = sessions.user_id \
         WHERE sessions.token_hash = ? AND sessions.expires_at > ?",
    )
    .bind(hash_token(token))
    .bind(now())
    .fetch_optional(db)
    .await
}

/// Ends a session. Deleting a session that does not exist is not an error.
pub async fn delete(db: &SqlitePool, token: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM sessions WHERE token_hash = ?")
        .bind(hash_token(token))
        .execute(db)
        .await?;
    Ok(())
}

/// Removes expired sessions so the table does not grow forever.
pub async fn delete_expired(db: &SqlitePool) -> Result<u64, sqlx::Error> {
    let result = sqlx::query("DELETE FROM sessions WHERE expires_at <= ?")
        .bind(now())
        .execute(db)
        .await?;
    Ok(result.rows_affected())
}
