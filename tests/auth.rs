//! Registration, login, logout, sessions and CSRF protection, tested
//! through the full router with a small cookie-keeping test client.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use chartmind::config::Config;
use chartmind::{AppState, db, routes};
use sqlx::SqlitePool;
use tower::ServiceExt;

const PASSWORD: &str = "correct horse battery";

struct Response {
    status: StatusCode,
    location: Option<String>,
    set_cookies: Vec<String>,
    body: String,
}

/// Remembers cookies between requests, like a browser.
struct Client {
    app: Router,
    db: SqlitePool,
    dir: PathBuf,
    cookies: BTreeMap<String, String>,
}

impl Client {
    async fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("chartmind-auth-{}-{name}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&dir).await;
        let database_url = format!("sqlite://{}", dir.join("test.db").display());
        let config = Config::from_lookup(|key| match key {
            "APP_HOST" => Some("127.0.0.1".into()),
            "APP_PORT" => Some("3000".into()),
            "DATABASE_URL" => Some(database_url.clone()),
            _ => None,
        })
        .unwrap();
        let db = db::connect(&config.database_url).await.unwrap();
        let state = AppState::new(db.clone(), config).unwrap();
        let static_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("static");
        Client {
            app: routes::router(state, &static_dir),
            db,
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
        let location = response
            .headers()
            .get(header::LOCATION)
            .map(|v| v.to_str().unwrap().to_owned());
        let set_cookies: Vec<String> = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().to_owned())
            .collect();
        for cookie in &set_cookies {
            let pair = cookie.split(';').next().unwrap();
            let (name, value) = pair.split_once('=').unwrap();
            if cookie.contains("Max-Age=0") {
                self.cookies.remove(name);
            } else {
                self.cookies.insert(name.to_owned(), value.to_owned());
            }
        }
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        Response {
            status,
            location,
            set_cookies,
            body: String::from_utf8_lossy(&body).into_owned(),
        }
    }

    async fn get(&mut self, uri: &str) -> Response {
        self.send(Request::get(uri).body(Body::empty()).unwrap())
            .await
    }

    async fn post(&mut self, uri: &str, fields: &[(&str, &str)]) -> Response {
        let body = fields
            .iter()
            .map(|(k, v)| format!("{k}={}", encode(v)))
            .collect::<Vec<_>>()
            .join("&");
        self.send(
            Request::post(uri)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
    }

    /// Loads a page and returns the CSRF token from its form.
    async fn csrf(&mut self, uri: &str) -> String {
        let page = self.get(uri).await;
        let marker = r#"name="csrf_token" value=""#;
        let start = page.body.find(marker).expect("page has a CSRF field") + marker.len();
        page.body[start..start + 64].to_owned()
    }

    async fn register(&mut self, email: &str, password: &str, confirm: &str) -> Response {
        let token = self.csrf("/register").await;
        self.post(
            "/register",
            &[
                ("email", email),
                ("password", password),
                ("password_confirm", confirm),
                ("csrf_token", &token),
            ],
        )
        .await
    }

    async fn login(&mut self, email: &str, password: &str) -> Response {
        let token = self.csrf("/login").await;
        self.post(
            "/login",
            &[
                ("email", email),
                ("password", password),
                ("csrf_token", &token),
            ],
        )
        .await
    }

    async fn user_count(&self) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM users")
            .fetch_one(&self.db)
            .await
            .unwrap()
    }

    async fn cleanup(self) {
        self.db.close().await;
        let _ = tokio::fs::remove_dir_all(self.dir).await;
    }
}

/// Minimal form encoding for the characters these tests use.
fn encode(value: &str) -> String {
    value
        .replace('%', "%25")
        .replace('+', "%2B")
        .replace('@', "%40")
        .replace('&', "%26")
        .replace('=', "%3D")
        .replace(' ', "+")
}

#[tokio::test]
async fn dashboard_requires_login() {
    let mut client = Client::new("protected").await;
    let res = client.get("/dashboard").await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    assert_eq!(res.location.as_deref(), Some("/login"));
    client.cleanup().await;
}

