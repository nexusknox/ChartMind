//! End-to-end tests that send requests through the full router.

use std::path::{Path, PathBuf};
use std::sync::Arc;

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

    let state = AppState {
        db: pool,
        config: Arc::new(config),
    };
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
