//! Session cookies, the signed-in-user extractors and CSRF protection.
//!
//! Cross-site request forgery is blocked in two independent ways:
//!
//! 1. [`csrf_protect`] rejects state-changing requests that a browser marks
//!    as coming from another site (`Sec-Fetch-Site` / `Origin` headers).
//! 2. Every form carries a hidden token that must match the HttpOnly
//!    `chartmind_csrf` cookie. Another site can make the browser send the
//!    cookie, but cannot read it to put the same value in the form.

use axum::extract::{FromRequestParts, Request, State};
use axum::http::header::{COOKIE, HOST, ORIGIN, SET_COOKIE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use sha2::{Digest, Sha256};

use crate::AppState;
use crate::config::Config;
use crate::error::{AppError, error_page};
use crate::models::session::{self, SESSION_TTL_SECS};
use crate::models::user::User;

pub const SESSION_COOKIE: &str = "chartmind_session";
pub const CSRF_COOKIE: &str = "chartmind_csrf";

/// Tokens are 32 random bytes, hex encoded (64 characters).
const TOKEN_BYTES: usize = 32;

/// Generates an unguessable token from the operating system's secure
/// random number generator.
pub fn new_token() -> String {
    let mut bytes = [0u8; TOKEN_BYTES];
    // Failure means the OS has no usable entropy source; continuing with a
    // predictable token would be worse than stopping.
    getrandom::fill(&mut bytes).expect("operating system random number generator failed");
    to_hex(&bytes)
}

/// SHA-256 of a token, hex encoded. Tokens are long and random, so a fast
/// hash is enough (unlike passwords).
pub fn hash_token(token: &str) -> String {
    to_hex(&Sha256::digest(token.as_bytes()))
}

fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 0x0f) as usize] as char);
    }
    out
}

fn is_token(value: &str) -> bool {
    value.len() == TOKEN_BYTES * 2 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Compares two strings in time that depends only on their length, so an
/// attacker cannot learn a token one character at a time.
fn constant_time_eq(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// Reads a cookie from the request's `Cookie` headers.
pub fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value)
}

/// Builds a `Set-Cookie` header. All ChartMind cookies are HttpOnly (no
/// JavaScript access) and SameSite=Lax; `Secure` is added in production,
/// where the app is expected to sit behind HTTPS.
fn cookie_header(config: &Config, name: &str, value: &str, max_age: i64) -> HeaderValue {
    let secure = if config.is_production() {
        "; Secure"
    } else {
        ""
    };
    let cookie =
        format!("{name}={value}; Path=/; Max-Age={max_age}; HttpOnly; SameSite=Lax{secure}");
    HeaderValue::from_str(&cookie).expect("cookie names and hex tokens are valid header values")
}

/// `Set-Cookie` header that stores a new session token.
pub fn session_cookie(config: &Config, token: &str) -> (axum::http::HeaderName, HeaderValue) {
    (
        SET_COOKIE,
        cookie_header(config, SESSION_COOKIE, token, SESSION_TTL_SECS),
    )
}

/// `Set-Cookie` header that deletes the session cookie.
pub fn clear_session_cookie(config: &Config) -> (axum::http::HeaderName, HeaderValue) {
    (SET_COOKIE, cookie_header(config, SESSION_COOKIE, "", 0))
}

/// The session token from the request, if it is well formed.
pub fn session_token(headers: &HeaderMap) -> Option<&str> {
    cookie_value(headers, SESSION_COOKIE).filter(|t| is_token(t))
}

/// The signed-in user, or `None` for visitors. Use in pages that work
/// either way, such as the home page.
pub struct MaybeUser(pub Option<User>);

impl FromRequestParts<AppState> for MaybeUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        match session_token(&parts.headers) {
            Some(token) => Ok(MaybeUser(session::find_user(&state.db, token).await?)),
            None => Ok(MaybeUser(None)),
        }
    }
}

/// The signed-in user. Handlers taking this extractor are only reached by
/// signed-in users; everyone else is redirected to the login page.
pub struct RequireUser(pub User);

impl FromRequestParts<AppState> for RequireUser {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        match MaybeUser::from_request_parts(parts, state).await {
            Ok(MaybeUser(Some(user))) => Ok(RequireUser(user)),
            Ok(MaybeUser(None)) => Err(Redirect::to("/login").into_response()),
            Err(err) => Err(err.into_response()),
        }
    }
}

/// The CSRF token for this request, to be rendered into forms.
#[derive(Clone)]
pub struct CsrfToken(String);

