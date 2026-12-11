//! Registration, login and logout.

use askama::Template;
use axum::Form;
use axum::extract::State;
use axum::http::StatusCode;
use axum::http::header::HeaderMap;
use axum::response::{AppendHeaders, Html, IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::AppState;
use crate::auth::{CsrfToken, MaybeUser, clear_session_cookie, session_cookie, session_token};
use crate::error::AppError;
use crate::handlers::Nav;
use crate::models::session;
use crate::models::user::{self, CreateError, User};
use crate::services::password;

const AFTER_LOGIN: &str = "/dashboard";

#[derive(Template)]
#[template(path = "register.html")]
struct RegisterTemplate {
    title: &'static str,
    nav: Nav,
    csrf_token: String,
    email: String,
    errors: Vec<&'static str>,
}

#[derive(Template)]
#[template(path = "login.html")]
struct LoginTemplate {
    title: &'static str,
    nav: Nav,
    csrf_token: String,
    email: String,
    error: Option<&'static str>,
}

/// Fields default to empty so a tampered form gets a validation message
/// instead of a bare "unprocessable entity" response.
#[derive(Deserialize)]
pub struct RegisterForm {
    #[serde(default)]
    email: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    password_confirm: String,
    #[serde(default)]
    csrf_token: String,
}

#[derive(Deserialize)]
pub struct LoginForm {
    #[serde(default)]
    email: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    csrf_token: String,
}

#[derive(Deserialize)]
pub struct LogoutForm {
    #[serde(default)]
    csrf_token: String,
}

fn render_register(
    csrf: &CsrfToken,
    status: StatusCode,
    email: String,
    errors: Vec<&'static str>,
) -> Result<Response, AppError> {
    let page = RegisterTemplate {
        title: "Create an account",
        nav: Nav::new(None, csrf),
        csrf_token: csrf.as_str().to_owned(),
        email,
        errors,
    };
    Ok((status, Html(page.render()?)).into_response())
}

fn render_login(
    csrf: &CsrfToken,
    status: StatusCode,
    email: String,
    error: Option<&'static str>,
) -> Result<Response, AppError> {
    let page = LoginTemplate {
        title: "Log in",
        nav: Nav::new(None, csrf),
        csrf_token: csrf.as_str().to_owned(),
        email,
        error,
    };
    Ok((status, Html(page.render()?)).into_response())
}

/// Starts a fresh session and sends the user to the dashboard. Any session
/// the browser already had is ended first, so a token planted before login
/// can never become an authenticated session.
async fn start_session(
    state: &AppState,
    headers: &HeaderMap,
    user: &User,
) -> Result<Response, AppError> {
    if let Some(old) = session_token(headers) {
        session::delete(&state.db, old).await?;
    }
    let removed = session::delete_expired(&state.db).await?;
    if removed > 0 {
        tracing::debug!(removed, "removed expired sessions");
    }
    let token = session::create(&state.db, user.id).await?;
    Ok((
        AppendHeaders([session_cookie(&state.config, &token)]),
        Redirect::to(AFTER_LOGIN),
    )
        .into_response())
}

pub async fn register_form(
    MaybeUser(user): MaybeUser,
    csrf: CsrfToken,
) -> Result<Response, AppError> {
    if user.is_some() {
        return Ok(Redirect::to(AFTER_LOGIN).into_response());
    }
    render_register(&csrf, StatusCode::OK, String::new(), Vec::new())
}

pub async fn register(
    State(state): State<AppState>,
    headers: HeaderMap,
    csrf: CsrfToken,
    Form(form): Form<RegisterForm>,
) -> Result<Response, AppError> {
    csrf.verify(&form.csrf_token)?;

    let mut errors = Vec::new();
    let email = match user::normalize_email(&form.email) {
        Ok(email) => email,
        Err(msg) => {
            errors.push(msg);
            form.email.trim().to_owned()
        }
    };
    if let Err(msg) = user::validate_password(&form.password) {
        errors.push(msg);
    } else if form.password != form.password_confirm {
        errors.push("The two passwords do not match.");
    }
    if !errors.is_empty() {
        return render_register(&csrf, StatusCode::UNPROCESSABLE_ENTITY, email, errors);
    }

    let hash = password::hash_blocking(form.password)
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?;
    let user = match user::create(&state.db, &email, &hash).await {
        Ok(user) => user,
        Err(CreateError::EmailTaken) => {
            return render_register(
                &csrf,
                StatusCode::UNPROCESSABLE_ENTITY,
                email,
                vec!["An account with this email already exists. Log in instead."],
            );
        }
        Err(CreateError::Database(err)) => return Err(err.into()),
    };
    tracing::info!(user_id = user.id, "user registered");
    start_session(&state, &headers, &user).await
}

pub async fn login_form(MaybeUser(user): MaybeUser, csrf: CsrfToken) -> Result<Response, AppError> {
    if user.is_some() {
        return Ok(Redirect::to(AFTER_LOGIN).into_response());
    }
    render_login(&csrf, StatusCode::OK, String::new(), None)
}

pub async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    csrf: CsrfToken,
    Form(form): Form<LoginForm>,
) -> Result<Response, AppError> {
    csrf.verify(&form.csrf_token)?;

    const INVALID: &str = "Incorrect email or password.";
    const THROTTLED: &str =
        "Too many failed attempts for this email address. Wait 15 minutes and try again.";
    let Ok(email) = user::normalize_email(&form.email) else {
        return render_login(
            &csrf,
            StatusCode::UNAUTHORIZED,
            form.email.trim().to_owned(),
            Some(INVALID),
        );
    };

    if !state.login_throttle.allows(&email) {
        tracing::warn!("login refused: too many failed attempts for one address");
        return render_login(&csrf, StatusCode::TOO_MANY_REQUESTS, email, Some(THROTTLED));
    }
    // No password can be longer than registration allows; refuse long
    // ones before spending a hash on them.
    if form.password.chars().count() > user::MAX_PASSWORD_LEN {
        state.login_throttle.record_failure(&email);
        return render_login(&csrf, StatusCode::UNAUTHORIZED, email, Some(INVALID));
    }

    // The same message and (roughly) the same time whether the email is
    // unknown or the password is wrong, so the form cannot be used to find
    // out who has an account.
    let found = user::find_credentials(&state.db, &email).await?;
    let (user, hash) = match found {
        Some((user, hash)) => (Some(user), Some(hash)),
        None => (None, None),
    };
    let valid = password::verify_blocking(form.password, hash).await;
    match user {
        Some(user) if valid => {
            state.login_throttle.record_success(&email);
            tracing::info!(user_id = user.id, "user logged in");
            start_session(&state, &headers, &user).await
        }
        _ => {
            state.login_throttle.record_failure(&email);
            // The account id (never the email) helps spot guessing.
            match &user {
                Some(user) => tracing::warn!(user_id = user.id, "failed login: wrong password"),
                None => tracing::info!("failed login: unknown email"),
            }
            render_login(&csrf, StatusCode::UNAUTHORIZED, email, Some(INVALID))
        }
    }
}

pub async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
    csrf: CsrfToken,
    Form(form): Form<LogoutForm>,
) -> Result<Response, AppError> {
    csrf.verify(&form.csrf_token)?;
    if let Some(token) = session_token(&headers) {
        session::delete(&state.db, token).await?;
    }
    Ok((
        AppendHeaders([clear_session_cookie(&state.config)]),
        Redirect::to("/"),
    )
        .into_response())
}
