//! Pattern scanner pages: CSV uploads, samples, validation and escaping.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chartmind::patterns::samples;
use chartmind::services::candle_csv;

use common::{Client, Response};

const BOUNDARY: &str = "chartmind-pattern-boundary";

trait ScanClient {
    async fn scan_with_token(
        &mut self,
        token: &str,
        sample: &str,
        file: Option<(&str, &[u8])>,
    ) -> Response;
    async fn scan(&mut self, sample: &str, file: Option<(&str, &[u8])>) -> Response;
}

impl ScanClient for Client {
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
}

fn sample_csv(slug: &str) -> String {
    let sample = samples::find(slug).unwrap();
    candle_csv::to_csv(&sample.times(), &sample.candles())
}

#[tokio::test]
async fn scanner_requires_sign_in() {
    let mut client = Client::new("patterns-signin", &[]).await;
    let res = client.get("/patterns").await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    assert_eq!(res.location.as_deref(), Some("/login"));
    let res = client.get("/patterns/samples/double-top.csv").await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    client.cleanup().await;
}

#[tokio::test]
async fn form_lists_patterns_samples_and_format() {
    let mut client = Client::new("patterns-form", &[]).await;
    client.register("trader@example.com").await;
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
    let mut client = Client::new("patterns-sample", &[]).await;
    client.register("trader@example.com").await;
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
    let mut client = Client::new("patterns-upload", &[]).await;
    client.register("trader@example.com").await;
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
    let mut client = Client::new("patterns-invalid", &[]).await;
    client.register("trader@example.com").await;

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
    let mut client = Client::new("patterns-oversized", &[]).await;
    client.register("trader@example.com").await;
    let big = "10,12,9,11\n".repeat(60_000);
    let res = client.scan("", Some(("big.csv", big.as_bytes()))).await;
    assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(res.body.contains("larger than 512 KB"));
    client.cleanup().await;
}

#[tokio::test]
async fn scan_needs_a_valid_csrf_token() {
    let mut client = Client::new("patterns-csrf", &[]).await;
    client.register("trader@example.com").await;
    let res = client
        .scan_with_token(&"0".repeat(64), "double-top", None)
        .await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
    client.cleanup().await;
}

#[tokio::test]
async fn file_names_and_time_labels_are_escaped() {
    let mut client = Client::new("patterns-escape", &[]).await;
    client.register("trader@example.com").await;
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
    let mut client = Client::new("patterns-none", &[]).await;
    client.register("trader@example.com").await;
    let csv = "10,10,10,10\n".repeat(50);
    let res = client.scan("", Some(("flat.csv", csv.as_bytes()))).await;
    assert_eq!(res.status, StatusCode::OK);
    assert!(res.body.contains("No patterns found"));
    assert_eq!(res.body.matches(r#"class="candle-chart""#).count(), 1);
    client.cleanup().await;
}

#[tokio::test]
async fn samples_download_as_csv() {
    let mut client = Client::new("patterns-download", &[]).await;
    client.register("trader@example.com").await;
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
