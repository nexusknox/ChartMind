//! User accounts.

use sqlx::SqlitePool;

pub const MIN_PASSWORD_LEN: usize = 8;
pub const MAX_PASSWORD_LEN: usize = 128;
const MAX_EMAIL_LEN: usize = 254;

/// A signed-in user, as handlers see it. The password hash is deliberately
/// not part of this type so it cannot end up in a template or log line.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct User {
    pub id: i64,
    pub email: String,
    /// Unread notifications when the user was loaded for this request
    /// (shown in the page header). Zero where it is not loaded.
    #[sqlx(default)]
    pub unread_alerts: i64,
}

/// Trims and lowercases an email address, then checks it looks usable.
/// This is a sanity check, not full RFC 5322 validation.
pub fn normalize_email(raw: &str) -> Result<String, &'static str> {
    let email = raw.trim().to_lowercase();
    if email.is_empty() {
        return Err("Enter your email address.");
    }
    if email.len() > MAX_EMAIL_LEN {
        return Err("That email address is too long.");
    }
    let valid = match email.split_once('@') {
        Some((local, domain)) => {
            !local.is_empty()
                && !domain.contains('@')
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
                && !email.chars().any(|c| c.is_whitespace() || c.is_control())
        }
        None => false,
    };
    if valid {
        Ok(email)
    } else {
        Err("Enter a valid email address, like name@example.com.")
    }
}

/// Checks a new password's length. Length is counted in characters so
/// non-ASCII passwords are not penalised.
pub fn validate_password(password: &str) -> Result<(), &'static str> {
    let len = password.chars().count();
    if len < MIN_PASSWORD_LEN {
        Err("Password must be at least 8 characters.")
    } else if len > MAX_PASSWORD_LEN {
        Err("Password must be at most 128 characters.")
    } else {
        Ok(())
    }
}

/// Outcome of trying to create an account.
#[derive(Debug)]
pub enum CreateError {
    EmailTaken,
    Database(sqlx::Error),
}

/// Inserts a user. `email` must already be normalized and `password_hash`
/// must be an Argon2 PHC string.
pub async fn create(
    db: &SqlitePool,
    email: &str,
    password_hash: &str,
) -> Result<User, CreateError> {
    sqlx::query_as::<_, User>(
        "INSERT INTO users (email, password_hash) VALUES (?, ?) RETURNING id, email",
    )
    .bind(email)
    .bind(password_hash)
    .fetch_one(db)
    .await
    .map_err(|err| match &err {
        sqlx::Error::Database(db_err) if db_err.is_unique_violation() => CreateError::EmailTaken,
        _ => CreateError::Database(err),
    })
}

/// Looks up a user and their password hash for a login attempt.
pub async fn find_credentials(
    db: &SqlitePool,
    email: &str,
) -> Result<Option<(User, String)>, sqlx::Error> {
    let row: Option<(i64, String, String)> =
        sqlx::query_as("SELECT id, email, password_hash FROM users WHERE email = ?")
            .bind(email)
            .fetch_optional(db)
            .await?;
    Ok(row.map(|(id, email, hash)| {
        (
            User {
                id,
                email,
                unread_alerts: 0,
            },
            hash,
        )
    }))
}

/// Counts shown on a user's dashboard.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, sqlx::FromRow)]
pub struct Activity {
    pub charts: i64,
    pub monitors: i64,
    pub active_monitors: i64,
    pub custom_patterns: i64,
    pub active_custom_patterns: i64,
}

/// What the user has set up, in one query (each count uses the table's
/// per-user index).
pub async fn activity(db: &SqlitePool, user_id: i64) -> Result<Activity, sqlx::Error> {
    sqlx::query_as::<_, Activity>(
        "SELECT \
         (SELECT COUNT(*) FROM charts WHERE user_id = ?1) AS charts, \
         (SELECT COUNT(*) FROM market_monitors WHERE user_id = ?1) AS monitors, \
         (SELECT COUNT(*) FROM market_monitors WHERE user_id = ?1 AND active = 1) \
           AS active_monitors, \
         (SELECT COUNT(*) FROM custom_patterns WHERE user_id = ?1) AS custom_patterns, \
         (SELECT COUNT(*) FROM custom_patterns WHERE user_id = ?1 AND active = 1) \
           AS active_custom_patterns",
    )
    .bind(user_id)
    .fetch_one(db)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_email() {
        assert_eq!(
            normalize_email("  Trader@Example.COM ").unwrap(),
            "trader@example.com"
        );
    }

    #[test]
    fn rejects_bad_emails() {
        for bad in [
            "",
            "   ",
            "no-at-sign",
            "@example.com",
            "a@b",
            "a@@example.com",
            "a@.example.com",
            "a@example.com.",
            "a b@example.com",
        ] {
            assert!(normalize_email(bad).is_err(), "accepted {bad:?}");
        }
        assert!(normalize_email(&format!("{}@example.com", "a".repeat(250))).is_err());
    }

    #[test]
    fn password_length_rules() {
        assert!(validate_password("short").is_err());
        assert!(validate_password("exactly8").is_ok());
        assert!(validate_password("ééééééé").is_err()); // 7 characters
        assert!(validate_password(&"x".repeat(128)).is_ok());
        assert!(validate_password(&"x".repeat(129)).is_err());
    }
}
