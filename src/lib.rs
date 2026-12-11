//! ChartMind: AI-assisted technical analysis for chart screenshots and
//! market data. It explains charts; it never places trades.

pub mod auth;
pub mod config;
pub mod db;
pub mod error;
pub mod handlers;
pub mod market;
pub mod models;
pub mod monitoring;
pub mod patterns;
pub mod routes;
pub mod services;

use std::sync::Arc;

use sqlx::SqlitePool;

use crate::config::Config;
use crate::market::MarketData;
use crate::services::login_throttle::LoginThrottle;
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
    /// Binance market data (candles, prices and the live stream).
    pub market: MarketData,
    /// Failed login counts per email address.
    pub login_throttle: Arc<LoginThrottle>,
}

impl AppState {
    /// Builds the state, including the OpenAI and Binance clients (which
    /// fail only if the TLS backend cannot be initialised). The Binance
    /// stream is not started here; see [`MarketData::spawn_stream`].
    pub fn new(db: SqlitePool, config: Config) -> Result<Self, reqwest::Error> {
        let openai = OpenAiClient::new(&config)?;
        let market = MarketData::new(config.binance_rest_url.clone(), config.binance_live_updates)?;
        Ok(AppState {
            db,
            config: Arc::new(config),
            openai,
            market,
            login_throttle: Arc::default(),
        })
    }
}
