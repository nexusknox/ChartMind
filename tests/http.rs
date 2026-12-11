//! End-to-end tests that send requests through the full router.

mod common;

use std::path::{Path, PathBuf};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use chartmind::config::Config;
use chartmind::{AppState, db, routes};
// `oneshot` sends one request to a service without starting a real server.
use tower::ServiceExt;

/// Builds the app against a fresh database in a unique temp directory.
async fn test_app(name: &str) -> (Router, PathBuf) {
    let dir = std::env::temp_dir().join(format!("chartmind-http-{}-{name}", std::process::id()));
    let database_url = format!("sqlite://{}", dir.join("test.db").display());

    let config = Config::from_lookup(|key| match key {
        "APP_HOST" => Some("127.0.0.1".into()),
        "APP_PORT" => Some("3000".into()),
        "DATABASE_URL" => Some(database_url.clone()),
        _ => None,
    })
    .unwrap();
    let pool = db::connect(&config.database_url).await.unwrap();

    let state = AppState::new(pool, config).unwrap();
    let static_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("static");
    (routes::router(state, &static_dir), dir)
}

async fn get(app: Router, uri: &str) -> (StatusCode, String, String) {
    let response = app
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (
        status,
        content_type,
        String::from_utf8_lossy(&body).into_owned(),
    )
}

#[tokio::test]
async fn home_page_renders() {
    let (app, dir) = test_app("home").await;
    let (status, content_type, body) = get(app, "/").await;

    assert_eq!(status, StatusCode::OK);
    assert!(content_type.starts_with("text/html"), "{content_type}");
    assert!(body.contains("<title>Home · ChartMind</title>"));
    assert!(body.contains(r#"href="/static/css/style.css""#));
    assert!(body.contains(r#"src="/static/js/app.js""#));
    assert!(body.contains("never places trades"));

    let _ = tokio::fs::remove_dir_all(dir).await;
}

#[tokio::test]
async fn serves_css_and_javascript() {
    let (app, dir) = test_app("static").await;

    let (status, content_type, body) = get(app.clone(), "/static/css/style.css").await;
    assert_eq!(status, StatusCode::OK);
    assert!(content_type.starts_with("text/css"), "{content_type}");
    assert!(body.contains(".site-header"));

    let (status, content_type, body) = get(app, "/static/js/app.js").await;
    assert_eq!(status, StatusCode::OK);
    assert!(content_type.contains("javascript"), "{content_type}");
    assert!(body.contains("aria-current"));

    let _ = tokio::fs::remove_dir_all(dir).await;
}

#[tokio::test]
async fn health_check_reports_ok() {
    let (app, dir) = test_app("health").await;
    let (status, _, body) = get(app, "/health").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "ok");
    let _ = tokio::fs::remove_dir_all(dir).await;
}

#[tokio::test]
async fn unknown_route_returns_html_404() {
    let (app, dir) = test_app("404").await;
    let (status, content_type, body) = get(app, "/does-not-exist").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(content_type.starts_with("text/html"), "{content_type}");
    assert!(body.contains("404"));

    let _ = tokio::fs::remove_dir_all(dir).await;
}

#[tokio::test]
async fn missing_static_file_is_404() {
    let (app, dir) = test_app("static-404").await;
    let (status, _, _) = get(app, "/static/css/missing.css").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let _ = tokio::fs::remove_dir_all(dir).await;
}

#[tokio::test]
async fn responses_carry_security_headers() {
    let mut client = common::Client::new("http-headers", &[]).await;
    for uri in ["/", "/login", "/no-such-page", "/static/css/style.css"] {
        let res = client.get(uri).await;
        let h = &res.headers;
        let csp = h[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        assert!(csp.contains("default-src 'self'"), "{uri}");
        assert!(csp.contains("frame-ancestors 'none'"), "{uri}");
        assert_eq!(h[header::X_FRAME_OPTIONS], "DENY", "{uri}");
        assert_eq!(h[header::X_CONTENT_TYPE_OPTIONS], "nosniff", "{uri}");
        assert_eq!(h[header::REFERRER_POLICY], "same-origin", "{uri}");
        assert!(
            !h.contains_key(header::STRICT_TRANSPORT_SECURITY),
            "HTTPS only in production"
        );
    }
    // Pages may show private data and are not cached; static files may be.
    let page = client.get("/login").await;
    assert_eq!(page.headers[header::CACHE_CONTROL], "no-store");
    let css = client.get("/static/css/style.css").await;
    assert!(!css.headers.contains_key(header::CACHE_CONTROL));

    let mut production =
        common::Client::new("http-headers-prod", &[("APP_ENV", "production")]).await;
    let res = production.get("/").await;
    assert!(res.headers.contains_key(header::STRICT_TRANSPORT_SECURITY));
    client.cleanup().await;
    production.cleanup().await;
}
