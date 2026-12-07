//! Binance public REST API: historical candles and the current price.
//!
//! Binance limits each IP address by request "weight" per minute and
//! answers `429` when the limit is reached, then `418` (a temporary ban)
//! for clients that keep going. This client therefore:
//!
//! - reads the `X-MBX-USED-WEIGHT-1M` header after every response and
//!   pauses until the next minute once usage passes [`WEIGHT_SOFT_LIMIT`];
//! - honours `Retry-After` on `429`/`418` and refuses further requests
//!   locally until it has passed, so a burst of page views cannot turn a
//!   rate limit into a ban.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::StatusCode;
use reqwest::header::RETRY_AFTER;
use serde_json::Value;
use url::Url;

use super::{Interval, Kline, Symbol, now_millis};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Candle responses are about 150 bytes per candle; 1000 candles fit
/// comfortably.
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
/// Binance's maximum `limit` for `/api/v3/klines`.
pub const MAX_KLINES: usize = 1000;
/// Binance allows 6000 weight per minute per IP. Stay well below it.
pub const WEIGHT_SOFT_LIMIT: u32 = 4800;
/// Used when a 429/418 response has no usable `Retry-After`.
const DEFAULT_RATE_LIMIT_PAUSE: Duration = Duration::from_secs(60);
const DEFAULT_BAN_PAUSE: Duration = Duration::from_secs(300);
/// Never pause longer than this, whatever the server says.
const MAX_PAUSE: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum MarketError {
    #[error("Binance rate limit reached; retry in {retry_after_secs}s")]
    RateLimited { retry_after_secs: u64 },
    #[error("Binance has temporarily blocked requests; retry in {retry_after_secs}s")]
    Banned { retry_after_secs: u64 },
    #[error("Binance unavailable (status {0})")]
    Unavailable(u16),
    #[error("Binance rejected the request (status {0})")]
    Rejected(u16),
    #[error("request to Binance timed out")]
    Timeout,
    #[error("could not reach Binance: {0}")]
    Network(String),
    #[error("Binance response was too large")]
    TooLarge,
    #[error("invalid response from Binance: {0}")]
    InvalidResponse(String),
}

impl MarketError {
    /// A message that is safe to show on a page.
    pub fn user_message(&self) -> &'static str {
        match self {
            MarketError::RateLimited { .. } | MarketError::Banned { .. } => {
                "Binance is limiting requests right now. Market data will be back in a minute or two."
            }
            MarketError::Unavailable(_) | MarketError::Network(_) | MarketError::Timeout => {
                "Binance could not be reached. Try again shortly."
            }
            MarketError::Rejected(_) | MarketError::TooLarge | MarketError::InvalidResponse(_) => {
                "Binance returned unexpected market data. Try again shortly."
            }
        }
    }
}

#[derive(Debug, Default)]
struct RateState {
    /// No requests are sent before this instant.
    paused_until: Option<Instant>,
    /// Whether the pause comes from a `418` ban (affects the error type).
    banned: bool,
    /// Last weight reported by Binance for the current minute.
    used_weight: u32,
}

/// Client for Binance's public market data endpoints. Cheap to clone; all
/// clones share one rate-limit state.
#[derive(Clone)]
pub struct BinanceRest {
    http: reqwest::Client,
    base: Url,
    rate: Arc<Mutex<RateState>>,
}

impl BinanceRest {
    pub fn new(base: Url) -> Result<Self, reqwest::Error> {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .connect_timeout(CONNECT_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("ChartMind/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(BinanceRest {
            http,
            base,
            rate: Arc::default(),
        })
    }

    /// The latest `limit` candles, oldest first. The last one is usually
    /// still forming (`closed == false`).
    pub async fn klines(
        &self,
        symbol: Symbol,
        interval: Interval,
        limit: usize,
    ) -> Result<Vec<Kline>, MarketError> {
        let limit = limit.clamp(1, MAX_KLINES).to_string();
        let body = self
            .get(
                "/api/v3/klines",
                &[
                    ("symbol", symbol.binance()),
                    ("interval", interval.as_str()),
                    ("limit", &limit),
                ],
            )
            .await?;
        parse_klines(&body, now_millis())
    }

    /// The latest traded price.
    pub async fn price(&self, symbol: Symbol) -> Result<f64, MarketError> {
        let body = self
            .get("/api/v3/ticker/price", &[("symbol", symbol.binance())])
            .await?;
        parse_price(&body, symbol)
    }

