//! Shared integration test helpers: a cookie-keeping client that drives the
//! full router in-process, against a fresh SQLite database per test.
//!
//! Each test binary uses only some of these helpers.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use chartmind::config::Config;
use chartmind::{AppState, db, routes};
use sqlx::SqlitePool;
use tower::ServiceExt;

pub const PASSWORD: &str = "correct horse battery";

pub struct Response {
    pub status: StatusCode,
    pub location: Option<String>,
    pub headers: HeaderMap,
    pub set_cookies: Vec<String>,
    pub content_type: Option<String>,
    /// The raw body, for binary responses such as images.
    pub bytes: Vec<u8>,
    /// The body as text (lossy for binary responses).
    pub body: String,
}

/// Remembers cookies between requests, like a browser.
pub struct Client {
    pub app: Router,
    pub state: AppState,
    pub dir: PathBuf,
    cookies: BTreeMap<String, String>,
}

/// Configuration for a test: a database and upload folder under `dir`,
/// live Binance updates off, plus `settings` (which win).
pub fn config(dir: &Path, settings: &[(&str, &str)]) -> Config {
    let database_url = format!("sqlite://{}", dir.join("test.db").display());
    let uploads = dir.join("uploads").display().to_string();
    Config::from_lookup(|key| {
        if let Some((_, value)) = settings.iter().find(|(k, _)| *k == key) {
            return Some((*value).to_owned());
        }
        match key {
            "APP_HOST" => Some("127.0.0.1".into()),
            "APP_PORT" => Some("3000".into()),
            "DATABASE_URL" => Some(database_url.clone()),
            "UPLOAD_DIR" => Some(uploads.clone()),
            "BINANCE_LIVE_UPDATES" => Some("false".into()),
            _ => None,
        }
    })
    .unwrap()
}

impl Client {
    /// A client for a new application with an empty database. `name` must
    /// be unique among the tests of one test binary.
    pub async fn new(name: &str, settings: &[(&str, &str)]) -> Self {
        let dir = std::env::temp_dir().join(format!("chartmind-{name}-{}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&dir).await;
        let config = config(&dir, settings);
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
    pub fn other_session(&self) -> Client {
        Client {
            app: self.app.clone(),
            state: self.state.clone(),
            dir: self.dir.clone(),
            cookies: BTreeMap::new(),
        }
    }

    pub fn db(&self) -> &SqlitePool {
        &self.state.db
    }

    pub fn cookie(&self, name: &str) -> Option<&str> {
        self.cookies.get(name).map(String::as_str)
    }

    pub fn forget_cookie(&mut self, name: &str) {
        self.cookies.remove(name);
    }

    pub fn set_cookie(&mut self, name: &str, value: &str) {
        self.cookies.insert(name.to_owned(), value.to_owned());
    }

    pub async fn send(&mut self, mut request: Request<Body>) -> Response {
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
        let mut set_cookies = Vec::new();
        for cookie in headers.get_all(header::SET_COOKIE) {
            let cookie = cookie.to_str().unwrap();
            set_cookies.push(cookie.to_owned());
            let (name, value) = cookie.split(';').next().unwrap().split_once('=').unwrap();
            if value.is_empty() {
                self.cookies.remove(name);
            } else {
                self.cookies.insert(name.to_owned(), value.to_owned());
            }
        }
        let location = headers
            .get(header::LOCATION)
            .map(|v| v.to_str().unwrap().to_owned());
        let content_type = headers
            .get(header::CONTENT_TYPE)
            .map(|v| v.to_str().unwrap().to_owned());
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        Response {
            status,
            location,
            headers,
            set_cookies,
            content_type,
            body: String::from_utf8_lossy(&bytes).into_owned(),
            bytes,
        }
    }

    pub async fn get(&mut self, uri: &str) -> Response {
        self.send(Request::get(uri).body(Body::empty()).unwrap())
            .await
    }

    /// Posts an already URL-encoded form body.
    pub async fn post(&mut self, uri: &str, body: &str) -> Response {
        self.send(
            Request::post(uri)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body.to_owned()))
                .unwrap(),
        )
        .await
    }

    /// Posts form fields, encoding their values.
    pub async fn post_fields(&mut self, uri: &str, fields: &[(&str, &str)]) -> Response {
        let body = fields
            .iter()
            .map(|(k, v)| format!("{k}={}", encode(v)))
            .collect::<Vec<_>>()
            .join("&");
        self.post(uri, &body).await
    }

    /// Loads a page and returns the CSRF token from its form.
    pub async fn csrf(&mut self, uri: &str) -> String {
        let page = self.get(uri).await;
        let marker = r#"name="csrf_token" value=""#;
        let start = page.body.find(marker).expect("page has a CSRF field") + marker.len();
        page.body[start..start + 64].to_owned()
    }

    /// Registers (and so signs in) an account with [`PASSWORD`].
    pub async fn register(&mut self, email: &str) {
        let token = self.csrf("/register").await;
        let res = self
            .post_fields(
                "/register",
                &[
                    ("email", email),
                    ("password", PASSWORD),
                    ("password_confirm", PASSWORD),
                    ("csrf_token", &token),
                ],
            )
            .await;
        assert_eq!(res.status, StatusCode::SEE_OTHER, "{}", res.body);
    }

    pub async fn cleanup(self) {
        self.state.db.close().await;
        let _ = tokio::fs::remove_dir_all(self.dir).await;
    }
}

/// Minimal form encoding for the characters these tests use.
pub fn encode(value: &str) -> String {
    value
        .replace('%', "%25")
        .replace('+', "%2B")
        .replace('@', "%40")
        .replace('&', "%26")
        .replace('=', "%3D")
        .replace('<', "%3C")
        .replace('>', "%3E")
        .replace('/', "%2F")
        .replace(' ', "+")
}
