//! Pattern scanner pages: CSV uploads, samples, validation and escaping.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use chartmind::config::Config;
use chartmind::patterns::samples;
use chartmind::services::candle_csv;
use chartmind::{AppState, db, routes};
use tower::ServiceExt;

const PASSWORD: &str = "correct horse battery";
const BOUNDARY: &str = "chartmind-pattern-boundary";

struct Response {
    status: StatusCode,
    location: Option<String>,
    headers: axum::http::HeaderMap,
    body: String,
}

struct Client {
    app: Router,
    dir: PathBuf,
    cookies: BTreeMap<String, String>,
}

impl Client {
    async fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("chartmind-patterns-{}-{name}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&dir).await;
        let database_url = format!("sqlite://{}", dir.join("test.db").display());
        let config = Config::from_lookup(|key| match key {
            "APP_HOST" => Some("127.0.0.1".into()),
            "APP_PORT" => Some("3000".into()),
            "DATABASE_URL" => Some(database_url.clone()),
            "UPLOAD_DIR" => Some(dir.join("uploads").display().to_string()),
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

    async fn csrf(&mut self, uri: &str) -> String {
        let page = self.get(uri).await;
        let marker = r#"name="csrf_token" value=""#;
        let start = page.body.find(marker).expect("page has a CSRF field") + marker.len();
        page.body[start..start + 64].to_owned()
    }

    async fn register(&mut self) {
        let token = self.csrf("/register").await;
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

    /// Posts the scanner form. `file` is `(file name, contents)`.
    async fn scan_with_token(
        &mut self,
        token: &str,
        sample: &str,
        file: Option<(&str, &[u8])>,
    ) -> Response {
        let mut body = Vec::new();
        let mut text_field = |name: &str, value: &str| {
            body.extend_from_slice(
                format!(
                    "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
                )
                .as_bytes(),
            );
        };
        text_field("csrf_token", token);
        text_field("sample", sample);
        let (file_name, bytes) = file.unwrap_or(("", b""));
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"candles\"; filename=\"{file_name}\"\r\nContent-Type: text/csv\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
        self.send(
            Request::post("/patterns")
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={BOUNDARY}"),
                )
                .body(Body::from(body))
                .unwrap(),
        )
        .await
    }

    async fn scan(&mut self, sample: &str, file: Option<(&str, &[u8])>) -> Response {
        let token = self.csrf("/patterns").await;
        self.scan_with_token(&token, sample, file).await
    }

    async fn cleanup(self) {
        let _ = tokio::fs::remove_dir_all(self.dir).await;
    }
}

fn sample_csv(slug: &str) -> String {
    let sample = samples::find(slug).unwrap();
    candle_csv::to_csv(&sample.times(), &sample.candles())
}

#[tokio::test]
async fn scanner_requires_sign_in() {
    let mut client = Client::new("signin").await;
    let res = client.get("/patterns").await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    assert_eq!(res.location.as_deref(), Some("/login"));
    let res = client.get("/patterns/samples/double-top.csv").await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    client.cleanup().await;
}

#[tokio::test]
async fn form_lists_patterns_samples_and_format() {
    let mut client = Client::new("form").await;
    client.register().await;
    let res = client.get("/patterns").await;
    assert_eq!(res.status, StatusCode::OK);
    for name in [
        "Double top",
        "Double bottom",
        "Head and shoulders",
        "Inverse head and shoulders",
        "Ascending triangle",
        "Descending triangle",
        "Symmetrical triangle",
        "Bullish flag",
        "Bearish flag",
    ] {
        assert!(res.body.contains(name), "missing {name}");
    }
    assert!(res.body.contains(r#"<option value="double-top">"#));
    assert!(
        res.body
            .contains(r#"href="/patterns/samples/bearish-flag.csv""#)
    );
    assert!(res.body.contains("do not predict future prices"));

    // The dashboard and menu link to the scanner.
    let dashboard = client.get("/dashboard").await;
    assert!(dashboard.body.contains(r#"href="/patterns""#));
    client.cleanup().await;
}

#[tokio::test]
async fn scanning_a_sample_shows_the_confirmed_pattern() {
    let mut client = Client::new("sample").await;
    client.register().await;
    let res = client.scan("head-and-shoulders", None).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    let body = &res.body;
    assert!(body.contains("Sample: Head and shoulders"));
    assert!(body.contains(r#"<span class="pattern-number">1</span> Head and shoulders"#));
    assert!(body.contains(">Confirmed<"));
    assert!(body.contains("Traditionally read as bearish"));
    assert!(body.contains("Left shoulder") && body.contains("Right shoulder"));
    assert!(body.contains("Breakout close"));
    assert!(body.contains("How the score of"));
    assert!(body.contains("Matching shoulders"));
    // Overview chart plus one close-up, each with its own clip path.
    assert_eq!(body.matches(r#"class="candle-chart""#).count(), 2);
    assert!(body.contains(r#"clip-path="url(#clip-pattern-1)""#));
    assert!(body.contains("not forecasts"));
    client.cleanup().await;
}

#[tokio::test]
async fn uploaded_csv_is_scanned() {
    let mut client = Client::new("upload").await;
    client.register().await;
    let csv = sample_csv("ascending-triangle");
    // A file takes priority over the sample field.
    let res = client
        .scan("double-top", Some(("btc-1h.csv", csv.as_bytes())))
        .await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    assert!(res.body.contains("btc-1h.csv · 48 candles"));
    assert!(res.body.contains("Ascending triangle"));
    assert!(res.body.contains("Flat resistance"));
    assert!(!res.body.contains("Sample: Double top"));
    client.cleanup().await;
}

#[tokio::test]
async fn invalid_csv_is_explained() {
    let mut client = Client::new("invalid").await;
    client.register().await;

    let mut csv = sample_csv("double-top");
    csv.push_str("2026-01-03 00:00,100,99,98,99.5\n");
    let res = client.scan("", Some(("bad.csv", csv.as_bytes()))).await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        res.body
            .contains("Line 32: high is below the open, close or low"),
        "{}",
        res.body
    );

    let res = client
        .scan("", Some(("short.csv", b"10,12,9,11\n10,12,9,11\n")))
        .await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(res.body.contains("At least 20 candle rows are needed"));

    let res = client.scan("", None).await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        res.body
            .contains("Choose a CSV file or one of the samples.")
    );

    let res = client.scan("../../etc/passwd", None).await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(res.body.contains("Choose one of the listed samples."));
    client.cleanup().await;
}

#[tokio::test]
async fn oversized_csv_is_rejected() {
    let mut client = Client::new("oversized").await;
    client.register().await;
    let big = "10,12,9,11\n".repeat(60_000);
    let res = client.scan("", Some(("big.csv", big.as_bytes()))).await;
    assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(res.body.contains("larger than 512 KB"));
    client.cleanup().await;
}

#[tokio::test]
async fn scan_needs_a_valid_csrf_token() {
    let mut client = Client::new("csrf").await;
    client.register().await;
    let res = client
        .scan_with_token(&"0".repeat(64), "double-top", None)
        .await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
    client.cleanup().await;
}

#[tokio::test]
async fn file_names_and_time_labels_are_escaped() {
    let mut client = Client::new("escape").await;
    client.register().await;
    let sample = samples::find("double-top").unwrap();
    let times: Vec<String> = (0..sample.candles().len())
        .map(|i| format!("<b>t{i}</b>"))
        .collect();
    let csv = candle_csv::to_csv(&times, &sample.candles());
    let res = client
        .scan(
            "",
            Some(("<img src=x onerror=alert(1)>.csv", csv.as_bytes())),
        )
        .await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    assert!(!res.body.contains("<b>t"));
    assert!(res.body.contains("&#60;b&#62;t0&#60;/b&#62;"));
    assert!(!res.body.contains("<img src=x"));
    assert!(
        res.body
            .contains("&#60;img src=x onerror=alert(1)&#62;.csv")
    );
    client.cleanup().await;
}

#[tokio::test]
async fn data_without_patterns_says_so() {
    let mut client = Client::new("none").await;
    client.register().await;
    let csv = "10,10,10,10\n".repeat(50);
    let res = client.scan("", Some(("flat.csv", csv.as_bytes()))).await;
    assert_eq!(res.status, StatusCode::OK);
    assert!(res.body.contains("No patterns found"));
    assert_eq!(res.body.matches(r#"class="candle-chart""#).count(), 1);
    client.cleanup().await;
}

#[tokio::test]
async fn samples_download_as_csv() {
    let mut client = Client::new("download").await;
    client.register().await;
    let res = client.get("/patterns/samples/bullish-flag.csv").await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(
        res.headers.get(header::CONTENT_TYPE).unwrap(),
        "text/csv; charset=utf-8"
    );
    assert_eq!(
        res.headers.get(header::CONTENT_DISPOSITION).unwrap(),
        "attachment; filename=\"bullish-flag.csv\""
    );
    assert!(res.body.starts_with("time,open,high,low,close\n"));
    assert_eq!(
        candle_csv::parse(res.body.as_bytes())
            .unwrap()
            .candles
            .len(),
        36
    );

    assert_eq!(
        client.get("/patterns/samples/nope.csv").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client.get("/patterns/samples/bullish-flag").await.status,
        StatusCode::NOT_FOUND
    );
    client.cleanup().await;
}
