//! Market data: the Binance REST client, cache, WebSocket stream and the
//! market pages, all against local stand-ins for Binance. No test talks to
//! the real Binance API.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::{IntoResponse, Response as AxumResponse};
use axum::routing::get;
use chartmind::config::Config;
use chartmind::market::{Interval, MarketData, MarketError, Symbol, now_millis};
use chartmind::{AppState, db, routes};
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;
use url::Url;

const PASSWORD: &str = "correct horse battery";

// ---------------------------------------------------------------------------
// A stand-in for Binance's REST API.

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Normal,
    RateLimited,
    Down,
}

#[derive(Clone)]
struct FakeRest {
    mode: Arc<Mutex<Mode>>,
    kline_requests: Arc<AtomicUsize>,
    price_requests: Arc<AtomicUsize>,
    queries: Arc<Mutex<Vec<String>>>,
    /// When set, the forming candle ends this many milliseconds from now.
    forming_ends_in: Arc<Mutex<Option<i64>>>,
}

/// Candles ending with one still forming, like Binance returns.
fn fake_klines(interval_ms: i64, count: i64, forming_ends_in: Option<i64>) -> serde_json::Value {
    let last_open = match forming_ends_in {
        Some(ms) => now_millis() + ms - interval_ms,
        None => now_millis().div_euclid(interval_ms) * interval_ms,
    };
    let rows: Vec<serde_json::Value> = (0..count)
        .map(|n| {
            let open_time = last_open - (count - 1 - n) * interval_ms;
            let base = 100.0 + (n as f64 * 0.7).sin() * 10.0 + n as f64 * 0.1;
            let (open, close) = (base, base + (n as f64 * 1.3).cos());
            serde_json::json!([
                open_time,
                format!("{open:.2}"),
                format!("{:.2}", open.max(close) + 1.0),
                format!("{:.2}", open.min(close) - 1.0),
                format!("{close:.2}"),
                "12.5",
                open_time + interval_ms - 1,
                "0",
                10,
                "0",
                "0",
                "0"
            ])
        })
        .collect();
    serde_json::Value::Array(rows)
}

async fn fake_klines_handler(
    State(fake): State<FakeRest>,
    Query(query): Query<BTreeMap<String, String>>,
) -> AxumResponse {
    fake.kline_requests.fetch_add(1, Ordering::SeqCst);
    fake.queries.lock().unwrap().push(format!("{query:?}"));
    match *fake.mode.lock().unwrap() {
        Mode::RateLimited => {
            return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "30")], "{}").into_response();
        }
        Mode::Down => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Mode::Normal => {}
    }
    let interval = Interval::parse(&query["interval"]).expect("valid interval");
    let limit: i64 = query["limit"].parse().unwrap();
    (
        [("x-mbx-used-weight-1m", "12")],
        axum::Json(fake_klines(
            interval.millis(),
            limit.min(60),
            *fake.forming_ends_in.lock().unwrap(),
        )),
    )
        .into_response()
}

