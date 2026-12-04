//! Home page.

use askama::Template;
use axum::response::Html;

use crate::error::AppError;

/// `#[derive(Template)]` compiles `templates/home.html` into Rust at build
/// time, so a template that uses a missing field fails to compile.
#[derive(Template)]
#[template(path = "home.html")]
struct HomeTemplate {
    title: &'static str,
}

pub async fn index() -> Result<Html<String>, AppError> {
    let page = HomeTemplate { title: "Home" };
    Ok(Html(page.render()?))
}

/// Fallback for unknown routes.
pub async fn not_found() -> AppError {
    AppError::NotFound
}
