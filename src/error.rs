//! Error type for request handlers, and the HTML error page.

use askama::Template;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};

use crate::handlers::Nav;

/// Errors a handler can return.
///
/// `#[from]` (from `thiserror`) generates `From` conversions, so a handler
/// can apply `?` to a `sqlx::Error` or `askama::Error` and get an `AppError`.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("not found")]
    NotFound,
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("template error: {0}")]
    Template(#[from] askama::Error),
    /// A form arrived without a valid CSRF token.
    #[error("invalid CSRF token")]
    Csrf,
    #[error("internal error: {0}")]
    Internal(String),
}

/// Implementing `IntoResponse` lets handlers return `Result<_, AppError>`.
/// Internal details go to the log; the browser only gets a generic page.
impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        match self {
            AppError::NotFound => error_page(
                StatusCode::NOT_FOUND,
                "The page you are looking for does not exist.",
            ),
            AppError::Csrf => {
                tracing::warn!("rejected form with missing or invalid CSRF token");
                error_page(
                    StatusCode::FORBIDDEN,
                    "This form has expired. Go back, reload the page and try again.",
                )
            }
            AppError::Database(_) | AppError::Template(_) | AppError::Internal(_) => {
                tracing::error!(error = %self, "request failed");
                error_page(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Something went wrong on our side. Please try again.",
                )
            }
        }
    }
}

#[derive(Template)]
#[template(path = "error.html")]
struct ErrorTemplate<'a> {
    title: &'a str,
    nav: Nav,
    status: u16,
    message: &'a str,
}

/// Renders the HTML error page, falling back to plain text if the template
/// itself fails.
pub fn error_page(status: StatusCode, message: &str) -> Response {
    let page = ErrorTemplate {
        title: status.canonical_reason().unwrap_or("Error"),
        nav: Nav::hidden(),
        status: status.as_u16(),
        message,
    };
    match page.render() {
        Ok(html) => (status, Html(html)).into_response(),
        Err(err) => {
            tracing::error!(%err, "failed to render error page");
            (status, message.to_owned()).into_response()
        }
    }
}
