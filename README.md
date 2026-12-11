# ChartMind

ChartMind is an AI-assisted technical analysis platform. It explains chart
screenshots, detects patterns in market data and lets you monitor markets for
setups you define.

ChartMind is a learning and analysis tool. It does not give financial advice
and never places trades.

> **Status:** feature-complete for its first version. User accounts, chart
> uploads, AI chart analysis with annotations drawn on the chart, follow-up
> conversations about each chart, a rule-based pattern scanner for OHLC
> candle data, live Binance market data, automated pattern monitoring,
> custom patterns built from predefined conditions and an in-app alerts
> inbox are in place.

## Quick start

```sh
cp .env.example .env      # then put your OpenAI key in OPENAI_API_KEY
cargo run --release
```

Open <http://127.0.0.1:3000>, create an account and upload a chart. Details
for each step follow below.

## Using ChartMind

1. **Create an account** at `/register` (email and a password of 8–128
   characters). You are signed in and taken to your dashboard.
2. **Upload a chart:** from the dashboard choose *Chart analysis* (or open
   *Charts → Upload a chart*), pick a screenshot (PNG, JPEG or WebP) and
   press *Upload and analyse*. Analysis usually takes a few seconds and can
   take up to about two minutes.
3. **Read the analysis:** the chart page shows the market direction and
   structure, key levels, swing points, liquidity areas and patterns. Every
   finding lists the *visible evidence*, the *interpretation* and a
   confidence level, plus any uncertainties.
   Findings the AI could locate are drawn on the chart: numbered markers
   match the numbers in the list, HH/HL/LH/LL points are labelled, solid
   markers are confirmed and dashed ones possible. Hover over a finding to
   highlight its marker, and use the checkboxes under the chart to show or
   hide each kind of annotation.
4. **Ask follow-up questions:** below the analysis, type a question such as
   *"Where is the break of structure?"* or *"Can you explain this chart as if
   I were a beginner?"* and press *Ask*. ChartMind answers like a tutor,
   looking at the chart and its analysis again, and corrects itself if you
   point out a genuine mistake.
5. **Revisit charts and conversations:** all your uploads are listed under
   *Charts*, newest first, with how many questions you have asked. Open one
   to continue its conversation. If an analysis failed, open the chart and
   press *Try again*.

6. **Scan candle data for patterns:** open *Patterns* in the menu (or
   *Pattern scanner* on the dashboard), choose a CSV file of OHLC candles or
   one of the built-in samples, and press *Scan for patterns*. The results
   page draws the candles, shades each detected pattern and lists its swing
   points, lines, breakout and score. This part needs no OpenAI key.
7. **Follow live markets:** open *Markets* in the menu to see the current
   BTC/USDT, ETH/USDT and SOL/USDT prices. Open a pair for its candle chart,
   pick an interval (1m, 5m, 15m, 1h, 4h or 1d), and watch the price and the
   forming candle update every few seconds. No API key is needed.
8. **Monitor markets for patterns:** open *Monitors*, pick a trading pair, a
   timeframe and the patterns to watch for, and press *Start monitoring*.
   ChartMind checks the market each time a candle closes. Detected patterns
   appear under *Recent alerts* and on the monitor's page, with when they
   were detected. Open a monitor to change its patterns, pause or resume it,
   or delete it.
9. **Build your own patterns:** open *Custom patterns*, name the pattern,
   pick a pair and timeframe, tick one or more conditions (for example
   *price breaks above the previous swing high* and *a bullish engulfing
   candle appears*) and choose whether all of them must happen on the same
   candle (AND) or any one is enough (OR). The pattern's page shows where it
   matched on recent candles, and alerts appear there as new candles match.
10. **Read your alerts:** every new alert (and every developing pattern that
    later confirms) shows up under *Alerts* in the menu, with the number of
    unread alerts next to it. Mark alerts as read one by one or all at once,
    review previous alerts, or open the monitor, custom pattern or market an
    alert is about. The dashboard shows the latest alerts too.