#[tokio::test]
async fn register_login_and_logout() {
    let mut client = Client::new("flow").await;

    let res = client
        .register("Trader@Example.com", PASSWORD, PASSWORD)
        .await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    assert_eq!(res.location.as_deref(), Some("/dashboard"));
    let session_cookie = res
        .set_cookies
        .iter()
        .find(|c| c.starts_with("chartmind_session="))
        .expect("session cookie set");
    assert!(session_cookie.contains("HttpOnly"));
    assert!(session_cookie.contains("SameSite=Lax"));

    let dashboard = client.get("/dashboard").await;
    assert_eq!(dashboard.status, StatusCode::OK);
    assert!(dashboard.body.contains("Signed in as trader@example.com"));
    for tool in [
        "Chart analysis",
        "Previous uploads",
        "Pattern scanner",
        "Live markets",
        "Market monitoring",
        "Custom patterns",
        "Alerts",
    ] {
        assert!(dashboard.body.contains(tool), "dashboard is missing {tool}");
    }

    // Signed-in users skip the login and register forms.
    assert_eq!(client.get("/login").await.status, StatusCode::SEE_OTHER);
    assert_eq!(client.get("/register").await.status, StatusCode::SEE_OTHER);

    let token = client.csrf("/dashboard").await;
    let res = client.post("/logout", &[("csrf_token", &token)]).await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    assert_eq!(res.location.as_deref(), Some("/"));
    assert_eq!(client.get("/dashboard").await.status, StatusCode::SEE_OTHER);

    let res = client.login("TRADER@example.com", PASSWORD).await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    assert_eq!(res.location.as_deref(), Some("/dashboard"));
    assert_eq!(client.get("/dashboard").await.status, StatusCode::OK);

    client.cleanup().await;
}

#[tokio::test]
async fn logout_ends_the_session_on_the_server() {
    let mut client = Client::new("logout").await;
    client.register("a@example.com", PASSWORD, PASSWORD).await;
    let stolen = client.cookies["chartmind_session"].clone();

    let token = client.csrf("/dashboard").await;
    client.post("/logout", &[("csrf_token", &token)]).await;

    // Replaying the old cookie must not work.
    client.cookies.insert("chartmind_session".into(), stolen);
    assert_eq!(client.get("/dashboard").await.status, StatusCode::SEE_OTHER);
    client.cleanup().await;
}

#[tokio::test]
async fn stores_only_hashes() {
    let mut client = Client::new("hashes").await;
    client.register("a@example.com", PASSWORD, PASSWORD).await;
    let token = client.cookies["chartmind_session"].clone();

    let (password_hash,): (String,) = sqlx::query_as("SELECT password_hash FROM users")
        .fetch_one(&client.db)
        .await
        .unwrap();
    assert!(password_hash.starts_with("$argon2id$"));
    assert!(!password_hash.contains(PASSWORD));

    let (token_hash,): (String,) = sqlx::query_as("SELECT token_hash FROM sessions")
        .fetch_one(&client.db)
        .await
        .unwrap();
    assert_ne!(token_hash, token);
    assert_eq!(token_hash.len(), 64);
    client.cleanup().await;
}

#[tokio::test]
async fn expired_sessions_are_rejected() {
    let mut client = Client::new("expired").await;
    client.register("a@example.com", PASSWORD, PASSWORD).await;
    sqlx::query("UPDATE sessions SET expires_at = 0")
        .execute(&client.db)
        .await
        .unwrap();
    assert_eq!(client.get("/dashboard").await.status, StatusCode::SEE_OTHER);
    client.cleanup().await;
}

