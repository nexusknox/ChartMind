//! Custom patterns: the pages, validation, owner-only access, background
//! evaluation against a local Binance stand-in, deduplicated alerts and
//! the recent-matches preview. No test talks to the real Binance API.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Query, State};
use axum::http::{Request, StatusCode, header};
use axum::response::{IntoResponse, Response as AxumResponse};
use axum::routing::get;
use chartmind::config::Config;
use chartmind::market::{Interval, MarketData, now_millis};
use chartmind::models::custom_pattern::{self, MAX_PER_USER};
use chartmind::monitoring;
use chartmind::patterns::Candle;
use chartmind::patterns::conditions::{Combine, Condition};
use chartmind::{AppState, db, routes};
use sqlx::SqlitePool;
use tokio::net::TcpListener;
use tower::ServiceExt;
use url::Url;

const PASSWORD: &str = "correct horse battery";
const CANDLES: usize = 40;

/// Quiet candles, then a falling candle and a bullish engulfing candle as
/// the newest closed candle.
fn engulfing_last() -> Vec<Candle> {
    let mut candles: Vec<Candle> = (0..CANDLES - 2)
        .map(|_| Candle::new(100.0, 100.5, 99.5, 100.2).unwrap())
        .collect();
    candles.push(Candle::new(105.0, 106.0, 99.0, 100.0).unwrap());
    candles.push(Candle::new(99.5, 107.0, 99.0, 106.0).unwrap());
    candles
}

// ---------------------------------------------------------------------------
// A Binance stand-in that serves fixed candles as the most recent closed
// candles of any market, followed by one forming candle.

#[derive(Clone)]
struct FakeBinance {
    down: Arc<AtomicBool>,
}

async fn klines(
    State(fake): State<FakeBinance>,
    Query(query): Query<BTreeMap<String, String>>,
) -> AxumResponse {
    if fake.down.load(Ordering::SeqCst) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let ms = Interval::parse(&query["interval"]).unwrap().millis();
    let candles = engulfing_last();
    let forming_open = now_millis().div_euclid(ms) * ms;
    let first_open = forming_open - candles.len() as i64 * ms;
    let row = |open_time: i64, c: &Candle| {
        serde_json::json!([
            open_time,
            c.open.to_string(),
            c.high.to_string(),
            c.low.to_string(),
            c.close.to_string(),
            "1.0",
            open_time + ms - 1
        ])
    };
    let mut rows: Vec<serde_json::Value> = candles
        .iter()
        .enumerate()
        .map(|(i, c)| row(first_open + i as i64 * ms, c))
        .collect();
    rows.push(row(forming_open, candles.last().unwrap()));
    axum::Json(rows).into_response()
}

async fn start_fake() -> (Url, FakeBinance) {
    let fake = FakeBinance {
        down: Arc::default(),
    };
    let app = Router::new()
        .route("/api/v3/klines", get(klines))
        .with_state(fake.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, fake)
}

// ---------------------------------------------------------------------------

struct Response {
    status: StatusCode,
    location: Option<String>,
    body: String,
}

struct Client {
    app: Router,
    state: AppState,
    dir: PathBuf,
    cookies: BTreeMap<String, String>,
}

fn config(dir: &Path, rest: &Url) -> Config {
    let database_url = format!("sqlite://{}", dir.join("test.db").display());
    Config::from_lookup(|key| match key {
        "APP_HOST" => Some("127.0.0.1".into()),
        "APP_PORT" => Some("3000".into()),
        "DATABASE_URL" => Some(database_url.clone()),
        "UPLOAD_DIR" => Some(dir.join("uploads").display().to_string()),
        "BINANCE_REST_URL" => Some(rest.to_string()),
        "BINANCE_LIVE_UPDATES" => Some("false".into()),
        _ => None,
    })
    .unwrap()
}

