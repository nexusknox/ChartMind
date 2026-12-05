//! SQLite connection pool and schema migrations.

use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use sqlx::SqlitePool;
use sqlx::migrate::MigrateError;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("invalid DATABASE_URL: {0}")]
    InvalidUrl(String),
    #[error("failed to create database directory {path:?}: {source}")]
    CreateDir {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("failed to open database: {0}")]
    Connect(sqlx::Error),
    #[error("failed to run database migrations: {0}")]
    Migrate(#[from] MigrateError),
}

/// Opens the SQLite database at `database_url` (creating the file and its
/// directory if needed) and applies pending migrations.
pub async fn connect(database_url: &str) -> Result<SqlitePool, DbError> {
    // SQLx would treat any other scheme as part of a file name, so check
    // the scheme explicitly rather than relying on the parser to reject it.
    if !database_url.starts_with("sqlite:") {
        return Err(DbError::InvalidUrl(
            "expected a sqlite: URL such as sqlite://chartmind.db".into(),
        ));
    }
    let options = SqliteConnectOptions::from_str(database_url)
        .map_err(|err| DbError::InvalidUrl(err.to_string()))?
        .create_if_missing(true)
        .foreign_keys(true)
        // WAL lets pages read while a write is in progress.
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(5));

    // SQLite creates the file but not missing parent directories.
    if let Some(dir) = options
        .get_filename()
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
    {
        tokio::fs::create_dir_all(dir)
            .await
            .map_err(|source| DbError::CreateDir {
                path: dir.to_path_buf(),
                source,
            })?;
    }

    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await
        .map_err(DbError::Connect)?;

    migrate(&pool).await?;
    Ok(pool)
}

/// Applies pending migrations. `sqlx::migrate!` reads `migrations/` at
/// compile time and embeds the SQL in the binary.
pub async fn migrate(pool: &SqlitePool) -> Result<(), MigrateError> {
    sqlx::migrate!("./migrations").run(pool).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("chartmind-db-{}-{name}", std::process::id()))
    }

    fn sqlite_url(path: &std::path::Path) -> String {
        format!("sqlite://{}", path.display())
    }

    #[tokio::test]
    async fn creates_database_directory_and_file() {
        let dir = temp_dir("create");
        let path = dir.join("nested").join("chartmind.db");

        let pool = connect(&sqlite_url(&path)).await.unwrap();
        assert!(path.exists());

        let migrations_table: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = '_sqlx_migrations'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(migrations_table, 1);

        let app_tables: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN ('users', 'sessions')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(app_tables, 2);

        let fk: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(fk, 1);

        pool.close().await;
        let _ = tokio::fs::remove_dir_all(dir).await;
    }

    #[tokio::test]
    async fn reconnecting_is_idempotent() {
        let dir = temp_dir("reopen");
        let url = sqlite_url(&dir.join("chartmind.db"));
        connect(&url).await.unwrap().close().await;
        connect(&url).await.unwrap().close().await;
        let _ = tokio::fs::remove_dir_all(dir).await;
    }

    #[tokio::test]
    async fn rejects_invalid_url() {
        let err = connect("postgres://localhost/chartmind").await.unwrap_err();
        assert!(matches!(err, DbError::InvalidUrl(_)), "{err}");
    }
}
