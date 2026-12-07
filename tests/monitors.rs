//! Market monitoring: the monitor pages, owner-only access, background
//! evaluation against a local Binance stand-in, deduplicated alerts and
//! clean shutdown. No test talks to the real Binance API.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Query, State};
use axum::http::{Request, StatusCode, header};
use axum::response::{IntoResponse, Response as AxumResponse};
use axum::routing::get;
use chartmind::config::Config;
use chartmind::market::{Interval, MarketData, now_millis};
use chartmind::models::monitor::{self, NewAlert, Recorded};
use chartmind::monitoring;
use chartmind::patterns::{PatternKind, samples};
use chartmind::{AppState, db, routes};
use sqlx::SqlitePool;
use tokio::net::TcpListener;
use tower::ServiceExt;
use url::Url;

const PASSWORD: &str = "correct horse battery";

// ---------------------------------------------------------------------------
// A Binance stand-in that serves a built-in sample's candles as the most
// recent closed candles of any market, followed by one forming candle.

#[derive(Clone)]
struct FakeBinance {
    sample: &'static str,
    down: Arc<AtomicBool>,
    requests: Arc<AtomicUsize>,
}

async fn klines(
    State(fake): State<FakeBinance>,
    Query(query): Query<BTreeMap<String, String>>,
) -> AxumResponse {
    fake.requests.fetch_add(1, Ordering::SeqCst);
    if fake.down.load(Ordering::SeqCst) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let interval = Interval::parse(&query["interval"]).unwrap();
    let ms = interval.millis();
    let candles = samples::find(fake.sample).unwrap().candles();
    let forming_open = now_millis().div_euclid(ms) * ms;
    let first_open = forming_open - candles.len() as i64 * ms;
    let mut rows: Vec<serde_json::Value> = candles
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let open_time = first_open + i as i64 * ms;
            serde_json::json!([
                open_time,
                c.open.to_string(),
                c.high.to_string(),
                c.low.to_string(),
                c.close.to_string(),
                "1.0",
                open_time + ms - 1
            ])
        })
        .collect();
    let last = candles.last().unwrap().close;
    rows.push(serde_json::json!([
        forming_open,
        last.to_string(),
        last.to_string(),
        last.to_string(),
        last.to_string(),
        "0.1",
        forming_open + ms - 1
    ]));
    axum::Json(rows).into_response()
}

async fn start_fake(sample: &'static str) -> (Url, FakeBinance) {
    let fake = FakeBinance {
        sample,
        down: Arc::default(),
        requests: Arc::default(),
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
            std::env::temp_dir().join(format!("chartmind-monitors-{}-{name}", std::process::id()));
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

    /// A second browser session against the same application.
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

    /// Creates a monitor through the form and returns its id.
    async fn create_monitor(&mut self, symbol: &str, interval: &str, patterns: &[&str]) -> i64 {
        let res = self.submit_monitor(symbol, interval, patterns).await;
        assert_eq!(res.status, StatusCode::SEE_OTHER, "{}", res.body);
        let location = res.location.unwrap();
        location
            .trim_start_matches("/monitors/")
            .split('?')
            .next()
            .unwrap()
            .parse()
            .unwrap()
    }

    async fn submit_monitor(
        &mut self,
        symbol: &str,
        interval: &str,
        patterns: &[&str],
    ) -> Response {
        let token = self.csrf("/monitors").await;
        let mut body = format!("csrf_token={token}&symbol={symbol}&interval={interval}");
        for p in patterns {
            body.push_str(&format!("&pattern={p}"));
        }
        self.post("/monitors", &body).await
    }

    async fn cleanup(self) {
        let _ = tokio::fs::remove_dir_all(self.dir).await;
    }
}

async fn alert_count(db: &SqlitePool) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM market_alerts")
        .fetch_one(db)
        .await
        .unwrap()
}

#[tokio::test]
async fn monitor_pages_require_login() {
    let (url, _fake) = start_fake("bullish-flag").await;
    let mut client = Client::new("login", &url).await;
    for uri in ["/monitors", "/monitors/1"] {
        let res = client.get(uri).await;
        assert_eq!(res.status, StatusCode::SEE_OTHER, "{uri}");
        assert_eq!(res.location.as_deref(), Some("/login"));
    }
    client.cleanup().await;
}

