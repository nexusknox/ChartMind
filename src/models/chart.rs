//! Uploaded charts and their stored analyses.
//!
//! Every query that loads a chart takes the requesting user's id and filters
//! on it in SQL, so a chart belonging to someone else is simply "not found".

use sqlx::SqlitePool;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Chart {
    pub id: i64,
    pub user_id: i64,
    pub stored_name: String,
    pub original_name: String,
    pub content_type: String,
    pub size_bytes: i64,
    pub created_at: String,
}

/// A row in the list of a user's charts.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ChartSummary {
    pub id: i64,
    pub original_name: String,
    pub created_at: String,
    /// `completed`, `failed`, or `None` when no analysis has run yet.
    pub status: Option<String>,
    /// Messages in the chart's conversation (questions and answers).
    pub message_count: i64,
}

/// New chart metadata; the file must already be stored.
pub struct NewChart<'a> {
    pub user_id: i64,
    pub stored_name: &'a str,
    pub original_name: &'a str,
    pub content_type: &'a str,
    pub size_bytes: i64,
}

pub async fn create(db: &SqlitePool, chart: &NewChart<'_>) -> Result<Chart, sqlx::Error> {
    sqlx::query_as::<_, Chart>(
        "INSERT INTO charts (user_id, stored_name, original_name, content_type, size_bytes) \
         VALUES (?, ?, ?, ?, ?) \
         RETURNING id, user_id, stored_name, original_name, content_type, size_bytes, created_at",
    )
    .bind(chart.user_id)
    .bind(chart.stored_name)
    .bind(chart.original_name)
    .bind(chart.content_type)
    .bind(chart.size_bytes)
    .fetch_one(db)
    .await
}

/// Loads a chart only if it belongs to `user_id`.
pub async fn find_for_user(
    db: &SqlitePool,
    id: i64,
    user_id: i64,
) -> Result<Option<Chart>, sqlx::Error> {
    sqlx::query_as::<_, Chart>(
        "SELECT id, user_id, stored_name, original_name, content_type, size_bytes, created_at \
         FROM charts WHERE id = ? AND user_id = ?",
    )
    .bind(id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// The user's charts, newest first.
pub async fn list_for_user(
    db: &SqlitePool,
    user_id: i64,
) -> Result<Vec<ChartSummary>, sqlx::Error> {
    sqlx::query_as::<_, ChartSummary>(
        "SELECT charts.id, charts.original_name, charts.created_at, chart_analyses.status, \
         (SELECT COUNT(*) FROM chart_messages m \
          JOIN chart_conversations c ON c.id = m.conversation_id \
          WHERE c.chart_id = charts.id) AS message_count \
         FROM charts LEFT JOIN chart_analyses ON chart_analyses.chart_id = charts.id \
         WHERE charts.user_id = ? ORDER BY charts.id DESC",
    )
    .bind(user_id)
    .fetch_all(db)
    .await
}

/// The stored analysis of a chart.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AnalysisRecord {
    pub status: String,
    pub model: String,
    pub result_json: Option<String>,
    pub error: Option<String>,
    pub updated_at: String,
}

/// Loads the analysis of a chart. Callers must already have checked that
/// the chart belongs to the user (see [`find_for_user`]).
pub async fn find_analysis(
    db: &SqlitePool,
    chart_id: i64,
) -> Result<Option<AnalysisRecord>, sqlx::Error> {
    sqlx::query_as::<_, AnalysisRecord>(
        "SELECT status, model, result_json, error, updated_at \
         FROM chart_analyses WHERE chart_id = ?",
    )
    .bind(chart_id)
    .fetch_optional(db)
    .await
}

/// Stores a validated analysis, replacing any earlier attempt.
pub async fn save_analysis(
    db: &SqlitePool,
    chart_id: i64,
    model: &str,
    result_json: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO chart_analyses (chart_id, status, model, result_json, error) \
         VALUES (?, 'completed', ?, ?, NULL) \
         ON CONFLICT(chart_id) DO UPDATE SET status = 'completed', model = excluded.model, \
         result_json = excluded.result_json, error = NULL, \
         updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')",
    )
    .bind(chart_id)
    .bind(model)
    .bind(result_json)
    .execute(db)
    .await?;
    Ok(())
}

/// Records a failed analysis attempt with a message safe to show the user.
/// A failure never replaces an earlier successful analysis.
pub async fn save_analysis_failure(
    db: &SqlitePool,
    chart_id: i64,
    model: &str,
    error: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO chart_analyses (chart_id, status, model, result_json, error) \
         VALUES (?, 'failed', ?, NULL, ?) \
         ON CONFLICT(chart_id) DO UPDATE SET model = excluded.model, error = excluded.error, \
         updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now') \
         WHERE chart_analyses.status = 'failed'",
    )
    .bind(chart_id)
    .bind(model)
    .bind(error)
    .execute(db)
    .await?;
    Ok(())
}
