//! The market data service used by the rest of the application: recent
//! candles and the current price for a pair, from a small cache that is
//! refreshed over REST and kept current by the WebSocket stream.
//!
//! Caching rules:
//!
//! - Candle history is fetched over REST ([`HISTORY_CANDLES`] candles) and
//!   reused for [`HISTORY_TTL`]. Concurrent requests for the same market
//!   share one fetch.
//! - On top of the cached history, the newest live candle from the stream
//!   (if it arrived within [`LIVE_MAX_AGE`]) replaces or extends the last
//!   candle, so pages stay current between refreshes.
//! - If Binance cannot be reached, cached history up to [`STALE_LIMIT`]
//!   old is still served and marked stale.
//! - Prices come from the live 1-minute candle when it is fresh, otherwise
//!   from the REST ticker, cached for [`PRICE_TTL`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::watch;
use tokio::task::JoinHandle;
use url::Url;

use super::rest::{BinanceRest, MarketError};
use super::stream::{self, LiveStore, StreamStatus};
use super::{Interval, Kline, Symbol, now_millis};

/// Candles fetched per market: enough history for the pattern engine.
pub const HISTORY_CANDLES: usize = 500;
pub const HISTORY_TTL: Duration = Duration::from_secs(30);
/// Live updates older than this are not trusted (the stream may be down).
pub const LIVE_MAX_AGE: Duration = Duration::from_secs(30);
/// Serve cached history this old when Binance is unreachable.
pub const STALE_LIMIT: Duration = Duration::from_secs(15 * 60);
pub const PRICE_TTL: Duration = Duration::from_secs(5);
/// A candle counts as closed this long after its interval ends. Binance
/// finalises it at the boundary; the margin covers clock differences.
pub const SETTLE_MILLIS: i64 = 1500;

struct CachedSeries {
    klines: Vec<Kline>,
    fetched: Instant,
}

type SeriesSlot = Arc<tokio::sync::Mutex<Option<CachedSeries>>>;

/// Candles for one market at one moment.
#[derive(Debug, Clone)]
pub struct MarketSnapshot {
    pub symbol: Symbol,
    pub interval: Interval,
    /// Oldest first. The last candle may still be forming.
    pub klines: Vec<Kline>,
    /// Whether a live stream update was applied.
    pub live: bool,
    /// Set when Binance could not be reached and older cached data is
    /// shown instead.
    pub stale: bool,
}

impl MarketSnapshot {
    /// Only the closed candles: the ones whose values are final.
    pub fn closed(&self) -> &[Kline] {
        let end = self
            .klines
            .iter()
            .rposition(|k| k.closed)
            .map_or(0, |i| i + 1);
        &self.klines[..end]
    }

    /// The candle still forming, if any.
    pub fn forming(&self) -> Option<&Kline> {
        self.klines.last().filter(|k| !k.closed)
    }
}

/// Where a price came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PriceSource {
    Live,
    Rest,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PriceQuote {
    pub price: f64,
    pub source: PriceSource,
}

/// Market data access shared by all requests. Cheap to clone.
#[derive(Clone)]
pub struct MarketData {
    rest: BinanceRest,
    live: Arc<LiveStore>,
    series: Arc<Mutex<HashMap<(Symbol, Interval), SeriesSlot>>>,
    prices: Arc<Mutex<HashMap<Symbol, (Instant, f64)>>>,
}

impl MarketData {
    pub fn new(rest_url: Url, live_enabled: bool) -> Result<Self, reqwest::Error> {
        Ok(MarketData {
            rest: BinanceRest::new(rest_url)?,
            live: Arc::new(LiveStore::new(live_enabled)),
            series: Arc::default(),
            prices: Arc::default(),
        })
    }

    /// Starts the WebSocket stream in the background. It runs until
    /// `shutdown` becomes `true`.
    pub fn spawn_stream(&self, ws_url: Url, shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
        tokio::spawn(stream::run(ws_url, self.live.clone(), shutdown))
    }

    pub fn stream_status(&self) -> StreamStatus {
        self.live.status()
    }

    /// The store the stream writes to (exposed for tests).
    pub fn live_store(&self) -> &LiveStore {
        &self.live
    }

