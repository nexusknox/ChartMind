//! ChartMind: AI-assisted technical analysis for chart screenshots and
//! market data. It explains charts; it never places trades.

pub mod auth;
pub mod config;
pub mod db;
pub mod error;
pub mod handlers;
pub mod models;
pub mod routes;
pub mod services;

use std::sync::Arc;

use sqlx::SqlitePool;

use crate::config::Config;

/// Shared state handed to every request handler.
///
/// Axum clones this for each request. `SqlitePool` is already a cheap,
/// reference-counted handle; `Config` is wrapped in `Arc` so cloning the
/// state copies a pointer instead of every configuration string.
#[derive(Clone)]
pub struct AppState {
    pub db: SqlitePool,
    pub config: Arc<Config>,
}
