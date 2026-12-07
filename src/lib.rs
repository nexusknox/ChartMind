//! ChartMind: AI-assisted technical analysis for chart screenshots and
//! market data. It explains charts; it never places trades.

pub mod auth;
pub mod config;
pub mod db;
pub mod error;
pub mod handlers;
pub mod market;
pub mod models;
pub mod patterns;
pub mod routes;
pub mod services;

use std::sync::Arc;

use sqlx::SqlitePool;

use crate::config::Config;
use crate::services::openai::OpenAiClient;

/// Shared state handed to every request handler.
///
/// Axum clones this for each request. `SqlitePool` is already a cheap,
/// reference-counted handle; `Config` is wrapped in `Arc` so cloning the
/// state copies a pointer instead of every configuration string.
#[derive(Clone)]
pub struct AppState {
    pub db: SqlitePool,
    pub config: Arc<Config>,
    pub openai: OpenAiClient,
}

impl AppState {
    /// Builds the state, including the OpenAI client (which fails only if
    /// the TLS backend cannot be initialised).
    pub fn new(db: SqlitePool, config: Config) -> Result<Self, reqwest::Error> {
        let openai = OpenAiClient::new(&config)?;
        Ok(AppState {
            db,
            config: Arc::new(config),
            openai,
        })
    }
}
