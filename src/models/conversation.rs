//! Follow-up conversations about a chart and their messages.
//!
//! Each chart has at most one conversation, created when the first question
//! is answered. Every query takes the requesting user's id and filters on
//! it in SQL, so another user's conversation is simply "not found".

use sqlx::SqlitePool;

/// Who wrote a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::User => "user",
            Role::Assistant => "assistant",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "user" => Some(Role::User),
            "assistant" => Some(Role::Assistant),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct MessageRow {
    id: i64,
    role: String,
    content: String,
    created_at: String,
}

/// A stored message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub id: i64,
    pub role: Role,
    pub content: String,
    pub created_at: String,
}

/// All messages about `chart_id`, oldest first, if the chart's conversation
/// belongs to `user_id`. A chart without a conversation has no messages.
pub async fn messages_for_chart(
    db: &SqlitePool,
    chart_id: i64,
    user_id: i64,
) -> Result<Vec<ChatMessage>, sqlx::Error> {
    let rows = sqlx::query_as::<_, MessageRow>(
        "SELECT m.id, m.role, m.content, m.created_at \
         FROM chart_messages m \
         JOIN chart_conversations c ON c.id = m.conversation_id \
         WHERE c.chart_id = ? AND c.user_id = ? \
         ORDER BY m.id",
    )
    .bind(chart_id)
    .bind(user_id)
    .fetch_all(db)
    .await?;

    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let role = Role::parse(&row.role)?;
            Some(ChatMessage {
                id: row.id,
                role,
                content: row.content,
                created_at: row.created_at,
            })
        })
        .collect())
}

/// Stores a question and its answer together, creating the chart's
/// conversation if needed. Both messages are written in one transaction so
/// a conversation never holds a question without its answer.
///
/// The caller must already have checked that the chart belongs to
/// `user_id`.
pub async fn add_exchange(
    db: &SqlitePool,
    user_id: i64,
    chart_id: i64,
    question: &str,
    answer: &str,
) -> Result<(), sqlx::Error> {
    let mut tx = db.begin().await?;

    // Create the conversation, or touch it if it exists. The user_id check
    // in the update keeps another user's conversation out of reach even if
    // a caller forgot the ownership check.
    let conversation_id: i64 = sqlx::query_scalar(
        "INSERT INTO chart_conversations (user_id, chart_id) VALUES (?, ?) \
         ON CONFLICT(chart_id) DO UPDATE SET \
         updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now') \
         WHERE chart_conversations.user_id = excluded.user_id \
         RETURNING id",
    )
    .bind(user_id)
    .bind(chart_id)
    .fetch_one(&mut *tx)
    .await?;

    for (role, content) in [(Role::User, question), (Role::Assistant, answer)] {
        sqlx::query("INSERT INTO chart_messages (conversation_id, role, content) VALUES (?, ?, ?)")
            .bind(conversation_id)
            .bind(role.as_str())
            .bind(content)
            .execute(&mut *tx)
            .await?;
    }

    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    async fn test_db(name: &str) -> (SqlitePool, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "chartmind-conversation-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let pool = db::connect(&format!("sqlite://{}", dir.join("t.db").display()))
            .await
            .unwrap();
        for (id, email) in [(1, "a@example.com"), (2, "b@example.com")] {
            sqlx::query("INSERT INTO users (id, email, password_hash) VALUES (?, ?, 'x')")
                .bind(id)
                .bind(email)
                .execute(&pool)
                .await
                .unwrap();
        }
        sqlx::query(
            "INSERT INTO charts (id, user_id, stored_name, original_name, content_type, size_bytes) \
             VALUES (10, 1, 'a.png', 'a.png', 'image/png', 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        (pool, dir)
    }

    #[tokio::test]
    async fn stores_exchanges_in_order_for_the_owner_only() {
        let (pool, dir) = test_db("order").await;
        add_exchange(&pool, 1, 10, "first?", "one").await.unwrap();
        add_exchange(&pool, 1, 10, "second?", "two").await.unwrap();

        let messages = messages_for_chart(&pool, 10, 1).await.unwrap();
        let summary: Vec<_> = messages
            .iter()
            .map(|m| (m.role, m.content.as_str()))
            .collect();
        assert_eq!(
            summary,
            [
                (Role::User, "first?"),
                (Role::Assistant, "one"),
                (Role::User, "second?"),
                (Role::Assistant, "two"),
            ]
        );
        assert!(messages_for_chart(&pool, 10, 2).await.unwrap().is_empty());

        let conversations: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chart_conversations")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(conversations, 1);

        pool.close().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn another_user_cannot_write_into_a_conversation() {
        let (pool, dir) = test_db("owner").await;
        add_exchange(&pool, 1, 10, "mine?", "yes").await.unwrap();
        // The conflicting row belongs to user 1, so no id is returned.
        assert!(add_exchange(&pool, 2, 10, "theirs?", "no").await.is_err());
        assert_eq!(messages_for_chart(&pool, 10, 1).await.unwrap().len(), 2);
        pool.close().await;
        let _ = std::fs::remove_dir_all(dir);
    }
}