Without an OpenAI key the upload button reads *Upload* and charts are stored
without analysis. Add the key and restart, then use *Analyse chart* on the
chart's page.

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
| `OPENAI_API_KEY`     | for AI   |                                      | Needed for AI chart analysis               |
| `OPENAI_MODEL`       | no       | `gpt-4.1-mini`                       | Vision-capable OpenAI model                |
| `OPENAI_BASE_URL`    | no       | `https://api.openai.com/v1`          | OpenAI API address (`http` only for localhost) |
| `BINANCE_REST_URL`   | no       | `https://api.binance.com`            | Binance public REST API                    |
| `BINANCE_WS_URL`     | no       | `wss://stream.binance.com:9443/ws`   | Binance public WebSocket API               |
| `BINANCE_LIVE_UPDATES` | no     | `true`                               | Keep a WebSocket open for live candles (`false` = REST only) |
| `MAX_UPLOAD_SIZE_MB` | no       | `10`                                 | Chart upload limit (1–50)                  |
| `UPLOAD_DIR`         | no       | `uploads`                            | Where uploaded chart images are stored     |
| `AI_DAILY_LIMIT`     | no       | `50`                                 | OpenAI requests (analyses + questions) per user in any 24 hours (1–10000) |
| `RUST_LOG`           | no       | `info`                               | Log level filter                           |

The application checks the configuration on startup and lists every problem
it finds before exiting. `.env` is ignored by git — never commit API keys.

An OpenAI API key can be created at <https://platform.openai.com/api-keys>.
API usage is billed separately from ChatGPT subscriptions. Binance public
market data does not need an API key.

## Running locally