async fn fake_price_handler(
    State(fake): State<FakeRest>,
    Query(query): Query<BTreeMap<String, String>>,
) -> AxumResponse {
    fake.price_requests.fetch_add(1, Ordering::SeqCst);
    if *fake.mode.lock().unwrap() != Mode::Normal {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    axum::Json(serde_json::json!({ "symbol": query["symbol"], "price": "43125.50000000" }))
        .into_response()
}

async fn start_fake_rest() -> (Url, FakeRest) {
    let fake = FakeRest {
        mode: Arc::new(Mutex::new(Mode::Normal)),
        kline_requests: Arc::default(),
        price_requests: Arc::default(),
        queries: Arc::default(),
        forming_ends_in: Arc::default(),
    };
    let app = Router::new()
        .route("/api/v3/klines", get(fake_klines_handler))
        .route("/api/v3/ticker/price", get(fake_price_handler))
        .with_state(fake.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, fake)
}

// ---------------------------------------------------------------------------
// A stand-in for Binance's WebSocket API. Each connection receives the
// messages in `script`, then is closed, so the client must reconnect.

struct FakeStream {
    url: Url,
    connections: Arc<AtomicU32>,
    subscriptions: Arc<Mutex<Vec<String>>>,
}

fn kline_event(symbol: &str, interval: &str, open_time: i64, close: f64, closed: bool) -> String {
    let ms = Interval::parse(interval).unwrap().millis();
    serde_json::json!({
        "e": "kline", "E": now_millis(), "s": symbol,
        "k": {
            "t": open_time, "T": open_time + ms - 1, "s": symbol, "i": interval,
            "o": "100.00", "h": format!("{:.2}", close.max(100.0) + 5.0),
            "l": format!("{:.2}", close.min(100.0) - 5.0), "c": format!("{close:.2}"),
            "v": "3.5", "x": closed
        }
    })
    .to_string()
}

async fn start_fake_stream(script: Vec<String>) -> FakeStream {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("ws://{}/ws", listener.local_addr().unwrap())).unwrap();
    let connections = Arc::new(AtomicU32::new(0));
    let subscriptions = Arc::new(Mutex::new(Vec::new()));
    let (conns, subs) = (connections.clone(), subscriptions.clone());
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            conns.fetch_add(1, Ordering::SeqCst);
            let script = script.clone();
            let subs = subs.clone();
            tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                if let Some(Ok(Message::Text(text))) = ws.next().await {
                    subs.lock().unwrap().push(text.to_string());
                    let _ = ws.send(Message::text(r#"{"result":null,"id":1}"#)).await;
                }
                for message in script {
                    let _ = ws.send(Message::text(message)).await;
                }
                // Give the client time to read, then hang up.
                tokio::time::sleep(Duration::from_millis(200)).await;
                let _ = ws.close(None).await;
            });
        }
    });
    FakeStream {
        url,
        connections,
        subscriptions,
    }
}