#[tokio::test]
async fn users_create_pause_edit_and_delete_monitors() {
    let (url, _fake) = start_fake("bullish-flag").await;
    let mut client = Client::new("crud", &url).await;
    client.register("trader@example.com").await;

    let id = client
        .create_monitor("ethusdt", "4h", &["double-top", "bullish-flag"])
        .await;
    let page = client.get(&format!("/monitors/{id}?msg=created")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("ETH/USDT · 4 hours"));
    assert!(page.body.contains("Monitor created."));
    assert!(page.body.contains(r#"value="double-top" checked"#));
    assert!(page.body.contains(r#"value="bullish-flag" checked"#));
    assert!(page.body.contains(r#"value="bearish-flag">"#));
    assert!(page.body.contains("Active"));

    let list = client.get("/monitors").await;
    assert!(list.body.contains("Double top, Bullish flag"));

    // One monitor per pair and timeframe.
    let duplicate = client
        .submit_monitor("ethusdt", "4h", &["bearish-flag"])
        .await;
    assert_eq!(duplicate.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        duplicate
            .body
            .contains("You already monitor ETH/USDT on 4 hours")
    );

    // Pause, then resume.
    let token = client.csrf(&format!("/monitors/{id}")).await;
    let paused = client
        .post(
            &format!("/monitors/{id}/toggle"),
            &format!("csrf_token={token}&active=false"),
        )
        .await;
    assert_eq!(
        paused.location.as_deref(),
        Some(&*format!("/monitors/{id}?msg=paused"))
    );
    let m = monitor::find_for_user(client.db(), id, 1)
        .await
        .unwrap()
        .unwrap();
    assert!(!m.active);
    client
        .post(
            &format!("/monitors/{id}/toggle"),
            &format!("csrf_token={token}&active=true"),
        )
        .await;
    assert!(
        monitor::find_for_user(client.db(), id, 1)
            .await
            .unwrap()
            .unwrap()
            .active
    );

    // Change patterns.
    let res = client
        .post(
            &format!("/monitors/{id}/patterns"),
            &format!("csrf_token={token}&pattern=symmetrical-triangle"),
        )
        .await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    let m = monitor::find_for_user(client.db(), id, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(m.pattern_kinds(), vec![PatternKind::SymmetricalTriangle]);
    let empty = client
        .post(
            &format!("/monitors/{id}/patterns"),
            &format!("csrf_token={token}"),
        )
        .await;
    assert_eq!(empty.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(empty.body.contains("Choose at least one pattern"));

    // Delete.
    let res = client
        .post(
            &format!("/monitors/{id}/delete"),
            &format!("csrf_token={token}"),
        )
        .await;
    assert_eq!(res.location.as_deref(), Some("/monitors?msg=deleted"));
    assert_eq!(
        client.get(&format!("/monitors/{id}")).await.status,
        StatusCode::NOT_FOUND
    );
    client.cleanup().await;
}

#[tokio::test]
async fn invalid_monitor_forms_are_rejected() {
    let (url, _fake) = start_fake("bullish-flag").await;
    let mut client = Client::new("invalid", &url).await;
    client.register("trader@example.com").await;
    let cases: &[(&str, &str, &[&str], &str)] = &[
        ("dogeusdt", "1h", &["double-top"], "Choose a trading pair"),
        ("btcusdt", "2h", &["double-top"], "Choose a trading pair"),
        ("btcusdt", "1h", &[], "Choose at least one pattern"),
        (
            "btcusdt",
            "1h",
            &["double-top", "cup-and-handle"],
            "Choose patterns from the list",
        ),
    ];
    for (symbol, interval, patterns, message) in cases {
        let res = client.submit_monitor(symbol, interval, patterns).await;
        assert_eq!(
            res.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{symbol} {interval}"
        );
        assert!(res.body.contains(message), "{message}");
    }
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM market_monitors")
        .fetch_one(client.db())
        .await
        .unwrap();
    assert_eq!(count, 0);

    // A form without a CSRF token is refused.
    let res = client
        .post("/monitors", "symbol=btcusdt&interval=1h&pattern=double-top")
        .await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
    client.cleanup().await;
}

#[tokio::test]
async fn monitors_and_alerts_are_private() {
    let (url, _fake) = start_fake("bullish-flag").await;
    let mut owner = Client::new("private", &url).await;
    owner.register("owner@example.com").await;
    let id = owner
        .create_monitor("btcusdt", "1h", &["bullish-flag"])
        .await;
    monitoring::run_once(owner.db(), &owner.state.market)
        .await
        .unwrap();
    assert!(alert_count(owner.db()).await > 0);

    let mut other = owner.other_session();
    other.register("other@example.com").await;
    assert_eq!(
        other.get(&format!("/monitors/{id}")).await.status,
        StatusCode::NOT_FOUND
    );
    let token = other.csrf("/monitors").await;
    for (uri, body) in [
        (
            format!("/monitors/{id}/toggle"),
            format!("csrf_token={token}&active=false"),
        ),
        (
            format!("/monitors/{id}/patterns"),
            format!("csrf_token={token}&pattern=double-top"),
        ),
        (
            format!("/monitors/{id}/delete"),
            format!("csrf_token={token}"),
        ),
    ] {
        assert_eq!(
            other.post(&uri, &body).await.status,
            StatusCode::NOT_FOUND,
            "{uri}"
        );
    }
    let list = other.get("/monitors").await;
    assert!(
        !list.body.contains("Bullish flag ·") && list.body.contains("No patterns detected yet")
    );
    let m = monitor::find_for_user(owner.db(), id, 1)
        .await
        .unwrap()
        .unwrap();
    assert!(m.active, "the other user's requests changed nothing");
    owner.cleanup().await;
}

#[tokio::test]
async fn evaluation_creates_one_alert_per_detection() {
    let (url, fake) = start_fake("bullish-flag").await;
    let mut client = Client::new("evaluate", &url).await;
    client.register("trader@example.com").await;
    let flag = client
        .create_monitor("btcusdt", "1h", &["bullish-flag"])
        .await;
    let other = client
        .create_monitor("ethusdt", "1h", &["double-bottom"])
        .await;
    let paused = client
        .create_monitor("solusdt", "1h", &["bullish-flag"])
        .await;
    monitor::set_active(client.db(), paused, 1, false)
        .await
        .unwrap();

    let report = monitoring::run_once(client.db(), &client.state.market)
        .await
        .unwrap();
    assert_eq!(report.monitors_evaluated, 2, "{report:?}");
    assert!(report.alerts_created >= 1, "{report:?}");
    let created = alert_count(client.db()).await;
    let patterns: Vec<String> = sqlx::query_scalar("SELECT DISTINCT pattern FROM market_alerts")
        .fetch_all(client.db())
        .await
        .unwrap();
    assert_eq!(
        patterns,
        vec!["bullish-flag".to_owned()],
        "only chosen patterns alert"
    );
    let requests = fake.requests.load(Ordering::SeqCst);

    // The same candles are not evaluated twice...
    let again = monitoring::run_once(client.db(), &client.state.market)
        .await
        .unwrap();
    assert_eq!(again.monitors_evaluated, 0);
    assert_eq!(
        fake.requests.load(Ordering::SeqCst),
        requests,
        "no fetch when nothing is due"
    );

    // ...and re-evaluating them (e.g. after a restart or a pattern change)
    // finds the same detection without alerting again.
    monitor::update_patterns(client.db(), flag, 1, &[PatternKind::BullishFlag])
        .await
        .unwrap();
    let repeat = monitoring::run_once(client.db(), &client.state.market)
        .await
        .unwrap();
    assert_eq!(repeat.monitors_evaluated, 1);
    assert_eq!(repeat.alerts_created, 0);
    assert_eq!(alert_count(client.db()).await, created);

    // The detection is shown on the monitor page with when it was found.
    let page = client.get(&format!("/monitors/{flag}")).await;
    assert!(page.body.contains("Bullish flag"));
    assert!(page.body.contains("Detected 20"), "a detection time");
    assert!(page.body.contains(r#"href="/markets/btcusdt?interval=1h""#));
    let quiet = client.get(&format!("/monitors/{other}")).await;
    assert!(quiet.body.contains("Nothing detected yet"));
    assert!(quiet.body.contains("last checked"));
    client.cleanup().await;
}

#[tokio::test]
async fn evaluation_survives_a_restart_without_duplicate_alerts() {
    let (url, _fake) = start_fake("double-top").await;
    let mut client = Client::new("restart", &url).await;
    client.register("trader@example.com").await;
    let id = client
        .create_monitor("btcusdt", "15m", &["double-top"])
        .await;
    monitoring::run_once(client.db(), &client.state.market)
        .await
        .unwrap();
    let before = alert_count(client.db()).await;
    assert!(before > 0);

    // A fresh process: new pool and empty market cache, same database. The
    // monitor's progress was stored, so nothing is due.
    let config = config(&client.dir, &url);
    let pool = db::connect(&config.database_url).await.unwrap();
    let market = MarketData::new(config.binance_rest_url.clone(), false).unwrap();
    let report = monitoring::run_once(&pool, &market).await.unwrap();
    assert_eq!(report.monitors_evaluated, 0);
    // Forcing a re-evaluation still produces no duplicates.
    monitor::set_active(&pool, id, 1, true).await.unwrap();
    let report = monitoring::run_once(&pool, &market).await.unwrap();
    assert_eq!((report.monitors_evaluated, report.alerts_created), (1, 0));
    assert_eq!(alert_count(&pool).await, before);
    pool.close().await;
    client.cleanup().await;
}

#[tokio::test]
async fn binance_outage_is_recorded_and_retried() {
    let (url, fake) = start_fake("bullish-flag").await;
    fake.down.store(true, Ordering::SeqCst);
    let mut client = Client::new("outage", &url).await;
    client.register("trader@example.com").await;
    let id = client
        .create_monitor("btcusdt", "1h", &["bullish-flag"])
        .await;

    let report = monitoring::run_once(client.db(), &client.state.market)
        .await
        .unwrap();
    assert_eq!(report.failures, 1);
    assert_eq!(alert_count(client.db()).await, 0);
    let page = client.get(&format!("/monitors/{id}")).await;
    assert!(page.body.contains("Market data was unavailable"));

    // Still due, so the next pass tries again and clears the error.
    fake.down.store(false, Ordering::SeqCst);
    let report = monitoring::run_once(client.db(), &client.state.market)
        .await
        .unwrap();
    assert_eq!(report.monitors_evaluated, 1);
    let m = monitor::find_for_user(client.db(), id, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(m.last_error, None);
    assert!(m.last_candle_time.is_some());
    client.cleanup().await;
}

#[tokio::test]
async fn developing_alerts_are_upgraded_not_duplicated() {
    let (url, _fake) = start_fake("bullish-flag").await;
    let mut client = Client::new("upgrade", &url).await;
    client.register("trader@example.com").await;
    let id = client
        .create_monitor("btcusdt", "1h", &["double-top"])
        .await;
    let m = monitor::find_for_user(client.db(), id, 1)
        .await
        .unwrap()
        .unwrap();

    let developing = NewAlert {
        pattern: PatternKind::DoubleTop,
        confirmed: false,
        score: 60,
        occurrence_time: 1_000,
        start_time: 1_000,
        end_time: 10_000,
        breakout_time: None,
        breakout_price: None,
        summary: "Score 60/100 (Moderate). Peak 1 100.00.".into(),
    };
    assert_eq!(
        monitor::record_alert(client.db(), &m, &developing)
            .await
            .unwrap(),
        Recorded::Created
    );
    assert_eq!(
        monitor::record_alert(client.db(), &m, &developing)
            .await
            .unwrap(),
        Recorded::Duplicate
    );

    let confirmed = NewAlert {
        confirmed: true,
        score: 72,
        end_time: 12_000,
        breakout_time: Some(12_000),
        breakout_price: Some(95.5),
        ..developing.clone()
    };
    assert_eq!(
        monitor::record_alert(client.db(), &m, &confirmed)
            .await
            .unwrap(),
        Recorded::Confirmed
    );
    assert_eq!(
        monitor::record_alert(client.db(), &m, &confirmed)
            .await
            .unwrap(),
        Recorded::Duplicate
    );
    // The same shape found again with a slightly shifted first point is
    // still the same occurrence.
    let shifted = NewAlert {
        occurrence_time: 2_000,
        start_time: 2_000,
        ..confirmed.clone()
    };
    assert_eq!(
        monitor::record_alert(client.db(), &m, &shifted)
            .await
            .unwrap(),
        Recorded::Duplicate
    );
    // A later, separate occurrence is a new alert.
    let later = NewAlert {
        occurrence_time: 50_000,
        start_time: 50_000,
        end_time: 60_000,
        ..developing.clone()
    };
    assert_eq!(
        monitor::record_alert(client.db(), &m, &later)
            .await
            .unwrap(),
        Recorded::Created
    );
    assert_eq!(alert_count(client.db()).await, 2);

    let page = client.get(&format!("/monitors/{id}")).await;
    assert!(page.body.contains("Confirmed"));
    assert!(page.body.contains("Breakout close 95.50"));
    assert!(page.body.contains("Developing when detected"));
    client.cleanup().await;
}

#[tokio::test]
async fn alert_text_is_escaped() {
    let (url, _fake) = start_fake("bullish-flag").await;
    let mut client = Client::new("escape", &url).await;
    client.register("trader@example.com").await;
    let id = client
        .create_monitor("btcusdt", "1h", &["double-top"])
        .await;
    let m = monitor::find_for_user(client.db(), id, 1)
        .await
        .unwrap()
        .unwrap();
    let alert = NewAlert {
        pattern: PatternKind::DoubleTop,
        confirmed: false,
        score: 50,
        occurrence_time: 0,
        start_time: 0,
        end_time: 1,
        breakout_time: None,
        breakout_price: None,
        summary: "<script>alert(1)</script>".into(),
    };
    monitor::record_alert(client.db(), &m, &alert)
        .await
        .unwrap();
    let page = client.get(&format!("/monitors/{id}")).await;
    assert!(!page.body.contains("<script>alert(1)</script>"));
    assert!(page.body.contains("alert(1)"), "the text is shown, escaped");
    client.cleanup().await;
}

#[tokio::test]
async fn background_monitoring_stops_on_shutdown() {
    let (url, _fake) = start_fake("bullish-flag").await;
    let client = Client::new("shutdown", &url).await;
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(monitoring::run(
        client.db().clone(),
        client.state.market.clone(),
        stop_rx,
    ));
    tokio::time::sleep(Duration::from_millis(100)).await;
    stop_tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("stops promptly")
        .unwrap();
    client.cleanup().await;
}
