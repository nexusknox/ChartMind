//! Live candle updates over Binance's public WebSocket API.
//!
//! One connection subscribes to the candle ("kline") stream of every
//! supported pair and interval — 18 streams, far below Binance's limit of
//! 1024 per connection. Each update replaces the latest candle kept in a
//! [`LiveStore`]; Binance sends one roughly every two seconds per stream.
//!
//! Connections drop: Binance closes every connection after 24 hours, and
//! networks fail. [`run`] reconnects with exponential backoff (1 s up to
//! 60 s) and treats a connection that has been silent for
//! [`STALE_AFTER`] as dead. It stops when the shutdown signal fires.

use std::collections::HashMap;
use std::sync::RwLock;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use url::Url;

use super::{Interval, Kline, Symbol, now_millis};

/// A connection that delivers nothing for this long is replaced.
pub const STALE_AFTER: Duration = Duration::from_secs(60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const MIN_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// A connection that stayed up this long resets the backoff.
const HEALTHY_CONNECTION: Duration = Duration::from_secs(60);
/// Kline messages are well under 1 KB; refuse anything absurd.
const MAX_MESSAGE_BYTES: usize = 64 * 1024;

/// What the stream knows about one pair and interval.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiveCandle {
    /// The newest candle seen, closed or still forming.
    pub latest: Kline,
    /// The newest candle seen with its final (closed) values.
    pub last_closed: Option<Kline>,
    /// When the last update arrived.
    pub received_at: Instant,
}

/// Connection health, shown on the market pages.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamStatus {
    pub enabled: bool,
    pub connected: bool,
    /// Unix milliseconds of the last message received.
    pub last_message_at: Option<i64>,
    /// How many times the connection has been re-established.
    pub reconnects: u32,
    pub last_error: Option<String>,
}

/// Latest candles from the stream, shared with request handlers.
#[derive(Debug, Default)]
pub struct LiveStore {
    candles: RwLock<HashMap<(Symbol, Interval), LiveCandle>>,
    status: RwLock<StreamStatus>,
}

impl LiveStore {
    pub fn new(enabled: bool) -> Self {
        LiveStore {
            candles: RwLock::default(),
            status: RwLock::new(StreamStatus {
                enabled,
                ..StreamStatus::default()
            }),
        }
    }

    /// The live candle for a market, if one arrived within `max_age`.
    pub fn get(&self, symbol: Symbol, interval: Interval, max_age: Duration) -> Option<LiveCandle> {
        let candles = self.candles.read().ok()?;
        candles
            .get(&(symbol, interval))
            .filter(|c| c.received_at.elapsed() <= max_age)
            .copied()
    }

    pub fn status(&self) -> StreamStatus {
        self.status.read().map(|s| s.clone()).unwrap_or_default()
    }

    /// Records one candle update. Older updates than the one already held
    /// (possible right after a reconnect) are ignored.
    pub fn update(&self, symbol: Symbol, interval: Interval, kline: Kline) {
        let Ok(mut candles) = self.candles.write() else {
            return;
        };
        let now = Instant::now();
        match candles.get_mut(&(symbol, interval)) {
            Some(entry) if kline.open_time < entry.latest.open_time => {}
            Some(entry) => {
                entry.latest = kline;
                entry.received_at = now;
                if kline.closed {
                    entry.last_closed = Some(kline);
                }
            }
            None => {
                candles.insert(
                    (symbol, interval),
                    LiveCandle {
                        latest: kline,
                        last_closed: kline.closed.then_some(kline),
                        received_at: now,
                    },
                );
            }
        }
    }

    fn set_status(&self, change: impl FnOnce(&mut StreamStatus)) {
        if let Ok(mut status) = self.status.write() {
            change(&mut status);
        }
    }
}

/// Stream names for every supported market, e.g. `btcusdt@kline_1h`.
pub fn stream_names() -> Vec<String> {
    Symbol::ALL
        .into_iter()
        .flat_map(|s| {
            Interval::ALL
                .into_iter()
                .map(move |i| format!("{}@kline_{}", s.slug(), i.as_str()))
        })
        .collect()
}