async fn wait_for(what: &str, mut condition: impl FnMut() -> bool) {
    for _ in 0..100 {
        if condition() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

// ---------------------------------------------------------------------------
// Service tests.

#[tokio::test]
async fn candles_are_fetched_once_and_cached() {
    let (url, fake) = start_fake_rest().await;
    let market = MarketData::new(url, false).unwrap();

    let first = market.candles(Symbol::BtcUsdt, Interval::H1).await.unwrap();
    let second = market.candles(Symbol::BtcUsdt, Interval::H1).await.unwrap();
    assert_eq!(
        fake.kline_requests.load(Ordering::SeqCst),
        1,
        "second call uses the cache"
    );
    assert_eq!(first.klines.len(), 60);
    assert_eq!(
        first.closed().len(),
        59,
        "the newest candle is still forming"
    );
    assert!(first.forming().is_some());
    assert_eq!(second.klines, first.klines);

    // A different market is a separate cache entry.
    market.candles(Symbol::EthUsdt, Interval::M5).await.unwrap();
    assert_eq!(fake.kline_requests.load(Ordering::SeqCst), 2);
    let queries = fake.queries.lock().unwrap().join("\n");
    assert!(queries.contains("\"symbol\": \"ETHUSDT\""), "{queries}");
    assert!(queries.contains("\"interval\": \"5m\""), "{queries}");
    assert!(queries.contains("\"limit\": \"500\""), "{queries}");
}

#[tokio::test]
async fn history_is_refetched_once_the_forming_candle_ends() {
    let (url, fake) = start_fake_rest().await;
    *fake.forming_ends_in.lock().unwrap() = Some(300);
    let market = MarketData::new(url, false).unwrap();

    let first = market.candles(Symbol::BtcUsdt, Interval::M1).await.unwrap();
    let forming = *first.forming().unwrap();
    // Within the cache lifetime, but after the forming candle has ended
    // (plus the settle margin): its values are not final, so refetch.
    tokio::time::sleep(Duration::from_millis(2000)).await;
    *fake.forming_ends_in.lock().unwrap() = None;
    let second = market.candles(Symbol::BtcUsdt, Interval::M1).await.unwrap();
    assert_eq!(fake.kline_requests.load(Ordering::SeqCst), 2);
    assert!(second.closed().last().unwrap().open_time > forming.open_time - 60_000);
    assert!(second.closed().iter().all(|k| k.closed));
}

#[tokio::test]
async fn concurrent_requests_share_one_fetch() {
    let (url, fake) = start_fake_rest().await;
    let market = MarketData::new(url, false).unwrap();
    let calls = (0..8).map(|_| market.candles(Symbol::SolUsdt, Interval::M15));
    for result in futures_util::future::join_all(calls).await {
        result.unwrap();
    }
    assert_eq!(fake.kline_requests.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn rate_limits_pause_further_requests() {
    let (url, fake) = start_fake_rest().await;
    *fake.mode.lock().unwrap() = Mode::RateLimited;
    let market = MarketData::new(url, false).unwrap();

    let err = market
        .candles(Symbol::BtcUsdt, Interval::H1)
        .await
        .unwrap_err();
    assert_eq!(
        err,
        MarketError::RateLimited {
            retry_after_secs: 30
        }
    );

    // Even once Binance recovers, nothing is sent until Retry-After passes.
    *fake.mode.lock().unwrap() = Mode::Normal;
    let err = market
        .candles(Symbol::EthUsdt, Interval::H1)
        .await
        .unwrap_err();
    assert!(matches!(err, MarketError::RateLimited { .. }), "{err:?}");
    assert!(matches!(
        market.price(Symbol::BtcUsdt).await,
        Err(MarketError::RateLimited { .. })
    ));
    assert_eq!(fake.kline_requests.load(Ordering::SeqCst), 1);
    assert_eq!(fake.price_requests.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn prices_are_cached_briefly() {
    let (url, fake) = start_fake_rest().await;
    let market = MarketData::new(url, false).unwrap();
    let quote = market.price(Symbol::BtcUsdt).await.unwrap();
    assert_eq!(quote.price, 43125.5);
    market.price(Symbol::BtcUsdt).await.unwrap();
    assert_eq!(fake.price_requests.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn unreachable_binance_is_a_network_error() {
    // Bind and drop a listener to get a port nothing listens on.
    let port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let market = MarketData::new(
        Url::parse(&format!("http://127.0.0.1:{port}")).unwrap(),
        false,
    )
    .unwrap();
    let err = market
        .candles(Symbol::BtcUsdt, Interval::H1)
        .await
        .unwrap_err();
    assert!(matches!(err, MarketError::Network(_)), "{err:?}");
}

#[tokio::test]
async fn stream_subscribes_updates_candles_and_reconnects() {
    let (rest_url, _fake) = start_fake_rest().await;
    let market = MarketData::new(rest_url, true).unwrap();
    // Load history first so the live candle can be merged into it.
    let before = market.candles(Symbol::BtcUsdt, Interval::H1).await.unwrap();
    let forming = *before.forming().unwrap();

    let stream = start_fake_stream(vec![
        // An unsupported pair is ignored.
        kline_event("DOGEUSDT", "1h", forming.open_time, 1.0, false),
        kline_event("BTCUSDT", "1h", forming.open_time, 123.45, false),
        kline_event(
            "BTCUSDT",
            "1m",
            now_millis().div_euclid(60_000) * 60_000,
            121.0,
            false,
        ),
    ])
    .await;
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let task = market.spawn_stream(stream.url.clone(), stop_rx);

    wait_for("a live candle", || {
        market
            .live_store()
            .get(Symbol::BtcUsdt, Interval::H1, Duration::from_secs(30))
            .is_some()
    })
    .await;
    let subscription = stream.subscriptions.lock().unwrap()[0].clone();
    assert!(subscription.contains("\"SUBSCRIBE\""), "{subscription}");
    assert!(subscription.contains("btcusdt@kline_1h"), "{subscription}");
    assert!(subscription.contains("solusdt@kline_1d"), "{subscription}");

    // The live update replaces the forming candle in the cached history.
    let after = market.candles(Symbol::BtcUsdt, Interval::H1).await.unwrap();
    assert!(after.live);
    assert_eq!(after.forming().unwrap().close, 123.45);
    assert_eq!(after.klines.len(), before.klines.len());
    // The 1-minute stream doubles as the live price.
    assert_eq!(market.price(Symbol::BtcUsdt).await.unwrap().price, 121.0);

    // The fake server hangs up after each script; the client reconnects.
    wait_for("a reconnect", || {
        stream.connections.load(Ordering::SeqCst) >= 2
    })
    .await;

    stop_tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("stream stops promptly on shutdown")
        .unwrap();
    assert!(!market.stream_status().connected);
}

// ---------------------------------------------------------------------------
// Page tests.

struct Response {
    status: StatusCode,
    location: Option<String>,
    headers: HeaderMap,
    body: String,
}

struct Client {
    app: Router,
    dir: PathBuf,
    cookies: BTreeMap<String, String>,
}

impl Client {
    async fn new(name: &str, rest_url: &Url) -> Self {
        let dir =
            std::env::temp_dir().join(format!("chartmind-markets-{}-{name}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&dir).await;
        let database_url = format!("sqlite://{}", dir.join("test.db").display());
        let rest = rest_url.to_string();
        let config = Config::from_lookup(|key| match key {
            "APP_HOST" => Some("127.0.0.1".into()),
            "APP_PORT" => Some("3000".into()),
            "DATABASE_URL" => Some(database_url.clone()),
            "UPLOAD_DIR" => Some(dir.join("uploads").display().to_string()),
            "BINANCE_REST_URL" => Some(rest.clone()),
            "BINANCE_LIVE_UPDATES" => Some("false".into()),
            _ => None,
        })
        .unwrap();
        let pool = db::connect(&config.database_url).await.unwrap();
        let state = AppState::new(pool, config).unwrap();
        let static_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("static");
        Client {
            app: routes::router(state, &static_dir),
            dir,
            cookies: BTreeMap::new(),
        }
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
        let headers = response.headers().clone();
        for cookie in headers.get_all(header::SET_COOKIE) {
            let cookie = cookie.to_str().unwrap();
            let (name, value) = cookie.split(';').next().unwrap().split_once('=').unwrap();
            self.cookies.insert(name.to_owned(), value.to_owned());
        }
        let location = headers
            .get(header::LOCATION)
            .map(|v| v.to_str().unwrap().to_owned());
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        Response {
            status,
            location,
            headers,
            body: String::from_utf8_lossy(&bytes).into_owned(),
        }
    }

    async fn get(&mut self, uri: &str) -> Response {
        self.send(Request::get(uri).body(Body::empty()).unwrap())
            .await
    }

    async fn register(&mut self) {
        let page = self.get("/register").await;
        let marker = r#"name="csrf_token" value=""#;
        let start = page.body.find(marker).unwrap() + marker.len();
        let token = page.body[start..start + 64].to_owned();
        let body = format!(
            "email=trader%40example.com&password={pw}&password_confirm={pw}&csrf_token={token}",
            pw = PASSWORD.replace(' ', "+"),
        );
        let res = self
            .send(
                Request::post("/register")
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await;
        assert_eq!(res.status, StatusCode::SEE_OTHER, "{}", res.body);
    }

    async fn cleanup(self) {
        let _ = tokio::fs::remove_dir_all(self.dir).await;
    }
}

#[tokio::test]
async fn market_pages_require_login() {
    let (url, fake) = start_fake_rest().await;
    let mut client = Client::new("login", &url).await;
    for uri in [
        "/markets",
        "/markets/btcusdt",
        "/markets/btcusdt/latest",
        "/markets/btcusdt/chart",
    ] {
        let res = client.get(uri).await;
        assert_eq!(res.status, StatusCode::SEE_OTHER, "{uri}");
        assert_eq!(res.location.as_deref(), Some("/login"), "{uri}");
    }
    assert_eq!(fake.kline_requests.load(Ordering::SeqCst), 0);
    client.cleanup().await;
}

#[tokio::test]
async fn markets_index_and_pair_page_show_binance_data() {
    let (url, _fake) = start_fake_rest().await;
    let mut client = Client::new("pages", &url).await;
    client.register().await;

    let index = client.get("/markets").await;
    assert_eq!(index.status, StatusCode::OK);
    for pair in ["BTC/USDT", "ETH/USDT", "SOL/USDT"] {
        assert!(index.body.contains(pair), "{pair}");
    }
    assert!(index.body.contains("43125.50"));
    assert!(index.body.contains("Live updates are turned off"));

    let page = client.get("/markets/btcusdt?interval=15m").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert!(page.body.contains("BTC/USDT"));
    assert!(page.body.contains("15 minutes candles"));
    assert!(page.body.contains(r#"<svg class="candle-chart""#));
    assert!(page.body.contains("Still forming"));
    assert!(
        page.body
            .contains(r#"href="/markets/btcusdt?interval=15m" aria-current="page""#)
    );
    assert!(page.body.contains("/static/js/market.js"));
    // The default interval is one hour.
    let default = client.get("/markets/ethusdt").await;
    assert!(default.body.contains("1 hour candles"));

    let latest = client.get("/markets/btcusdt/latest?interval=15m").await;
    assert_eq!(latest.status, StatusCode::OK);
    assert!(
        latest.headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("application/json")
    );
    let json: serde_json::Value = serde_json::from_str(&latest.body).unwrap();
    assert_eq!(json["price"], "43125.50");
    assert!(json["forming"]["close"].is_string());
    assert!(json["last_closed_open_time"].as_i64().unwrap() > 0);

    let fragment = client.get("/markets/btcusdt/chart?interval=15m").await;
    assert_eq!(fragment.status, StatusCode::OK);
    assert!(fragment.body.starts_with("<div data-last-closed=\""));
    assert!(!fragment.body.contains("<html"));

    let script = client.get("/static/js/market.js").await;
    assert_eq!(script.status, StatusCode::OK);
    client.cleanup().await;
}

#[tokio::test]
async fn unsupported_pairs_and_intervals_never_reach_binance() {
    let (url, fake) = start_fake_rest().await;
    let mut client = Client::new("validation", &url).await;
    client.register().await;
    for uri in [
        "/markets/dogeusdt",
        "/markets/BTC%2FUSDT",
        "/markets/btcusdt%26limit%3D5",
        "/markets/btcusdt?interval=2h",
        "/markets/btcusdt?interval=1h%26limit%3D1000",
        "/markets/btcusdt/latest?interval=1w",
    ] {
        let res = client.get(uri).await;
        assert_eq!(res.status, StatusCode::NOT_FOUND, "{uri}");
    }
    assert_eq!(fake.kline_requests.load(Ordering::SeqCst), 0);
    assert_eq!(fake.price_requests.load(Ordering::SeqCst), 0);
    client.cleanup().await;
}

#[tokio::test]
async fn binance_outage_shows_a_friendly_message() {
    let (url, fake) = start_fake_rest().await;
    *fake.mode.lock().unwrap() = Mode::Down;
    let mut client = Client::new("outage", &url).await;
    client.register().await;

    let page = client.get("/markets/solusdt").await;
    assert_eq!(page.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        page.body.contains("Binance could not be reached"),
        "{}",
        page.body
    );
    assert!(
        !page.body.contains("status 503"),
        "raw errors are not shown"
    );

    let index = client.get("/markets").await;
    assert_eq!(index.status, StatusCode::OK);
    assert!(index.body.contains("Price unavailable"));

    let latest = client.get("/markets/solusdt/latest").await;
    assert_eq!(latest.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(latest.body.contains("\"error\""));
    client.cleanup().await;
}