impl Client {
    async fn new(name: &str, rest: &Url) -> Self {
        let dir =
            std::env::temp_dir().join(format!("chartmind-custom-{}-{name}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&dir).await;
        let config = config(&dir, rest);
        let pool = db::connect(&config.database_url).await.unwrap();
        let state = AppState::new(pool, config).unwrap();
        let static_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("static");
        Client {
            app: routes::router(state.clone(), &static_dir),
            state,
            dir,
            cookies: BTreeMap::new(),
        }
    }

    fn other_session(&self) -> Client {
        Client {
            app: self.app.clone(),
            state: self.state.clone(),
            dir: self.dir.clone(),
            cookies: BTreeMap::new(),
        }
    }

    fn db(&self) -> &SqlitePool {
        &self.state.db
    }

    async fn send(&mut self, mut request: Request<Body>) -> Response {
        if !self.cookies.is_empty() {
            let cookie = self
                .cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; ");
            request
                .headers_mut()
                .insert(header::COOKIE, cookie.parse().unwrap());
        }
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        for cookie in response.headers().get_all(header::SET_COOKIE) {
            let cookie = cookie.to_str().unwrap();
            let (name, value) = cookie.split(';').next().unwrap().split_once('=').unwrap();
            self.cookies.insert(name.to_owned(), value.to_owned());
        }
        let location = response
            .headers()
            .get(header::LOCATION)
            .map(|v| v.to_str().unwrap().to_owned());
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        Response {
            status,
            location,
            body: String::from_utf8_lossy(&bytes).into_owned(),
        }
    }

    async fn get(&mut self, uri: &str) -> Response {
        self.send(Request::get(uri).body(Body::empty()).unwrap())
            .await
    }

    async fn csrf(&mut self, uri: &str) -> String {
        let page = self.get(uri).await;
        let marker = r#"name="csrf_token" value=""#;
        let start = page.body.find(marker).expect("page has a CSRF field") + marker.len();
        page.body[start..start + 64].to_owned()
    }

    async fn post(&mut self, uri: &str, body: &str) -> Response {
        self.send(
            Request::post(uri)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body.to_owned()))
                .unwrap(),
        )
        .await
    }

    async fn register(&mut self, email: &str) {
        let token = self.csrf("/register").await;
        let body = format!(
            "email={email}&password={pw}&password_confirm={pw}&csrf_token={token}",
            email = email.replace('@', "%40"),
            pw = PASSWORD.replace(' ', "+"),
        );
        let res = self.post("/register", &body).await;
        assert_eq!(res.status, StatusCode::SEE_OTHER, "{}", res.body);
    }

    /// Submits the definition form (`form` is already URL-encoded, without
    /// the CSRF token) to `uri`.
    async fn submit(&mut self, uri: &str, form: &str) -> Response {
        let token = self.csrf("/custom-patterns").await;
        self.post(uri, &format!("csrf_token={token}&{form}")).await
    }

    /// Creates a custom pattern through the form and returns its id.
    async fn create(&mut self, form: &str) -> i64 {
        let res = self.submit("/custom-patterns", form).await;
        assert_eq!(res.status, StatusCode::SEE_OTHER, "{}", res.body);
        res.location
            .unwrap()
            .trim_start_matches("/custom-patterns/")
            .split('?')
            .next()
            .unwrap()
            .parse()
            .unwrap()
    }

    async fn cleanup(self) {
        let _ = tokio::fs::remove_dir_all(self.dir).await;
    }
}

const ENGULFING: &str =
    "name=Engulfing&symbol=btcusdt&interval=1h&match=any&condition=bullish-engulfing";

async fn alert_count(db: &SqlitePool) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM custom_pattern_alerts")
        .fetch_one(db)
        .await
        .unwrap()
}

#[tokio::test]
async fn custom_pattern_pages_require_login() {
    let (url, _fake) = start_fake().await;
    let mut client = Client::new("login", &url).await;
    for uri in ["/custom-patterns", "/custom-patterns/1"] {
        let res = client.get(uri).await;
        assert_eq!(res.status, StatusCode::SEE_OTHER, "{uri}");
        assert_eq!(res.location.as_deref(), Some("/login"));
    }
    client.cleanup().await;
}

