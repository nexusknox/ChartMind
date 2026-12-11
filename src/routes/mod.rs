//! URL routing: maps paths to handlers and adds shared middleware.

use std::path::Path;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::middleware;
use axum::routing::{get, post};
use tower_http::services::ServeDir;
use tower_http::trace::{DefaultMakeSpan, DefaultOnResponse, TraceLayer};
use tracing::Level;

use crate::AppState;
use crate::auth::{csrf_protect, security_headers};
use crate::handlers::{
    auth, charts, custom_patterns, dashboard, health, home, markets, monitors, notifications,
    patterns,
};

/// Builds the application router. `static_dir` holds the CSS and
/// JavaScript files served under `/static`.
pub fn router(state: AppState, static_dir: &Path) -> Router {
    // The upload route accepts the configured image size plus room for the
    // other form fields and multipart framing; every other route keeps
    // Axum's 2 MB default.
    let upload_limit = state.config.max_upload_bytes() + 64 * 1024;

    Router::new()
        .route("/", get(home::index))
        .route("/health", get(health::health))
        .route("/register", get(auth::register_form).post(auth::register))
        .route("/login", get(auth::login_form).post(auth::login))
        .route("/logout", post(auth::logout))
        .route("/dashboard", get(dashboard::index))
        .route(
            "/charts",
            get(charts::list)
                .post(charts::upload)
                .layer(DefaultBodyLimit::max(upload_limit)),
        )
        .route("/charts/new", get(charts::new_form))
        .route("/charts/{id}", get(charts::show))
        .route("/charts/{id}/image", get(charts::image))
        .route("/charts/{id}/analyze", post(charts::analyze))
        .route("/charts/{id}/messages", post(charts::ask))
        .route(
            "/patterns",
            get(patterns::form)
                .post(patterns::scan)
                .layer(DefaultBodyLimit::max(patterns::BODY_LIMIT)),
        )
        .route("/patterns/samples/{file}", get(patterns::sample_csv))
        .route("/markets", get(markets::index))
        .route("/markets/{symbol}", get(markets::show))
        .route("/markets/{symbol}/latest", get(markets::latest))
        .route("/markets/{symbol}/chart", get(markets::chart_fragment))
        .route("/monitors", get(monitors::list).post(monitors::create))
        .route("/monitors/{id}", get(monitors::show))
        .route("/monitors/{id}/patterns", post(monitors::update_patterns))
        .route("/monitors/{id}/toggle", post(monitors::toggle))
        .route("/monitors/{id}/delete", post(monitors::delete))
        .route(
            "/custom-patterns",
            get(custom_patterns::list).post(custom_patterns::create),
        )
        .route(
            "/custom-patterns/{id}",
            get(custom_patterns::show).post(custom_patterns::update),
        )
        .route(
            "/custom-patterns/{id}/toggle",
            post(custom_patterns::toggle),
        )
        .route(
            "/custom-patterns/{id}/delete",
            post(custom_patterns::delete),
        )
        .route("/notifications", get(notifications::list))
        .route(
            "/notifications/read-all",
            post(notifications::mark_all_read),
        )
        .route("/notifications/{id}/read", post(notifications::mark_read))
        .route("/notifications/{id}/open", post(notifications::open))
        .nest_service("/static", ServeDir::new(static_dir))
        .fallback(home::not_found)
        .layer(middleware::from_fn_with_state(state.clone(), csrf_protect))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            security_headers,
        ))
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(DefaultMakeSpan::new().level(Level::INFO))
                .on_response(DefaultOnResponse::new().level(Level::INFO)),
        )
        .with_state(state)
}