    /// Recent candles for a market, oldest first.
    pub async fn candles(
        &self,
        symbol: Symbol,
        interval: Interval,
    ) -> Result<MarketSnapshot, MarketError> {
        let slot = {
            let mut map = self.series.lock().expect("series cache poisoned");
            map.entry((symbol, interval)).or_default().clone()
        };
        // Holding the per-market lock across the fetch means concurrent
        // requests for the same market wait for one fetch instead of each
        // sending their own.
        let mut cached = slot.lock().await;
        // History is also refreshed as soon as a candle that was still
        // forming when it was fetched has ended, so closed candles always
        // carry Binance's final values rather than a mid-candle snapshot.
        let now = now_millis();
        let fresh = cached.as_ref().is_some_and(|c| {
            c.fetched.elapsed() < HISTORY_TTL
                && !c
                    .klines
                    .iter()
                    .any(|k| !k.closed && k.close_time + SETTLE_MILLIS < now)
        });
        let mut stale = false;
        if !fresh {
            match self.rest.klines(symbol, interval, HISTORY_CANDLES).await {
                Ok(klines) if !klines.is_empty() => {
                    *cached = Some(CachedSeries {
                        klines,
                        fetched: Instant::now(),
                    });
                }
                Ok(_) => {
                    return Err(MarketError::InvalidResponse("no candles returned".into()));
                }
                Err(err) => match cached.as_ref() {
                    Some(c) if c.fetched.elapsed() < STALE_LIMIT => {
                        tracing::warn!(%err, %symbol, %interval, "serving cached candles");
                        stale = true;
                    }
                    _ => return Err(err),
                },
            }
        }
        let mut klines = cached
            .as_ref()
            .map(|c| c.klines.clone())
            .unwrap_or_default();
        drop(cached);

        let mut live = false;
        if let Some(update) = self.live.get(symbol, interval, LIVE_MAX_AGE) {
            if let Some(closed) = update.last_closed {
                live |= merge(&mut klines, closed, interval);
            }
            live |= merge(&mut klines, update.latest, interval);
        }
        // A candle whose interval has ended is closed even if the update
        // saying so has not arrived yet. (In a snapshot that is not stale,
        // its values came from a fetch or update made after it ended.)
        for k in klines
            .iter_mut()
            .filter(|k| !k.closed && k.close_time + SETTLE_MILLIS < now)
        {
            k.closed = true;
        }
        if klines.len() > HISTORY_CANDLES {
            klines.drain(..klines.len() - HISTORY_CANDLES);
        }
        Ok(MarketSnapshot {
            symbol,
            interval,
            klines,
            live,
            stale,
        })
    }

    /// The current price of a pair.
    pub async fn price(&self, symbol: Symbol) -> Result<PriceQuote, MarketError> {
        if let Some(update) = self.live.get(symbol, Interval::M1, Duration::from_secs(10)) {
            return Ok(PriceQuote {
                price: update.latest.close,
                source: PriceSource::Live,
            });
        }
        if let Some((at, price)) = self
            .prices
            .lock()
            .expect("price cache poisoned")
            .get(&symbol)
            && at.elapsed() < PRICE_TTL
        {
            return Ok(PriceQuote {
                price: *price,
                source: PriceSource::Rest,
            });
        }
        let price = self.rest.price(symbol).await?;
        self.prices
            .lock()
            .expect("price cache poisoned")
            .insert(symbol, (Instant::now(), price));
        Ok(PriceQuote {
            price,
            source: PriceSource::Rest,
        })
    }
}

/// Applies a live candle to a series. It replaces the candle with the same
/// open time, or is appended when it directly follows the last one.
/// Anything else (older data, or a gap) is ignored; the next REST refresh
/// fills gaps. Returns whether the series changed.
pub fn merge(klines: &mut Vec<Kline>, update: Kline, interval: Interval) -> bool {
    let Some(last) = klines.last_mut() else {
        return false;
    };
    if update.open_time == last.open_time {
        *last = update;
        true
    } else if update.open_time == last.open_time + interval.millis() {
        klines.push(update);
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(open_time: i64, close: f64, closed: bool) -> Kline {
        Kline {
            open_time,
            close_time: open_time + 59_999,
            open: 100.0,
            high: 120.0,
            low: 80.0,
            close,
            volume: 1.0,
            closed,
        }
    }

    #[test]
    fn merge_replaces_or_appends_only_adjacent_candles() {
        let mut series = vec![k(0, 100.0, true), k(60_000, 101.0, false)];
        assert!(merge(&mut series, k(60_000, 102.0, false), Interval::M1));
        assert_eq!(series.len(), 2);
        assert_eq!(series[1].close, 102.0);

        assert!(merge(&mut series, k(120_000, 103.0, false), Interval::M1));
        assert_eq!(series.len(), 3);

        // A gap or an old candle is ignored.
        assert!(!merge(&mut series, k(300_000, 104.0, false), Interval::M1));
        assert!(!merge(&mut series, k(0, 99.0, true), Interval::M1));
        assert_eq!(series.len(), 3);
    }

    #[test]
    fn snapshot_separates_closed_and_forming_candles() {
        let snapshot = MarketSnapshot {
            symbol: Symbol::BtcUsdt,
            interval: Interval::M1,
            klines: vec![
                k(0, 1.0, true),
                k(60_000, 1.0, true),
                k(120_000, 1.0, false),
            ],
            live: false,
            stale: false,
        };
        assert_eq!(snapshot.closed().len(), 2);
        assert_eq!(snapshot.forming().unwrap().open_time, 120_000);
    }
}