/// The subscription request sent after connecting.
pub fn subscribe_message() -> String {
    json!({ "method": "SUBSCRIBE", "params": stream_names(), "id": 1 }).to_string()
}

/// What one text message contained.
#[derive(Debug, PartialEq)]
pub enum Event {
    Candle(Symbol, Interval, Kline),
    /// The reply to our subscription request.
    Subscribed,
    /// Binance reported an error (e.g. an invalid request).
    Error(String),
    Ignored,
}

fn field_number(k: &Value, key: &str) -> Option<f64> {
    k.get(key)?
        .as_str()?
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
}

/// Parses one message from the raw stream endpoint.
pub fn parse_message(text: &str) -> Event {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return Event::Ignored;
    };
    if let Some(error) = value.get("error") {
        let msg = error
            .get("msg")
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        return Event::Error(msg.chars().take(200).collect());
    }
    if value.get("id").is_some() && value.get("result").is_some() {
        return Event::Subscribed;
    }
    if value.get("e").and_then(Value::as_str) != Some("kline") {
        return Event::Ignored;
    }
    let Some(k) = value.get("k") else {
        return Event::Ignored;
    };
    let parsed = (|| {
        let symbol = Symbol::parse(k.get("s")?.as_str()?)?;
        let interval = Interval::parse(k.get("i")?.as_str()?)?;
        let kline = Kline {
            open_time: k.get("t")?.as_i64()?,
            close_time: k.get("T")?.as_i64()?,
            open: field_number(k, "o")?,
            high: field_number(k, "h")?,
            low: field_number(k, "l")?,
            close: field_number(k, "c")?,
            volume: field_number(k, "v")?,
            closed: k.get("x")?.as_bool()?,
        };
        kline.to_candle()?;
        Some(Event::Candle(symbol, interval, kline))
    })();
    parsed.unwrap_or(Event::Ignored)
}

/// Why a connection ended.
enum Ended {
    Shutdown,
    Failed(String),
}

/// Keeps a connection open until `shutdown` becomes `true`, reconnecting
/// after failures.
pub async fn run(
    ws_url: Url,
    store: std::sync::Arc<LiveStore>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut backoff = MIN_BACKOFF;
    let mut attempts: u32 = 0;
    loop {
        if *shutdown.borrow() {
            break;
        }
        let started = Instant::now();
        match connect_and_read(&ws_url, &store, &mut shutdown).await {
            Ended::Shutdown => break,
            Ended::Failed(reason) => {
                store.set_status(|s| {
                    s.connected = false;
                    s.last_error = Some(reason.clone());
                });
                tracing::warn!(%reason, "Binance stream disconnected");
            }
        }
        attempts += 1;
        if started.elapsed() >= HEALTHY_CONNECTION {
            backoff = MIN_BACKOFF;
        }
        tracing::info!(
            seconds = backoff.as_secs(),
            attempt = attempts,
            "reconnecting to Binance stream"
        );
        tokio::select! {
            _ = tokio::time::sleep(backoff) => {}
            _ = shutdown.changed() => break,
        }
        backoff = (backoff * 2).min(MAX_BACKOFF);
        store.set_status(|s| s.reconnects = attempts);
    }
    store.set_status(|s| s.connected = false);
    tracing::info!("Binance stream stopped");
}

