//! Market data service: candles and prices from Binance's public market
//! data API.
//!
//! This module only fetches and keeps market data. It knows nothing about
//! patterns; callers turn closed candles into [`crate::patterns::Candle`]
//! values and run the engine themselves. Only public endpoints are used:
//! there are no API keys and no trading functionality.
//!
//! - [`rest`] fetches historical candles and the current price over HTTPS.
//! - [`stream`] keeps a WebSocket connection open for live candle updates
//!   and reconnects when it drops.
//! - [`service`] combines both behind a small cache.

pub mod rest;
pub mod service;
pub mod stream;

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::patterns::Candle;

pub use rest::{BinanceRest, MarketError};
pub use service::{MarketData, MarketSnapshot};
pub use stream::StreamStatus;

/// The trading pairs ChartMind supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Symbol {
    BtcUsdt,
    EthUsdt,
    SolUsdt,
}

impl Symbol {
    pub const ALL: [Symbol; 3] = [Symbol::BtcUsdt, Symbol::EthUsdt, Symbol::SolUsdt];

    /// Binance's symbol, e.g. `BTCUSDT`.
    pub fn binance(self) -> &'static str {
        match self {
            Symbol::BtcUsdt => "BTCUSDT",
            Symbol::EthUsdt => "ETHUSDT",
            Symbol::SolUsdt => "SOLUSDT",
        }
    }

    /// Human-readable pair, e.g. `BTC/USDT`.
    pub fn display(self) -> &'static str {
        match self {
            Symbol::BtcUsdt => "BTC/USDT",
            Symbol::EthUsdt => "ETH/USDT",
            Symbol::SolUsdt => "SOL/USDT",
        }
    }

    /// Lower-case form used in URLs, stream names and the database.
    pub fn slug(self) -> &'static str {
        match self {
            Symbol::BtcUsdt => "btcusdt",
            Symbol::EthUsdt => "ethusdt",
            Symbol::SolUsdt => "solusdt",
        }
    }

    /// Accepts only the supported pairs, by slug or Binance symbol, so
    /// user input never reaches Binance unchecked.
    pub fn parse(value: &str) -> Option<Symbol> {
        Symbol::ALL
            .into_iter()
            .find(|s| value.eq_ignore_ascii_case(s.slug()))
    }
}

impl fmt::Display for Symbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display())
    }
}

/// The candle intervals ChartMind supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Interval {
    M1,
    M5,
    M15,
    H1,
    H4,
    D1,
}

impl Interval {
    pub const ALL: [Interval; 6] = [
        Interval::M1,
        Interval::M5,
        Interval::M15,
        Interval::H1,
        Interval::H4,
        Interval::D1,
    ];

    /// Binance's interval code, also used in URLs and the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Interval::M1 => "1m",
            Interval::M5 => "5m",
            Interval::M15 => "15m",
            Interval::H1 => "1h",
            Interval::H4 => "4h",
            Interval::D1 => "1d",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Interval::M1 => "1 minute",
            Interval::M5 => "5 minutes",
            Interval::M15 => "15 minutes",
            Interval::H1 => "1 hour",
            Interval::H4 => "4 hours",
            Interval::D1 => "1 day",
        }
    }

    /// Length of one candle in milliseconds.
    pub fn millis(self) -> i64 {
        const MINUTE: i64 = 60_000;
        match self {
            Interval::M1 => MINUTE,
            Interval::M5 => 5 * MINUTE,
            Interval::M15 => 15 * MINUTE,
            Interval::H1 => 60 * MINUTE,
            Interval::H4 => 240 * MINUTE,
            Interval::D1 => 1440 * MINUTE,
        }
    }

    pub fn parse(value: &str) -> Option<Interval> {
        Interval::ALL.into_iter().find(|i| i.as_str() == value)
    }
}

impl fmt::Display for Interval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One Binance candle ("kline"). Times are Unix milliseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Kline {
    pub open_time: i64,
    /// The last millisecond of the candle (`open_time + interval - 1`).
    pub close_time: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
    /// `false` while the candle is still forming. Only closed candles are
    /// final; an open candle's prices change until its interval ends.
    pub closed: bool,
}

impl Kline {
    /// The candle as the pattern engine sees it. Returns `None` for
    /// impossible values (Binance should never send them).
    pub fn to_candle(&self) -> Option<Candle> {
        Candle::new(self.open, self.high, self.low, self.close).ok()
    }
}

/// A stored market as people read it, e.g. `BTC/USDT · 1 hour`. Values the
/// application does not support are shown as stored.
pub fn market_label(symbol: &str, interval: &str) -> String {
    match (Symbol::parse(symbol), Interval::parse(interval)) {
        (Some(s), Some(i)) => format!("{} · {}", s.display(), i.label()),
        _ => format!("{symbol} · {interval}"),
    }
}

/// The market page for a stored market, e.g. `/markets/btcusdt?interval=1h`.
pub fn market_href(symbol: &str, interval: &str) -> String {
    format!("/markets/{symbol}?interval={interval}")
}

/// Formats a price with sensible precision for its size.
pub fn format_price(price: f64) -> String {
    let abs = price.abs();
    if abs >= 1.0 {
        format!("{price:.2}")
    } else if abs >= 0.01 {
        format!("{price:.4}")
    } else {
        format!("{price:.8}")
    }
}

/// Current Unix time in milliseconds.
pub fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Formats Unix milliseconds as `YYYY-MM-DD HH:MM` (UTC).
pub fn format_time(millis: i64) -> String {
    let secs = millis.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        rem / 3600,
        (rem % 3600) / 60
    )
}

/// Days since 1970-01-01 to a calendar date (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markets_are_labelled_and_linked() {
        assert_eq!(market_label("ethusdt", "4h"), "ETH/USDT · 4 hours");
        assert_eq!(market_label("dogeusdt", "2h"), "dogeusdt · 2h");
        assert_eq!(market_href("btcusdt", "1h"), "/markets/btcusdt?interval=1h");
    }

    #[test]
    fn symbols_and_intervals_parse_only_supported_values() {
        assert_eq!(Symbol::parse("btcusdt"), Some(Symbol::BtcUsdt));
        assert_eq!(Symbol::parse("SOLUSDT"), Some(Symbol::SolUsdt));
        for bad in ["", "BTC/USDT", "dogeusdt", "btcusdt&limit=1", "../x"] {
            assert_eq!(Symbol::parse(bad), None, "{bad}");
        }
        assert_eq!(Interval::parse("4h"), Some(Interval::H4));
        for bad in ["", "1M", "2h", "1w", "1h "] {
            assert_eq!(Interval::parse(bad), None, "{bad}");
        }
        assert_eq!(Interval::D1.millis(), 86_400_000);
    }

    #[test]
    fn formats_utc_times() {
        assert_eq!(format_time(0), "1970-01-01 00:00");
        // 2024-02-29 13:45 UTC (leap day).
        assert_eq!(format_time(1_709_214_300_000), "2024-02-29 13:45");
    }
}
