//! URL routing: maps paths to handlers and adds shared middleware.

use std::path::Path;

use axum::Router;
use axum::middleware;
use axum::routing::{get, post};
use tower_http::services::ServeDir;
use tower_http::trace::{DefaultMakeSpan, DefaultOnResponse, TraceLayer};
use tracing::Level;

use crate::AppState;
use crate::auth::csrf_protect;
use crate::handlers::{auth, dashboard, health, home};

/// Builds the application router. `static_dir` holds the CSS and
/// JavaScript files served under `/static`.
pub fn router(state: AppState, static_dir: &Path) -> Router {
    Router::new()
        .route("/", get(home::index))
        .route("/health", get(health::health))
        .route("/register", get(auth::register_form).post(auth::register))
        .route("/login", get(auth::login_form).post(auth::login))
        .route("/logout", post(auth::logout))
        .route("/dashboard", get(dashboard::index))
        .nest_service("/static", ServeDir::new(static_dir))
        .fallback(home::not_found)
        .layer(middleware::from_fn_with_state(state.clone(), csrf_protect))
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(DefaultMakeSpan::new().level(Level::INFO))
                .on_response(DefaultOnResponse::new().level(Level::INFO)),
        )
        .with_state(state)
}