impl CsrfToken {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Checks the token submitted with a form.
    pub fn verify(&self, submitted: &str) -> Result<(), AppError> {
        if constant_time_eq(&self.0, submitted) {
            Ok(())
        } else {
            Err(AppError::Csrf)
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for CsrfToken {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, AppError> {
        parts
            .extensions
            .get::<CsrfToken>()
            .cloned()
            .ok_or_else(|| AppError::Internal("CSRF middleware is not installed".into()))
    }
}

/// True when a browser tells us the request came from a different site.
/// Requests without these headers (old browsers, command-line tools) pass
/// this check and still need a valid form token.
fn is_cross_origin(headers: &HeaderMap) -> bool {
    if let Some(site) = headers.get("sec-fetch-site") {
        return !matches!(site.to_str(), Ok("same-origin" | "none"));
    }
    let Some(origin) = headers.get(ORIGIN) else {
        return false;
    };
    let host = headers.get(HOST).and_then(|h| h.to_str().ok());
    let origin_host = origin
        .to_str()
        .ok()
        .and_then(|o| url::Url::parse(o).ok())
        .and_then(|u| {
            let host = u.host_str()?.to_owned();
            Some(match u.port() {
                Some(port) => format!("{host}:{port}"),
                None => host,
            })
        });
    match (origin_host, host) {
        (Some(origin_host), Some(host)) => !origin_host.eq_ignore_ascii_case(host),
        _ => true,
    }
}

/// Middleware: rejects cross-site form posts and makes sure every request
/// has a CSRF token (issuing a cookie for new visitors).
pub async fn csrf_protect(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    let safe = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    if !safe && is_cross_origin(req.headers()) {
        tracing::warn!(method = %req.method(), path = %req.uri().path(), "blocked cross-origin request");
        return error_page(
            StatusCode::FORBIDDEN,
            "Cross-site requests are not allowed.",
        );
    }

    let existing = cookie_value(req.headers(), CSRF_COOKIE)
        .filter(|t| is_token(t))
        .map(str::to_owned);
    let is_new = existing.is_none();
    let token = existing.unwrap_or_else(new_token);
    req.extensions_mut().insert(CsrfToken(token.clone()));

    let mut response = next.run(req).await;
    if is_new {
        // A year: the token protects forms, not identity, so it can be long-lived.
        response.headers_mut().append(
            SET_COOKIE,
            cookie_header(&state.config, CSRF_COOKIE, &token, 365 * 24 * 60 * 60),
        );
    }
    response
}

/// Content Security Policy for every response. Pages use only ChartMind's
/// own scripts, styles and images (chart screenshots are served from
/// `/charts/{id}/image`); nothing inline, so the policy can be strict.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; img-src 'self' data:; \
     object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

/// Adds security headers to every response: a strict CSP, no framing
/// (clickjacking), no MIME sniffing, no full referrers to other sites, and
/// no caching of pages (they can show private data). In production, where
/// the app sits behind HTTPS, browsers are also told to keep using HTTPS.
/// Headers a handler already set are kept.
pub async fn security_headers(State(state): State<AppState>, req: Request, next: Next) -> Response {
    use axum::http::header::{
        CACHE_CONTROL, CONTENT_SECURITY_POLICY as CSP, REFERRER_POLICY, STRICT_TRANSPORT_SECURITY,
        X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
    };
    let is_static = req.uri().path().starts_with("/static/");
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    let mut set = |name, value: &'static str| {
        if !headers.contains_key(&name) {
            headers.insert(name, HeaderValue::from_static(value));
        }
    };
    set(CSP, CONTENT_SECURITY_POLICY);
    set(X_FRAME_OPTIONS, "DENY");
    set(X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(REFERRER_POLICY, "same-origin");
    if !is_static {
        set(CACHE_CONTROL, "no-store");
    }
    if state.config.is_production() {
        set(STRICT_TRANSPORT_SECURITY, "max-age=31536000");
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(*name, HeaderValue::from_str(value).unwrap());
        }
        map
    }

    #[test]
    fn tokens_are_random_hex() {
        let a = new_token();
        assert!(is_token(&a));
        assert_ne!(a, new_token());
    }

    #[test]
    fn token_hash_is_sha256_hex() {
        let hash = hash_token("abc");
        assert_eq!(
            hash,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn reads_cookies() {
        let h = headers(&[("cookie", "a=1; chartmind_session=xyz"), ("cookie", "b=2")]);
        assert_eq!(cookie_value(&h, "chartmind_session"), Some("xyz"));
        assert_eq!(cookie_value(&h, "b"), Some("2"));
        assert_eq!(cookie_value(&h, "missing"), None);
    }

    #[test]
    fn compares_tokens() {
        assert!(constant_time_eq("abcd", "abcd"));
        assert!(!constant_time_eq("abcd", "abce"));
        assert!(!constant_time_eq("abcd", "abc"));
    }

    #[test]
    fn detects_cross_origin_requests() {
        assert!(!is_cross_origin(&headers(&[])));
        assert!(!is_cross_origin(&headers(&[(
            "sec-fetch-site",
            "same-origin"
        )])));
        assert!(is_cross_origin(&headers(&[(
            "sec-fetch-site",
            "cross-site"
        )])));
        assert!(is_cross_origin(&headers(&[(
            "sec-fetch-site",
            "same-site"
        )])));
        assert!(!is_cross_origin(&headers(&[
            ("origin", "http://127.0.0.1:3000"),
            ("host", "127.0.0.1:3000"),
        ])));
        assert!(is_cross_origin(&headers(&[
            ("origin", "https://evil.example"),
            ("host", "127.0.0.1:3000"),
        ])));
        assert!(is_cross_origin(&headers(&[
            ("origin", "null"),
            ("host", "127.0.0.1:3000")
        ])));
    }
}