async fn connect_and_read(
    ws_url: &Url,
    store: &LiveStore,
    shutdown: &mut watch::Receiver<bool>,
) -> Ended {
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let connect =
        tokio_tungstenite::connect_async_with_config(ws_url.as_str(), Some(config), false);
    let mut socket = tokio::select! {
        result = tokio::time::timeout(CONNECT_TIMEOUT, connect) => match result {
            Ok(Ok((socket, _response))) => socket,
            Ok(Err(err)) => return Ended::Failed(format!("connect failed: {err}")),
            Err(_) => return Ended::Failed("connect timed out".into()),
        },
        _ = shutdown.changed() => return Ended::Shutdown,
    };
    if let Err(err) = socket.send(Message::text(subscribe_message())).await {
        return Ended::Failed(format!("subscribe failed: {err}"));
    }
    store.set_status(|s| {
        s.connected = true;
        s.last_error = None;
    });
    tracing::info!("connected to Binance stream");

    loop {
        let next = tokio::select! {
            next = tokio::time::timeout(STALE_AFTER, socket.next()) => next,
            _ = shutdown.changed() => {
                let _ = socket.close(None).await;
                return Ended::Shutdown;
            }
        };
        let message = match next {
            Err(_) => return Ended::Failed("no data received for 60 seconds".into()),
            Ok(None) => return Ended::Failed("connection closed".into()),
            Ok(Some(Err(err))) => return Ended::Failed(format!("read failed: {err}")),
            Ok(Some(Ok(message))) => message,
        };
        store.set_status(|s| s.last_message_at = Some(now_millis()));
        match message {
            Message::Text(text) => match parse_message(text.as_str()) {
                Event::Candle(symbol, interval, kline) => store.update(symbol, interval, kline),
                Event::Subscribed => tracing::debug!("subscribed to Binance streams"),
                Event::Error(msg) => return Ended::Failed(format!("Binance error: {msg}")),
                Event::Ignored => {}
            },
            // Pings are answered automatically by tungstenite.
            Message::Close(_) => return Ended::Failed("closed by Binance".into()),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kline_message(open_time: i64, close: &str, closed: bool) -> String {
        format!(
            r#"{{"e":"kline","E":1,"s":"BTCUSDT","k":{{"t":{open_time},"T":{},"s":"BTCUSDT","i":"1m","o":"100","c":"{close}","h":"110","l":"90","v":"5","x":{closed}}}}}"#,
            open_time + 59_999
        )
    }

    #[test]
    fn subscribes_to_every_market() {
        let names = stream_names();
        assert_eq!(names.len(), 18);
        assert!(names.contains(&"solusdt@kline_4h".to_owned()));
        assert!(subscribe_message().contains("\"SUBSCRIBE\""));
    }

    #[test]
    fn parses_kline_updates() {
        match parse_message(&kline_message(60_000, "105.5", false)) {
            Event::Candle(Symbol::BtcUsdt, Interval::M1, k) => {
                assert_eq!(k.open_time, 60_000);
                assert_eq!(k.close, 105.5);
                assert!(!k.closed);
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(
            parse_message(r#"{"result":null,"id":1}"#),
            Event::Subscribed
        );
        assert!(matches!(
            parse_message(r#"{"error":{"code":2,"msg":"Invalid request"},"id":1}"#),
            Event::Error(_)
        ));
        // Unsupported pairs, bad numbers and impossible candles are ignored.
        assert_eq!(
            parse_message(&kline_message(0, "105", true).replace("BTCUSDT", "DOGEUSDT")),
            Event::Ignored
        );
        assert_eq!(
            parse_message(&kline_message(0, "abc", true)),
            Event::Ignored
        );
        assert_eq!(
            parse_message(&kline_message(0, "200", true)),
            Event::Ignored
        );
        assert_eq!(parse_message("garbage"), Event::Ignored);
    }

    #[test]
    fn store_keeps_the_newest_candle_and_last_closed_one() {
        let store = LiveStore::new(true);
        let Event::Candle(s, i, first) = parse_message(&kline_message(60_000, "101", true)) else {
            panic!()
        };
        let Event::Candle(_, _, second) = parse_message(&kline_message(120_000, "102", false))
        else {
            panic!()
        };
        let Event::Candle(_, _, stale) = parse_message(&kline_message(0, "99", true)) else {
            panic!()
        };
        store.update(s, i, first);
        store.update(s, i, second);
        store.update(s, i, stale);
        let live = store.get(s, i, Duration::from_secs(5)).unwrap();
        assert_eq!(live.latest, second);
        assert_eq!(live.last_closed, Some(first));
        assert!(
            store
                .get(Symbol::EthUsdt, i, Duration::from_secs(5))
                .is_none()
        );
    }
}