```sh
cargo run            # or cargo run --release for a faster build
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
- After 10 failed logins for one email address within 15 minutes, further
  attempts for that address are refused for the rest of the 15 minutes
  (whether or not the account exists, so this reveals nothing). Failed
  logins are logged with the account id, never the email.
- At most one password hash per CPU core runs at a time (each Argon2 hash
  uses about 19 MiB), so a burst of logins cannot exhaust memory.
  Passwords longer than 128 characters are refused before hashing.
- Every response carries a strict Content-Security-Policy (only ChartMind's
  own scripts, styles and images; no framing), `X-Frame-Options: DENY`,
  `X-Content-Type-Options: nosniff` and `Referrer-Policy: same-origin`.
  Pages are sent with `Cache-Control: no-store`.
- Each user can start at most `AI_DAILY_LIMIT` OpenAI requests (chart
  analyses and questions, successful or not) in any 24 hours, so one
  account cannot run up the API bill. Over the limit, questions are refused
  and new uploads are stored with an analysis that can be retried later.
- With `APP_ENV=production` cookies are marked `Secure` and browsers are
  told to use HTTPS only (HSTS), so run production behind HTTPS.

## Chart analysis

Signed-in users upload a chart screenshot at `/charts/new` (PNG, JPEG or
WebP, up to `MAX_UPLOAD_SIZE_MB`). The server sends it to the OpenAI vision
model and shows the analysis next to the chart at `/charts/{id}`. Earlier
uploads are listed at `/charts`.

- The analysis covers market direction, market structure, higher highs and
  higher lows, lower highs and lower lows, breaks of structure, changes of
  character, support and resistance, swing points, liquidity areas and chart
  patterns. Each item separates the visible evidence from its interpretation
  and carries a confidence level.
- The model must reply with JSON matching a fixed schema. The server parses
  and validates it before saving: unknown fields, missing explanations and
  oversized replies are rejected; "confirmed" findings with low confidence
  (or on a hard-to-read image) are downgraded to "possible"; price labels
  that are not numbers read off the chart are dropped.
- Uploads are checked by their content, not just their name, and saved under
  a random file name in `UPLOAD_DIR`, which is not publicly served. Images
  are sent only to their owner; other users get a 404.
- If OpenAI fails (bad key, quota, rate limit, outage, invalid reply) the
  chart is kept, the reason is shown, and the analysis can be retried.
  Rate limits and server errors are retried once automatically.
- Without `OPENAI_API_KEY` the app still runs and accepts uploads; the pages
  explain that analysis is unavailable.

Each analysis is one paid OpenAI API request with a high-detail image.

## Annotated charts

Where the model can locate a finding precisely, it also returns its
position, and the chart page draws it over the uploaded image.

- **Positions** are fractions of the whole image (`x` 0–1 from the left
  edge, `y` 0–1 from the top), so they do not depend on the image size.
  Shapes: a *point* (swing points, HH/HL/LH/LL), a horizontal *level*
  (support/resistance, the level a BOS or CHoCH broke), a *zone*
  (support/resistance zones, liquidity areas), a *segment* (trendlines,
  necklines) and a *box* (the extent of a chart pattern).
- **Only trustworthy positions are drawn.** The model is told to leave a
  position out whenever it cannot point to it precisely. The server then
  also drops positions that are malformed or implausible (not numbers, well
  outside the image, pixel values, missing coordinates, shapes too small to
  see or so large they mark nothing), positions of low-confidence findings,
  HH/HL/LH/LL points of a sequence that is not present or is uncertain, and
  every position on an image marked hard to read. The finding's text is
  still shown, marked *Not drawn on the chart*.
- **Alignment:** `static/js/annotations.js` lays an SVG exactly over the
  image and sets its coordinate system to the image's natural size in
  pixels, so markers stay on the same spot of the picture at any screen
  size; the overlay is redrawn when the image is resized. It uses plain
  JavaScript, no framework, and inserts labels as text, never HTML.
- Without JavaScript the chart is shown without markers; every finding is
  still described in the list.

The markers are the AI's estimate of where things are. They are a reading
aid, not exact price levels; check them against the chart.

Charts analysed before annotations were added keep working and simply show
no markers; use a new upload to get them.

## Chart conversations

Every chart has its own conversation, shown below its analysis at
`/charts/{id}` and saved in the database. Only the chart's owner can read or
add to it.

- Questions can be asked once the chart has been analysed. They are limited
  to 2,000 characters.
- Each question is sent to OpenAI with the chart image, the stored initial
  analysis and the recent part of the conversation: at most the last 6
  questions and answers (16,000 characters). Older messages stay saved and
  visible but are not resent, which keeps each request's size and cost
  bounded; the model is told when earlier messages were left out.
- The model is instructed to act as a tutor: explain in plain language,
  point to visible evidence, admit what the screenshot cannot show, never
  invent prices, re-check its first analysis instead of defending it, and
  never give trade advice.
- An answer is stored together with its question only when it arrives
  complete. If OpenAI fails, the page shows why and keeps your question in
  the form so you can resend it.
- Answers are shown as plain text; nothing the model writes is treated as
  HTML. Only question lengths are logged, never their text or the answers.

Each question is one paid OpenAI API request that includes the chart image.

## Pattern scanner (rule-based)

`/patterns` runs ChartMind's deterministic pattern engine on OHLC candles.
It uses no AI: the same candles always give the same result, and every
detection shows the measurements behind it. The engine lives in
`src/patterns/` and has no knowledge of HTTP, so later stages (live market
data, monitoring) can call it directly.

**Input.** Upload a CSV file (up to 512 KB and 2,000 candles, at least 20),
oldest row first, or pick one of the built-in samples, which can also be
downloaded from the form to see the format:

```text
time,open,high,low,close
2026-01-01 00:00,100.0,101.2,99.4,100.8
2026-01-01 01:00,100.8,102.0,100.1,101.6
```

With a header row the columns can be in any order: `open`, `high`, `low` and
`close` are required, a `time`/`date`/`timestamp`/`open_time` column is
optional and other columns are ignored. Without a header, use
`time,open,high,low,close` followed by any extra columns (so Binance kline
exports work as they are) or just `open,high,low,close`. Every row is
checked: prices must be finite and positive, the high and low must contain
the open and close, and numeric or ISO-style times must increase. Errors
name the offending line. Uploaded data is analysed in memory and not stored.

**How detection works.**

1. *Swing points.* A candle is a swing high when its high is above the 3
   candles before it and not below the 3 after it (lows mirror this). Swings
   are therefore only reported once 3 later candles confirm them. Runs of
   highs or lows are reduced to the most extreme one, giving an alternating
   high-low sequence.
2. *Scale.* Sizes are measured against the average true range (ATR, the
   mean candle range over 14 candles) or the pattern's own height, so the
   rules work for any price level.
3. *Pattern rules* on consecutive swings:

   | Pattern | Shape rule | Confirmed when |
   |---|---|---|
   | Double top / bottom | Two highs (lows) within 20% of the pattern height of each other, at least 5 candles apart, height at least 2 ATR | a close beyond the dip (bounce) between them |
   | Head and shoulders / inverse | Middle high (low) beyond both shoulders, shoulders within 30% of the height, both shoulders beyond the neckline through the two inner swings | a close beyond the neckline |
   | Ascending / descending triangle | 5–7 swings: one boundary flat (within 10% of the starting width), the other rising (falling) by at least 5% per touch, range contracting, closes inside the lines | a close beyond the flat boundary (a break of the sloped one rejects the pattern) |
   | Symmetrical triangle | 5–7 swings with falling highs and rising lows | a close outside either line (the direction sets the bias) |
   | Bullish / bearish flag | A pole of at least 4 ATR within 15 candles, then a 3–20 candle pause that gives back at most 40% of the pole | a close beyond the tip of the pole |

4. *Status.* A pattern is **developing** while the shape is in place but no
   candle has closed beyond its breakout level, and **confirmed** once one
   has. A close through the opposite side, or no breakout within a set
   number of candles, discards the pattern instead.
5. *Score.* Each pattern gets 0–100 from named, weighted criteria (for
   example *Matching extremes*, *Prior trend*, *Strong pole*, *Breakout*).
   The results page lists every criterion with its weight, how far it was
   met and the measurement behind it. 70+ reads as strong, 45–69 moderate.

The exact thresholds are documented constants at the top of
`src/patterns/reversal.rs`, `triangle.rs` and `flag.rs`.

Detections describe past price action. They are not forecasts: patterns
fail often, and the "traditionally bullish/bearish" label is how traders
conventionally read a shape, not a prediction.

## Live market data

ChartMind reads Binance's **public** market data: no API key, no account and
no trading endpoints. It supports BTC/USDT, ETH/USDT and SOL/USDT with 1m,
5m, 15m, 1h, 4h and 1d candles. Anything else in a URL is rejected before a
request is made.

- **History:** the last 500 candles of a market come from the REST API
  (`/api/v3/klines`) and are cached for 30 seconds. Requests for the same
  market at the same time share one fetch. If Binance cannot be reached,
  cached candles up to 15 minutes old are still shown, marked as cached.
- **Live updates:** one WebSocket connection subscribes to the candle stream
  of every supported pair and interval (18 streams). Each update replaces
  the newest candle, and the 1-minute stream doubles as the live price.
  Binance drops connections after 24 hours and networks fail, so the
  connection is re-established with backoff (1 s doubling to 60 s), and a
  connection silent for 60 seconds is replaced. The market pages say
  whether live updates are connected.
- **Closed vs forming candles:** the newest candle is still forming until
  its interval ends, and its prices change until then. Pages label it, and
  only closed candles count as final.
- **Rate limits:** Binance limits request weight per IP. ChartMind reads
  the `X-MBX-USED-WEIGHT-1M` header and pauses before the limit, and on a
  `429` or `418` it waits out `Retry-After` without sending anything else,
  so a rate limit never escalates into a ban.
- **In the browser:** the page works without JavaScript. `market.js` polls
  ChartMind (not Binance) every 5 seconds for the price and forming candle,
  redraws the chart when a candle closes, and pauses in hidden tabs.

The market data code lives in `src/market/` and is separate from the pattern
engine in `src/patterns/`.

## Market monitoring

A monitor watches one pair and timeframe (one monitor per combination) for
the patterns you choose. Monitors and their alerts are stored in SQLite.

- **When it runs:** a background task wakes every 15 seconds. A monitor is
  evaluated when a new candle has closed since its last check, so a 1h
  monitor is evaluated once an hour, shortly after the candle closes.
- **What it evaluates:** only **closed** candles (up to the last 500) go into
  the deterministic pattern engine. The engine runs once per market, however
  many monitors share it; up to 4 markets are evaluated at the same time.
- **What alerts:** a chosen pattern that is still developing, or one that
  confirmed (broke out) within the last 5 candles. Patterns that completed
  further back are history, so a new monitor does not flood you with alerts.
- **No repeated alerts:** each detection is stored once, identified by its
  pattern and first swing point. Seeing it again on the next candle changes
  nothing, except that a pattern first detected while developing is marked
  *confirmed* (with the time) when it breaks out. The last evaluated candle
  is stored too, so restarting ChartMind does not re-alert.
- **Failures:** if Binance cannot be reached, the monitor page says so and
  the check is retried on the next pass.
- **Privacy:** monitors and alerts are only visible to the user who created
  them.

Alerts describe price action that matched explicit rules. They are not
trading signals, and ChartMind never places trades. The monitoring code is in
`src/monitoring.rs`; storage is in `src/models/monitor.rs`.

## Custom patterns

A custom pattern combines a few predefined conditions and watches one pair
and timeframe. There is no scripting language: you pick conditions from a
list and choose **all** (AND: every condition on the same candle) or **any**
(OR: at least one). Each user can keep up to 20 custom patterns.

| Condition | Happens on a candle when |
|---|---|
| Price breaks above the previous swing high | it closes above the most recent confirmed swing high, after the previous candle closed at or below it |
| Price breaks below support (the previous swing low) | it closes below the most recent confirmed swing low, after the previous candle closed at or above it |
| A higher high forms after a higher low | the last swing low is above the one before it, and this is the first candle since then whose high goes above the swing high between them |
| A bullish / bearish engulfing candle appears | its body is opposite in colour to the previous candle's and fully covers it |
| Price returns to a moving average | its high-low range touches the simple moving average of 20, 50, 100 or 200 closes, after the previous candle stayed entirely above or below it |

- **Every condition is an event on one closed candle**, judged only from that
  candle and earlier ones. Swing points are the pattern engine's (a high or
  low that stands out from 3 candles on each side), so a swing counts only
  once 3 later candles have confirmed it, as on a live chart.
- **Contradictions are refused:** with *all*, pairs that can never happen on
  the same candle (bullish and bearish engulfing; breaking above the swing
  high and below the swing low) are rejected with an explanation.
- **Evaluation** runs in the same background pass as market monitors and
  uses the same candles. Each newly closed candle is checked once. A new (or
  edited, or resumed) pattern starts with the next closed candle; after an
  outage it catches up on at most the last 5 candles.
- **No repeated alerts:** an alert is stored once per pattern and candle, so
  re-checking a candle (after a restart, for example) never alerts again.
- **Preview:** the pattern's page lists where it matched on the market's
  recent closed candles (up to 500), so you can see how often the definition
  fires before relying on it. The preview never creates alerts.
- **Privacy:** custom patterns and their alerts are only visible to the user
  who created them.

The conditions are in `src/patterns/conditions.rs` (plain computation, no
I/O); storage is in `src/models/custom_pattern.rs`.

## Alerts and notifications

Every alert creates an in-app notification in the same database
transaction, so an alert never exists without one. A market monitor's
pattern notifies once when it is first detected and once more if it later
confirms; a custom pattern notifies once per matching candle.

- **Inbox (`/notifications`):** *New* lists unread alerts, *All alerts*
  every alert, newest first, 25 per page. Each alert links to its market and
  to the monitor or custom pattern that raised it (opening it marks it
  read). *Mark all as read* only marks alerts up to the newest one on the
  page, so an alert arriving meanwhile stays unread.
- **Unread count:** shown next to *Alerts* on every page, loaded in the same
  query that identifies the signed-in user.
- **Privacy:** every query is scoped to the signed-in user; another user's
  alert is "not found".

### Data retention

Once an hour the background task removes records that are no longer
needed: alerts older than 180 days (with their notifications), OpenAI usage
records older than a day, and expired sessions.

## Tests

```sh
cargo test
```

The tests never call the real OpenAI or Binance APIs; small local servers
stand in for them, including a WebSocket server that hangs up to test
reconnection. Monitoring is tested end to end against a stand-in that serves
a built-in sample's candles, and custom patterns against a stand-in whose
newest candle is a bullish engulfing candle. The pattern engine is tested
with hand-built candle series for each pattern, near-misses that must not
match, invalid candles, flat data and a 5,000-candle random walk.

The HTTP tests share one cookie-keeping test client (`tests/common/mod.rs`)
that drives the full router in-process against a fresh SQLite database.

## Project layout

```text
migrations/   SQL migrations, embedded into the binary at build time
src/
  main.rs     startup: load .env, configuration, logging, database, server
  config.rs   environment variable parsing and validation
  db.rs       SQLite connection pool and migrations
  error.rs    handler error type and HTML error page
  auth.rs     session cookies, signed-in user extractors, CSRF protection,
              security headers
  models/     database records and queries (users, sessions, charts,
              monitors, custom patterns, alerts, notifications, AI usage)
  patterns/   deterministic pattern engine: candle validation, swing
              points, pattern rules, scoring, built-in samples, and the
              custom pattern conditions
  market/     Binance market data: REST client, WebSocket stream, cache
  monitoring.rs  background evaluation of market monitors, custom patterns
                 and alerts, and hourly pruning of old records
  services/   business logic (passwords, login throttling, uploads,
              analysis, annotation positions, conversations, OpenAI client,
              candle CSV parsing)
  routes/     URL routing and middleware
  handlers/   request handlers
templates/    Askama HTML templates
static/       CSS and JavaScript (annotations.js draws the chart markers,
              market.js keeps market pages current)
tests/        HTTP integration tests (OpenAI and Binance are replaced by
              local stand-ins; common/ holds the shared test client)
uploads/      uploaded chart images (created at runtime, not committed)
```