#[tokio::test]
async fn users_create_edit_pause_and_delete_custom_patterns() {
    let (url, _fake) = start_fake().await;
    let mut client = Client::new("crud", &url).await;
    client.register("trader@example.com").await;

    let dashboard = client.get("/dashboard").await;
    assert!(dashboard.body.contains(r#"href="/custom-patterns""#));

    let id = client
        .create(
            "name=Breakout+after+a+higher+low&symbol=ethusdt&interval=4h&match=all\
             &condition=higher-high-after-higher-low&condition=return-to-ma&ma_period=100",
        )
        .await;
    let page = client
        .get(&format!("/custom-patterns/{id}?msg=created"))
        .await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Breakout after a higher low"));
    assert!(page.body.contains("ETH/USDT · 4 hours"));
    assert!(page.body.contains("Custom pattern created."));
    assert!(page.body.contains(
        "A higher high forms after a higher low and Price returns to the 100-candle moving average"
    ));
    assert!(
        page.body
            .contains(r#"value="higher-high-after-higher-low" checked"#)
    );
    assert!(page.body.contains(r#"value="100" selected"#));
    assert!(page.body.contains(r#"value="all" checked"#));

    let list = client.get("/custom-patterns").await;
    assert!(list.body.contains("Breakout after a higher low"));
    assert!(list.body.contains("Active"));

    // Edit: new name, market and conditions, combined with OR.
    let res = client
        .submit(
            &format!("/custom-patterns/{id}"),
            "name=Reversal+candles&symbol=solusdt&interval=15m&match=any\
             &condition=bullish-engulfing&condition=bearish-engulfing",
        )
        .await;
    assert_eq!(
        res.location.as_deref(),
        Some(&*format!("/custom-patterns/{id}?msg=updated"))
    );
    let p = custom_pattern::find_for_user(client.db(), id, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(p.name, "Reversal candles");
    assert_eq!((p.symbol.as_str(), p.interval.as_str()), ("solusdt", "15m"));
    let rule = p.rule();
    assert_eq!(rule.combine, Combine::Any);
    assert_eq!(
        rule.conditions,
        vec![Condition::BullishEngulfing, Condition::BearishEngulfing]
    );

    // An invalid edit keeps what was entered and changes nothing.
    let res = client
        .submit(
            &format!("/custom-patterns/{id}"),
            "name=Kept+text&symbol=solusdt&interval=15m&match=any",
        )
        .await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(res.body.contains("Choose at least one condition"));
    assert!(res.body.contains(r#"value="Kept text""#));
    let unchanged = custom_pattern::find_for_user(client.db(), id, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(unchanged.name, "Reversal candles");

    // Pause, then resume.
    let token = client.csrf(&format!("/custom-patterns/{id}")).await;
    let res = client
        .post(
            &format!("/custom-patterns/{id}/toggle"),
            &format!("csrf_token={token}&active=false"),
        )
        .await;
    assert_eq!(
        res.location.as_deref(),
        Some(&*format!("/custom-patterns/{id}?msg=paused"))
    );
    let active = |c: &Client| {
        let db = c.db().clone();
        async move {
            custom_pattern::find_for_user(&db, id, 1)
                .await
                .unwrap()
                .unwrap()
                .active
        }
    };
    assert!(!active(&client).await);
    client
        .post(
            &format!("/custom-patterns/{id}/toggle"),
            &format!("csrf_token={token}&active=true"),
        )
        .await;
    assert!(active(&client).await);

    // Delete.
    let res = client
        .post(
            &format!("/custom-patterns/{id}/delete"),
            &format!("csrf_token={token}"),
        )
        .await;
    assert_eq!(
        res.location.as_deref(),
        Some("/custom-patterns?msg=deleted")
    );
    assert_eq!(
        client.get(&format!("/custom-patterns/{id}")).await.status,
        StatusCode::NOT_FOUND
    );
    client.cleanup().await;
}

#[tokio::test]
async fn invalid_custom_pattern_forms_are_rejected() {
    let (url, _fake) = start_fake().await;
    let mut client = Client::new("invalid", &url).await;
    client.register("trader@example.com").await;
    let long = "x".repeat(81);
    let cases = [
        (
            "name=&symbol=btcusdt&interval=1h&match=all&condition=bullish-engulfing".to_owned(),
            "Give the pattern a name",
        ),
        (
            format!("name={long}&symbol=btcusdt&interval=1h&match=all&condition=bullish-engulfing"),
            "80 characters or fewer",
        ),
        (
            "name=A&symbol=dogeusdt&interval=1h&match=all&condition=bullish-engulfing".to_owned(),
            "Choose a trading pair",
        ),
        (
            "name=A&symbol=btcusdt&interval=1h&match=xor&condition=bullish-engulfing".to_owned(),
            "all conditions or any",
        ),
        (
            "name=A&symbol=btcusdt&interval=1h&match=all&condition=cup-and-handle".to_owned(),
            "Choose conditions from the list",
        ),
        (
            "name=A&symbol=btcusdt&interval=1h&match=all&condition=return-to-ma&ma_period=7"
                .to_owned(),
            "moving average length",
        ),
        (
            "name=A&symbol=btcusdt&interval=1h&match=all\
             &condition=break-above-swing-high&condition=break-below-swing-low"
                .to_owned(),
            "can never happen on the same candle",
        ),
    ];
    for (form, message) in &cases {
        let res = client.submit("/custom-patterns", form).await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{form}");
        assert!(res.body.contains(message), "{message}");
    }
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM custom_patterns")
        .fetch_one(client.db())
        .await
        .unwrap();
    assert_eq!(count, 0);

    // A form without a CSRF token is refused.
    let res = client.post("/custom-patterns", ENGULFING).await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
    client.cleanup().await;
}

#[tokio::test]
async fn each_user_has_a_limited_number_of_custom_patterns() {
    let (url, _fake) = start_fake().await;
    let mut client = Client::new("limit", &url).await;
    client.register("trader@example.com").await;
    for _ in 0..MAX_PER_USER {
        client.create(ENGULFING).await;
    }
    let res = client.submit("/custom-patterns", ENGULFING).await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(res.body.contains("You can keep up to 20 custom patterns"));
    client.cleanup().await;
}

#[tokio::test]
async fn custom_patterns_and_their_alerts_are_private() {
    let (url, _fake) = start_fake().await;
    let mut owner = Client::new("private", &url).await;
    owner.register("owner@example.com").await;
    let id = owner.create(ENGULFING).await;
    monitoring::run_once(owner.db(), &owner.state.market)
        .await
        .unwrap();
    assert_eq!(alert_count(owner.db()).await, 1);

    let mut other = owner.other_session();
    other.register("other@example.com").await;
    assert_eq!(
        other.get(&format!("/custom-patterns/{id}")).await.status,
        StatusCode::NOT_FOUND
    );
    let token = other.csrf("/custom-patterns").await;
    for (uri, body) in [
        (
            format!("/custom-patterns/{id}"),
            format!("csrf_token={token}&{ENGULFING}"),
        ),
        (
            format!("/custom-patterns/{id}/toggle"),
            format!("csrf_token={token}&active=false"),
        ),
        (
            format!("/custom-patterns/{id}/delete"),
            format!("csrf_token={token}"),
        ),
    ] {
        assert_eq!(
            other.post(&uri, &body).await.status,
            StatusCode::NOT_FOUND,
            "{uri}"
        );
    }
    let list = other.get("/custom-patterns").await;
    assert!(list.body.contains("You have no custom patterns yet"));
    let p = custom_pattern::find_for_user(owner.db(), id, 1)
        .await
        .unwrap()
        .unwrap();
    assert!(p.active, "the other user's requests changed nothing");
    owner.cleanup().await;
}

#[tokio::test]
async fn evaluation_alerts_once_per_matching_candle() {
    let (url, _fake) = start_fake().await;
    let mut client = Client::new("evaluate", &url).await;
    client.register("trader@example.com").await;
    let id = client.create(ENGULFING).await;
    let quiet = client
        .create("name=Bearish&symbol=ethusdt&interval=1h&match=any&condition=bearish-engulfing")
        .await;
    // Both conditions on the same candle can never happen with AND...
    let both = client
        .create(
            "name=Both&symbol=solusdt&interval=1h&match=all\
             &condition=bullish-engulfing&condition=break-above-swing-high",
        )
        .await;

    let report = monitoring::run_once(client.db(), &client.state.market)
        .await
        .unwrap();
    assert_eq!(report.custom_patterns_evaluated, 3, "{report:?}");
    assert_eq!(report.custom_alerts_created, 1, "{report:?}");
    assert_eq!(report.monitors_evaluated, 0);

    // The same candles are not evaluated twice...
    let again = monitoring::run_once(client.db(), &client.state.market)
        .await
        .unwrap();
    assert_eq!(again.custom_patterns_evaluated, 0);

    // ...and re-evaluating them (resume, or a fresh process) does not
    // alert again.
    custom_pattern::set_active(client.db(), id, 1, true)
        .await
        .unwrap();
    let config = config(&client.dir, &url);
    let market = MarketData::new(config.binance_rest_url.clone(), false).unwrap();
    let repeat = monitoring::run_once(client.db(), &market).await.unwrap();
    assert_eq!(
        (
            repeat.custom_patterns_evaluated,
            repeat.custom_alerts_created
        ),
        (1, 0)
    );
    assert_eq!(alert_count(client.db()).await, 1);

    let page = client.get(&format!("/custom-patterns/{id}")).await;
    assert!(
        page.body.contains("Candle opened 20"),
        "the matching candle"
    );
    assert!(page.body.contains("Close 106.00"));
    assert!(page.body.contains("Condition met on the candle opened"));
    assert!(page.body.contains(r#"href="/markets/btcusdt?interval=1h""#));
    let list = client.get("/custom-patterns").await;
    assert!(list.body.contains("1 alert<"), "alert count on the list");
    for other in [quiet, both] {
        let page = client.get(&format!("/custom-patterns/{other}")).await;
        assert!(page.body.contains("No alerts yet"));
        assert!(page.body.contains("last checked"));
    }
    client.cleanup().await;
}

#[tokio::test]
async fn the_preview_shows_recent_matches_or_explains_an_outage() {
    let (url, fake) = start_fake().await;
    let mut client = Client::new("preview", &url).await;
    client.register("trader@example.com").await;
    let id = client.create(ENGULFING).await;
    let page = client.get(&format!("/custom-patterns/{id}")).await;
    assert!(
        page.body
            .contains(&format!("the last {CANDLES} closed candles"))
    );
    assert!(page.body.contains("Condition met on the candle opened"));
    assert_eq!(alert_count(client.db()).await, 0, "previews never alert");

    fake.down.store(true, Ordering::SeqCst);
    let mut fresh = Client::new("preview-down", &url).await;
    fresh.register("trader@example.com").await;
    let id = fresh.create(ENGULFING).await;
    let page = fresh.get(&format!("/custom-patterns/{id}")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Market data is unavailable right now"));

    // The background check records the outage and retries next pass.
    let report = monitoring::run_once(fresh.db(), &fresh.state.market)
        .await
        .unwrap();
    assert_eq!(report.failures, 1);
    let page = fresh.get(&format!("/custom-patterns/{id}")).await;
    assert!(page.body.contains("Market data was unavailable"));
    fake.down.store(false, Ordering::SeqCst);
    let report = monitoring::run_once(fresh.db(), &fresh.state.market)
        .await
        .unwrap();
    assert_eq!(report.custom_patterns_evaluated, 1);
    let p = custom_pattern::find_for_user(fresh.db(), id, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(p.last_error, None);
    client.cleanup().await;
    fresh.cleanup().await;
}

#[tokio::test]
async fn pattern_names_are_escaped() {
    let (url, _fake) = start_fake().await;
    let mut client = Client::new("escape", &url).await;
    client.register("trader@example.com").await;
    let id = client
        .create(
            "name=%3Cscript%3Ealert(1)%3C%2Fscript%3E&symbol=btcusdt&interval=1h\
             &match=any&condition=bullish-engulfing",
        )
        .await;
    for uri in [format!("/custom-patterns/{id}"), "/custom-patterns".into()] {
        let page = client.get(&uri).await;
        assert!(!page.body.contains("<script>alert(1)</script>"), "{uri}");
        assert!(page.body.contains("alert(1)"), "the name is shown, escaped");
    }
    client.cleanup().await;
}
