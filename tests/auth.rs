//! Registration, login, logout, sessions and CSRF protection, tested
//! through the full router with a small cookie-keeping test client.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};

use common::{Client, PASSWORD, Response};

async fn new_client(name: &str) -> Client {
    Client::new(&format!("auth-{name}"), &[]).await
}

trait AuthClient {
    async fn register_as(&mut self, email: &str, password: &str, confirm: &str) -> Response;
    async fn login(&mut self, email: &str, password: &str) -> Response;
    async fn user_count(&self) -> i64;
}

impl AuthClient for Client {
    async fn register_as(&mut self, email: &str, password: &str, confirm: &str) -> Response {
        let token = self.csrf("/register").await;
        self.post_fields(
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
        self.post_fields(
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
            .fetch_one(self.db())
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn dashboard_requires_login() {
    let mut client = new_client("protected").await;
    let res = client.get("/dashboard").await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    assert_eq!(res.location.as_deref(), Some("/login"));
    client.cleanup().await;
}

#[tokio::test]
async fn register_login_and_logout() {
    let mut client = new_client("flow").await;

    let res = client
        .register_as("Trader@Example.com", PASSWORD, PASSWORD)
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
    let res = client
        .post_fields("/logout", &[("csrf_token", &token)])
        .await;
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
    let mut client = new_client("logout").await;
    client
        .register_as("a@example.com", PASSWORD, PASSWORD)
        .await;
    let stolen = client.cookie("chartmind_session").unwrap().to_owned();

    let token = client.csrf("/dashboard").await;
    client
        .post_fields("/logout", &[("csrf_token", &token)])
        .await;

    // Replaying the old cookie must not work.
    client.set_cookie("chartmind_session", &stolen);
    assert_eq!(client.get("/dashboard").await.status, StatusCode::SEE_OTHER);
    client.cleanup().await;
}

#[tokio::test]
async fn stores_only_hashes() {
    let mut client = new_client("hashes").await;
    client
        .register_as("a@example.com", PASSWORD, PASSWORD)
        .await;
    let token = client.cookie("chartmind_session").unwrap().to_owned();

    let (password_hash,): (String,) = sqlx::query_as("SELECT password_hash FROM users")
        .fetch_one(client.db())
        .await
        .unwrap();
    assert!(password_hash.starts_with("$argon2id$"));
    assert!(!password_hash.contains(PASSWORD));

    let (token_hash,): (String,) = sqlx::query_as("SELECT token_hash FROM sessions")
        .fetch_one(client.db())
        .await
        .unwrap();
    assert_ne!(token_hash, token);
    assert_eq!(token_hash.len(), 64);
    client.cleanup().await;
}

#[tokio::test]
async fn expired_sessions_are_rejected() {
    let mut client = new_client("expired").await;
    client
        .register_as("a@example.com", PASSWORD, PASSWORD)
        .await;
    sqlx::query("UPDATE sessions SET expires_at = 0")
        .execute(client.db())
        .await
        .unwrap();
    assert_eq!(client.get("/dashboard").await.status, StatusCode::SEE_OTHER);
    client.cleanup().await;
}

#[tokio::test]
async fn registration_validates_input() {
    let mut client = new_client("validate").await;

    let res = client.register_as("not-an-email", PASSWORD, PASSWORD).await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(res.body.contains("valid email address"));

    let res = client.register_as("a@example.com", "short", "short").await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(res.body.contains("at least 8 characters"));
    // The email is kept so the user does not have to retype it.
    assert!(res.body.contains(r#"value="a@example.com""#));

    let res = client
        .register_as("a@example.com", PASSWORD, "something else")
        .await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(res.body.contains("do not match"));

    assert_eq!(client.user_count().await, 0);
    client.cleanup().await;
}

#[tokio::test]
async fn duplicate_emails_are_rejected_case_insensitively() {
    let mut client = new_client("duplicate").await;
    client
        .register_as("a@example.com", PASSWORD, PASSWORD)
        .await;

    let mut other = new_client("duplicate-2").await;
    other.app = client.app.clone();
    let res = other.register_as("A@EXAMPLE.COM", PASSWORD, PASSWORD).await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(res.body.contains("already exists"));
    assert_eq!(client.user_count().await, 1);

    other.cleanup().await;
    client.cleanup().await;
}

#[tokio::test]
async fn repeated_failed_logins_are_throttled_per_address() {
    let mut client = new_client("throttle").await;
    client
        .register_as("a@example.com", PASSWORD, PASSWORD)
        .await;
    client.forget_cookie("chartmind_session");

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
    client
        .register_as("b@example.com", PASSWORD, PASSWORD)
        .await;
    client.forget_cookie("chartmind_session");
    let res = client.login("b@example.com", PASSWORD).await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    client.cleanup().await;
}

#[tokio::test]
async fn overlong_login_passwords_are_refused() {
    let mut client = new_client("long-password").await;
    let res = client.login("a@example.com", &"x".repeat(129)).await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    assert!(res.body.contains("Incorrect email or password."));
    client.cleanup().await;
}

#[tokio::test]
async fn bad_logins_get_the_same_message() {
    let mut client = new_client("bad-login").await;
    client
        .register_as("a@example.com", PASSWORD, PASSWORD)
        .await;
    client.forget_cookie("chartmind_session");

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
    let mut client = new_client("csrf").await;
    client.get("/register").await; // receive the CSRF cookie

    let res = client
        .post_fields(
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
        .post_fields(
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
    let mut client = new_client("cross-site").await;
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
    let mut client = new_client("home").await;
    let res = client.get("/").await;
    assert!(res.body.contains(r#"href="/register""#));
    assert!(res.body.contains(r#"href="/login""#));

    client
        .register_as("a@example.com", PASSWORD, PASSWORD)
        .await;
    let res = client.get("/").await;
    assert!(res.body.contains("Go to your dashboard"));
    assert!(res.body.contains(r#"action="/logout""#));
    client.cleanup().await;
}
