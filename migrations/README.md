# Database migrations

SQL files in this folder are applied in order on startup and embedded into
the binary at compile time by `sqlx::migrate!`.

Name new files `NNNN_description.sql` (for example `0001_users.sql`).
Never edit a migration after it has been committed; add a new one instead.