#[tokio::test]
async fn registration_validates_input() {
    let mut client = Client::new("validate").await;

    let res = client.register("not-an-email", PASSWORD, PASSWORD).await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(res.body.contains("valid email address"));

    let res = client.register("a@example.com", "short", "short").await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(res.body.contains("at least 8 characters"));
    // The email is kept so the user does not have to retype it.
    assert!(res.body.contains(r#"value="a@example.com""#));

    let res = client
        .register("a@example.com", PASSWORD, "something else")
        .await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(res.body.contains("do not match"));

    assert_eq!(client.user_count().await, 0);
    client.cleanup().await;
}

#[tokio::test]
async fn duplicate_emails_are_rejected_case_insensitively() {
    let mut client = Client::new("duplicate").await;
    client.register("a@example.com", PASSWORD, PASSWORD).await;

    let mut other = Client::new("duplicate-2").await;
    other.app = client.app.clone();
    let res = other.register("A@EXAMPLE.COM", PASSWORD, PASSWORD).await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(res.body.contains("already exists"));
    assert_eq!(client.user_count().await, 1);

    other.cleanup().await;
    client.cleanup().await;
}

#[tokio::test]
async fn repeated_failed_logins_are_throttled_per_address() {
    let mut client = Client::new("throttle").await;
    client.register("a@example.com", PASSWORD, PASSWORD).await;
    client.cookies.remove("chartmind_session");

    for _ in 0..10 {
        let res = client.login("A@example.com ", "not the password").await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    }
    // Even the right password is refused for now...
    let res = client.login("a@example.com", PASSWORD).await;
    assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(res.body.contains("Too many failed attempts"));
    // ...the same way for an address with no account...
    for _ in 0..10 {
        client.login("nobody@example.com", PASSWORD).await;
    }
    let res = client.login("nobody@example.com", PASSWORD).await;
    assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS);
    // ...while other accounts are unaffected.
    client.register("b@example.com", PASSWORD, PASSWORD).await;
    client.cookies.remove("chartmind_session");
    let res = client.login("b@example.com", PASSWORD).await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    client.cleanup().await;
}

#[tokio::test]
async fn overlong_login_passwords_are_refused() {
    let mut client = Client::new("long-password").await;
    let res = client.login("a@example.com", &"x".repeat(129)).await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    assert!(res.body.contains("Incorrect email or password."));
    client.cleanup().await;
}

#[tokio::test]
async fn bad_logins_get_the_same_message() {
    let mut client = Client::new("bad-login").await;
    client.register("a@example.com", PASSWORD, PASSWORD).await;
    client.cookies.remove("chartmind_session");

    let wrong_password = client.login("a@example.com", "not the password").await;
    let unknown_email = client.login("nobody@example.com", PASSWORD).await;
    for res in [&wrong_password, &unknown_email] {
        assert_eq!(res.status, StatusCode::UNAUTHORIZED);
        assert!(res.body.contains("Incorrect email or password."));
        assert!(
            !res.set_cookies
                .iter()
                .any(|c| c.starts_with("chartmind_session="))
        );
    }
    client.cleanup().await;
}

#[tokio::test]
async fn forms_without_a_valid_csrf_token_are_rejected() {
    let mut client = Client::new("csrf").await;
    client.get("/register").await; // receive the CSRF cookie

    let res = client
        .post(
            "/register",
            &[
                ("email", "a@example.com"),
                ("password", PASSWORD),
                ("password_confirm", PASSWORD),
                ("csrf_token", "wrong"),
            ],
        )
        .await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);

    let res = client
        .post(
            "/register",
            &[
                ("email", "a@example.com"),
                ("password", PASSWORD),
                ("password_confirm", PASSWORD),
            ],
        )
        .await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
    assert_eq!(client.user_count().await, 0);
    client.cleanup().await;
}

#[tokio::test]
async fn cross_site_posts_are_rejected() {
    let mut client = Client::new("cross-site").await;
    let token = client.csrf("/login").await;
    let res = client
        .send(
            Request::post("/login")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header("sec-fetch-site", "cross-site")
                .body(Body::from(format!(
                    "email=a%40example.com&password=x&csrf_token={token}"
                )))
                .unwrap(),
        )
        .await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
    client.cleanup().await;
}

#[tokio::test]
async fn home_page_shows_account_links() {
    let mut client = Client::new("home").await;
    let res = client.get("/").await;
    assert!(res.body.contains(r#"href="/register""#));
    assert!(res.body.contains(r#"href="/login""#));

    client.register("a@example.com", PASSWORD, PASSWORD).await;
    let res = client.get("/").await;
    assert!(res.body.contains("Go to your dashboard"));
    assert!(res.body.contains(r#"action="/logout""#));
    client.cleanup().await;
}
