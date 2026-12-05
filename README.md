# ChartMind

ChartMind is an AI-assisted technical analysis platform. It explains chart
screenshots, detects patterns in market data and lets you monitor markets for
setups you define.

ChartMind is a learning and analysis tool. It does not give financial advice
and never places trades.

> **Status:** early development. The web foundation and user accounts
> (registration, login, logout and a protected dashboard) are in place;
> analysis features are added in later stages.

## Requirements

- [Rust](https://rustup.rs/) (stable, edition 2024 — Rust 1.85 or newer)
- A C compiler for the bundled SQLite library
  (Visual Studio Build Tools on Windows, `build-essential` on Debian/Ubuntu)

No separate SQLite installation is needed; it is compiled into the binary.

## Configuration

All configuration is read from environment variables, usually via a `.env`
file in the project root. Start from the example:

```sh
cp .env.example .env
```

| Variable             | Required | Default                              | Purpose                                    |
|----------------------|----------|--------------------------------------|--------------------------------------------|
| `APP_ENV`            | no       | `development`                        | `development` or `production`              |
| `APP_HOST`           | yes      |                                      | Address to listen on, e.g. `127.0.0.1`     |
| `APP_PORT`           | yes      |                                      | Port to listen on, e.g. `3000`             |
| `DATABASE_URL`       | yes      |                                      | SQLite URL, e.g. `sqlite://chartmind.db`   |
| `OPENAI_API_KEY`     | later    |                                      | Needed once AI chart analysis is available |
| `OPENAI_MODEL`       | no       | `gpt-4.1-mini`                       | Vision-capable OpenAI model                |
| `BINANCE_REST_URL`   | no       | `https://api.binance.com`            | Binance public REST API                    |
| `BINANCE_WS_URL`     | no       | `wss://stream.binance.com:9443/ws`   | Binance public WebSocket API               |
| `MAX_UPLOAD_SIZE_MB` | no       | `10`                                 | Chart upload limit (1–50)                  |
| `RUST_LOG`           | no       | `info`                               | Log level filter                           |

The application checks the configuration on startup and lists every problem
it finds before exiting. `.env` is ignored by git — never commit API keys.

An OpenAI API key can be created at <https://platform.openai.com/api-keys>.
API usage is billed separately from ChatGPT subscriptions. Binance public
market data does not need an API key.

## Running locally

```sh
cargo run
```

Then open <http://127.0.0.1:3000>. The SQLite database file is created and
migrated automatically on first start. Stop the server with Ctrl+C; it
finishes in-flight requests before exiting.

Run from the project root so the `static/` directory (CSS and JavaScript) is
found.

`GET /health` returns `ok` when the server and database are working.

## Accounts and security

Create an account at `/register`, then log in at `/login`. The dashboard at
`/dashboard` is only available to signed-in users; everyone else is sent to
the login page.

- Passwords (8–128 characters) are hashed with Argon2id and never logged.
- Emails are stored lowercased, so `Me@Example.com` and `me@example.com` are
  the same account.
- A login creates a random session token kept in an HttpOnly, SameSite=Lax
  cookie. The database stores only its SHA-256 hash. Sessions last 7 days,
  and logging out deletes the session on the server.
- Every form carries a CSRF token, and state-changing requests that the
  browser marks as cross-site are refused.
- With `APP_ENV=production` cookies are marked `Secure`, so run production
  behind HTTPS.

## Tests

```sh
cargo test
```

## Project layout

```text
migrations/   SQL migrations, embedded into the binary at build time
src/
  main.rs     startup: load .env, configuration, logging, database, server
  config.rs   environment variable parsing and validation
  db.rs       SQLite connection pool and migrations
  error.rs    handler error type and HTML error page
  auth.rs     session cookies, signed-in user extractors, CSRF protection
  models/     database records and queries (users, sessions)
  services/   business logic (password hashing)
  routes/     URL routing and middleware
  handlers/   request handlers
templates/    Askama HTML templates
static/       CSS and JavaScript
tests/        HTTP integration tests
```
