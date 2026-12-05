//! Home page.

use askama::Template;
use axum::response::Html;

use crate::auth::{CsrfToken, MaybeUser};
use crate::error::AppError;
use crate::handlers::Nav;

/// `#[derive(Template)]` compiles `templates/home.html` into Rust at build
/// time, so a template that uses a missing field fails to compile.
#[derive(Template)]
#[template(path = "home.html")]
struct HomeTemplate {
    title: &'static str,
    nav: Nav,
    signed_in: bool,
}

pub async fn index(MaybeUser(user): MaybeUser, csrf: CsrfToken) -> Result<Html<String>, AppError> {
    let page = HomeTemplate {
        title: "Home",
        signed_in: user.is_some(),
        nav: Nav::new(user.as_ref(), &csrf),
    };
    Ok(Html(page.render()?))
}

/// Fallback for unknown routes.
pub async fn not_found() -> AppError {
    AppError::NotFound
}