    /// Weight used in the current minute, as last reported by Binance.
    pub fn used_weight(&self) -> u32 {
        self.rate.lock().map(|r| r.used_weight).unwrap_or(0)
    }

    fn check_pause(&self) -> Result<(), MarketError> {
        let mut rate = self.rate.lock().expect("rate state poisoned");
        if let Some(until) = rate.paused_until {
            let now = Instant::now();
            if now < until {
                let retry_after_secs = (until - now).as_secs().max(1);
                return Err(if rate.banned {
                    MarketError::Banned { retry_after_secs }
                } else {
                    MarketError::RateLimited { retry_after_secs }
                });
            }
            rate.paused_until = None;
            rate.banned = false;
        }
        Ok(())
    }

    fn pause(&self, duration: Duration, banned: bool) {
        let duration = duration.min(MAX_PAUSE);
        let mut rate = self.rate.lock().expect("rate state poisoned");
        let until = Instant::now() + duration;
        if rate.paused_until.is_none_or(|current| current < until) {
            rate.paused_until = Some(until);
        }
        rate.banned |= banned;
        tracing::warn!(
            seconds = duration.as_secs(),
            banned,
            "pausing Binance requests"
        );
    }

    fn record_weight(&self, response: &reqwest::Response) {
        let Some(weight) = response
            .headers()
            .get("x-mbx-used-weight-1m")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u32>().ok())
        else {
            return;
        };
        let near_limit = {
            let mut rate = self.rate.lock().expect("rate state poisoned");
            rate.used_weight = weight;
            weight >= WEIGHT_SOFT_LIMIT
        };
        if near_limit {
            // Weight resets at the start of each minute.
            let into_minute = (now_millis().rem_euclid(60_000)) as u64;
            self.pause(Duration::from_millis(60_000 - into_minute + 1000), false);
        }
    }

    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Vec<u8>, MarketError> {
        self.check_pause()?;
        let mut url = self.base.clone();
        url.set_path(path);
        url.query_pairs_mut().clear().extend_pairs(query);

        let mut response = self.http.get(url).send().await.map_err(request_error)?;
        self.record_weight(&response);

        let status = response.status();
        if status == StatusCode::TOO_MANY_REQUESTS || status == StatusCode::IM_A_TEAPOT {
            let banned = status == StatusCode::IM_A_TEAPOT;
            let pause = retry_after(&response).unwrap_or(if banned {
                DEFAULT_BAN_PAUSE
            } else {
                DEFAULT_RATE_LIMIT_PAUSE
            });
            self.pause(pause, banned);
            let retry_after_secs = pause.min(MAX_PAUSE).as_secs();
            return Err(if banned {
                MarketError::Banned { retry_after_secs }
            } else {
                MarketError::RateLimited { retry_after_secs }
            });
        }
        if status.is_server_error() {
            return Err(MarketError::Unavailable(status.as_u16()));
        }
        if !status.is_success() {
            return Err(MarketError::Rejected(status.as_u16()));
        }

        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(request_error)? {
            if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err(MarketError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }
}

fn request_error(err: reqwest::Error) -> MarketError {
    if err.is_timeout() {
        MarketError::Timeout
    } else {
        // Only the error kind is kept; URLs carry no secrets here, but
        // keep messages short.
        MarketError::Network(if err.is_connect() {
            "connection failed".into()
        } else {
            "request failed".into()
        })
    }
}

fn retry_after(response: &reqwest::Response) -> Option<Duration> {
    response
        .headers()
        .get(RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

fn number(value: &Value, what: &str) -> Result<f64, MarketError> {
    // Binance sends prices as strings to keep their precision.
    let parsed = match value {
        Value::String(s) => s.parse::<f64>().ok(),
        Value::Number(n) => n.as_f64(),
        _ => None,
    };
    parsed
        .filter(|v| v.is_finite())
        .ok_or_else(|| MarketError::InvalidResponse(format!("{what} is not a number")))
}

fn millis(value: &Value, what: &str) -> Result<i64, MarketError> {
    value
        .as_i64()
        .filter(|v| *v >= 0)
        .ok_or_else(|| MarketError::InvalidResponse(format!("{what} is not a timestamp")))
}

/// Parses a `/api/v3/klines` response. A candle whose close time is not
/// yet in the past (relative to `now`) is marked as still forming.
pub fn parse_klines(body: &[u8], now: i64) -> Result<Vec<Kline>, MarketError> {
    let value: Value = serde_json::from_slice(body)
        .map_err(|_| MarketError::InvalidResponse("not JSON".into()))?;
    let rows = value
        .as_array()
        .ok_or_else(|| MarketError::InvalidResponse("expected a list of candles".into()))?;
    let mut klines: Vec<Kline> = Vec::with_capacity(rows.len());
    for row in rows {
        let fields = row
            .as_array()
            .filter(|f| f.len() >= 7)
            .ok_or_else(|| MarketError::InvalidResponse("candle has too few fields".into()))?;
        let kline = Kline {
            open_time: millis(&fields[0], "open time")?,
            open: number(&fields[1], "open")?,
            high: number(&fields[2], "high")?,
            low: number(&fields[3], "low")?,
            close: number(&fields[4], "close")?,
            volume: number(&fields[5], "volume")?,
            close_time: millis(&fields[6], "close time")?,
            closed: false,
        };
        let kline = Kline {
            closed: kline.close_time < now,
            ..kline
        };
        if let Some(previous) = klines.last()
            && previous.open_time >= kline.open_time
        {
            return Err(MarketError::InvalidResponse(
                "candles are not in time order".into(),
            ));
        }
        klines.push(kline);
    }
    Ok(klines)
}

/// Parses a `/api/v3/ticker/price` response for `symbol`.
pub fn parse_price(body: &[u8], symbol: Symbol) -> Result<f64, MarketError> {
    let value: Value = serde_json::from_slice(body)
        .map_err(|_| MarketError::InvalidResponse("not JSON".into()))?;
    if value.get("symbol").and_then(Value::as_str) != Some(symbol.binance()) {
        return Err(MarketError::InvalidResponse(
            "price is for another symbol".into(),
        ));
    }
    let price = number(
        value
            .get("price")
            .ok_or_else(|| MarketError::InvalidResponse("missing price".into()))?,
        "price",
    )?;
    if price <= 0.0 {
        return Err(MarketError::InvalidResponse(
            "price is not positive".into(),
        ));
    }
    Ok(price)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KLINES: &str = r#"[
        [1700000000000,"100.0","110.5","95.25","105.0","12.5",1700003599999,"0",10,"0","0","0"],
        [1700003600000,"105.0","106.0","101.0","102.0","3.0",1700007199999,"0",4,"0","0","0"]
    ]"#;

    #[test]
    fn parses_klines_and_marks_the_forming_candle() {
        let klines = parse_klines(KLINES.as_bytes(), 1_700_005_000_000).unwrap();
        assert_eq!(klines.len(), 2);
        assert_eq!(klines[0].open_time, 1_700_000_000_000);
        assert_eq!(klines[0].high, 110.5);
        assert_eq!(klines[0].low, 95.25);
        assert!(klines[0].closed);
        assert!(!klines[1].closed, "its close time is still in the future");

        let later = parse_klines(KLINES.as_bytes(), 1_700_007_200_000).unwrap();
        assert!(later[1].closed);
    }

    #[test]
    fn rejects_malformed_klines() {
        for body in [
            "{}",
            "not json",
            "[[1,2,3]]",
            r#"[[1700000000000,"abc","1","1","1","1",1700000059999]]"#,
            r#"[[1700000000000,"NaN","1","1","1","1",1700000059999]]"#,
            r#"[[-5,"1","1","1","1","1",1700000059999]]"#,
            // Out of order.
            r#"[[2000,"1","1","1","1","1",2999],[1000,"1","1","1","1","1",1999]]"#,
        ] {
            assert!(parse_klines(body.as_bytes(), 0).is_err(), "{body}");
        }
    }

    #[test]
    fn parses_prices_for_the_requested_symbol_only() {
        let body = br#"{"symbol":"BTCUSDT","price":"43125.50000000"}"#;
        assert_eq!(parse_price(body, Symbol::BtcUsdt).unwrap(), 43125.5);
        assert!(parse_price(body, Symbol::EthUsdt).is_err());
        assert!(parse_price(br#"{"symbol":"BTCUSDT","price":"0"}"#, Symbol::BtcUsdt).is_err());
        assert!(parse_price(br#"{"symbol":"BTCUSDT"}"#, Symbol::BtcUsdt).is_err());
    }
}
