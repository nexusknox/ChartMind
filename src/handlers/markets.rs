//! Market pages: current prices and recent candles from Binance.
//!
//! Handlers only shape data from [`crate::market`] for display. The page
//! works without JavaScript; `market.js` polls [`latest`] to keep the price
//! and the forming candle current, and reloads the chart through
//! [`chart_fragment`] when a candle closes.

use askama::Template;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use serde::{Deserialize, Serialize};

use crate::AppState;
use crate::auth::{CsrfToken, RequireUser};
use crate::error::AppError;
use crate::handlers::Nav;
use crate::handlers::candle_chart::{self, CandleChart};
use crate::handlers::patterns::fmt_price;
use crate::market::service::{MarketSnapshot, PriceSource};
use crate::market::{Interval, Kline, MarketError, StreamStatus, Symbol, format_time, now_millis};
use crate::patterns::Candle;

/// Candles drawn on the market chart.
pub const DISPLAY_CANDLES: usize = 120;
/// Closed candles listed in the table under the chart.
const TABLE_CANDLES: usize = 10;
const DEFAULT_INTERVAL: Interval = Interval::H1;

#[derive(Deserialize)]
pub struct IntervalQuery {
    interval: Option<String>,
}

fn parse_market(symbol: &str, query: &IntervalQuery) -> Result<(Symbol, Interval), AppError> {
    let symbol = Symbol::parse(symbol).ok_or(AppError::NotFound)?;
    let interval = match query.interval.as_deref() {
        None | Some("") => DEFAULT_INTERVAL,
        Some(value) => Interval::parse(value).ok_or(AppError::NotFound)?,
    };
    Ok((symbol, interval))
}

fn stream_text(status: &StreamStatus) -> String {
    if !status.enabled {
        "Live updates are turned off; prices refresh from the REST API.".into()
    } else if status.connected {
        "Live updates connected.".into()
    } else {
        "Live updates reconnecting; prices refresh from the REST API meanwhile.".into()
    }
}

struct PriceRow {
    symbol: &'static str,
    slug: &'static str,
    price: Option<String>,
}

#[derive(Template)]
#[template(path = "markets/index.html")]
struct IndexTemplate {
    title: &'static str,
    nav: Nav,
    prices: Vec<PriceRow>,
    stream: String,
    error: Option<&'static str>,
}

/// `GET /markets`: the supported pairs and their current prices.
pub async fn index(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
) -> Result<Html<String>, AppError> {
    let (btc, eth, sol) = tokio::join!(
        state.market.price(Symbol::BtcUsdt),
        state.market.price(Symbol::EthUsdt),
        state.market.price(Symbol::SolUsdt),
    );
    let mut error = None;
    let prices = Symbol::ALL
        .into_iter()
        .zip([btc, eth, sol])
        .map(|(symbol, quote)| PriceRow {
            symbol: symbol.display(),
            slug: symbol.slug(),
            price: match quote {
                Ok(q) => Some(fmt_price(q.price)),
                Err(err) => {
                    tracing::warn!(%err, %symbol, "price unavailable");
                    error = Some(err.user_message());
                    None
                }
            },
        })
        .collect();
    let page = IndexTemplate {
        title: "Markets",
        nav: Nav::new(Some(&user), &csrf),
        prices,
        stream: stream_text(&state.market.stream_status()),
        error,
    };
    Ok(Html(page.render()?))
}

struct IntervalTab {
    code: &'static str,
    current: bool,
}

struct CandleRow {
    time: String,
    open: String,
    high: String,
    low: String,
    close: String,
    volume: String,
    rising: bool,
}

impl CandleRow {
    fn new(k: &Kline) -> Self {
        CandleRow {
            time: format_time(k.open_time),
            open: fmt_price(k.open),
            high: fmt_price(k.high),
            low: fmt_price(k.low),
            close: fmt_price(k.close),
            volume: format!("{:.2}", k.volume),
            rising: k.close >= k.open,
        }
    }
}

/// Everything shown about a market's candles.
struct MarketView {
    chart: Option<CandleChart>,
    chart_note: String,
    forming: Option<CandleRow>,
    forming_closes_at: String,
    recent: Vec<CandleRow>,
    last_closed_open_time: i64,
    stale: bool,
}

fn market_view(snapshot: &MarketSnapshot) -> MarketView {
    let start = snapshot.klines.len().saturating_sub(DISPLAY_CANDLES);
    let shown = &snapshot.klines[start..];
    let candles: Vec<Candle> = shown.iter().filter_map(Kline::to_candle).collect();
    let chart = (candles.len() == shown.len() && !candles.is_empty()).then(|| {
        let mut chart = candle_chart::overview(&candles, &[], &fmt_price);
        chart.id = "market".into();
        chart.description = format!(
            "Candlestick chart of the last {} {} candles of {}.",
            candles.len(),
            snapshot.interval,
            snapshot.symbol
        );
        chart
    });
    let first = shown
        .first()
        .map(|k| format_time(k.open_time))
        .unwrap_or_default();
    let last = shown
        .last()
        .map(|k| format_time(k.open_time))
        .unwrap_or_default();
    let forming = snapshot.forming();
    let closed = snapshot.closed();
    MarketView {
        chart,
        chart_note: format!(
            "{} candles from {first} to {last} (UTC).{}",
            shown.len(),
            if forming.is_some() {
                " The last candle is still forming."
            } else {
                ""
            }
        ),
        forming: forming.map(CandleRow::new),
        forming_closes_at: forming
            .map(|k| format_time(k.close_time + 1))
            .unwrap_or_default(),
        recent: closed
            .iter()
            .rev()
            .take(TABLE_CANDLES)
            .map(CandleRow::new)
            .collect(),
        last_closed_open_time: closed.last().map_or(0, |k| k.open_time),
        stale: snapshot.stale,
    }
}

#[derive(Template)]
#[template(path = "markets/show.html")]
struct ShowTemplate {
    title: String,
    nav: Nav,
    symbol: &'static str,
    slug: &'static str,
    interval: &'static str,
    interval_label: &'static str,
    tabs: Vec<IntervalTab>,
    price: Option<String>,
    price_live: bool,
    stream: String,
    view: Option<MarketView>,
    error: Option<&'static str>,
}

/// `GET /markets/{symbol}?interval=1h`: price, chart and recent candles.
pub async fn show(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
    Path(symbol): Path<String>,
    Query(query): Query<IntervalQuery>,
) -> Result<Response, AppError> {
    let (symbol, interval) = parse_market(&symbol, &query)?;
    let (snapshot, price) = tokio::join!(
        state.market.candles(symbol, interval),
        state.market.price(symbol)
    );
    let mut error = None;
    let view = match snapshot {
        Ok(snapshot) => Some(market_view(&snapshot)),
        Err(err) => {
            tracing::warn!(%err, %symbol, %interval, "candles unavailable");
            error = Some(err.user_message());
            None
        }
    };
    let (price, price_live) = match price {
        Ok(q) => (Some(fmt_price(q.price)), q.source == PriceSource::Live),
        Err(err) => {
            error.get_or_insert(err.user_message());
            (None, false)
        }
    };
    let status = if view.is_none() {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::OK
    };
    let page = ShowTemplate {
        title: format!("{} · {}", symbol.display(), interval),
        nav: Nav::new(Some(&user), &csrf),
        symbol: symbol.display(),
        slug: symbol.slug(),
        interval: interval.as_str(),
        interval_label: interval.label(),
        tabs: Interval::ALL
            .into_iter()
            .map(|i| IntervalTab {
                code: i.as_str(),
                current: i == interval,
            })
            .collect(),
        price,
        price_live,
        stream: stream_text(&state.market.stream_status()),
        view,
        error,
    };
    Ok((status, Html(page.render()?)).into_response())
}

#[derive(Template)]
#[template(path = "markets/chart_fragment.html")]
struct FragmentTemplate {
    view: MarketView,
}

/// `GET /markets/{symbol}/chart?interval=1h`: just the chart and candle
/// table, for `market.js` to swap in when a candle closes.
pub async fn chart_fragment(
    State(state): State<AppState>,
    RequireUser(_user): RequireUser,
    Path(symbol): Path<String>,
    Query(query): Query<IntervalQuery>,
) -> Result<Response, AppError> {
    let (symbol, interval) = parse_market(&symbol, &query)?;
    match state.market.candles(symbol, interval).await {
        Ok(snapshot) => {
            let page = FragmentTemplate {
                view: market_view(&snapshot),
            };
            Ok(Html(page.render()?).into_response())
        }
        Err(err) => Ok(unavailable(&err)),
    }
}

#[derive(Serialize)]
struct LatestCandle {
    open: String,
    high: String,
    low: String,
    close: String,
    closes_at: String,
}

#[derive(Serialize)]
struct Latest {
    price: Option<String>,
    price_live: bool,
    forming: Option<LatestCandle>,
    last_closed_open_time: i64,
    stream: String,
    updated_at: i64,
}

fn unavailable(err: &MarketError) -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(serde_json::json!({ "error": err.user_message() })),
    )
        .into_response()
}

/// `GET /markets/{symbol}/latest?interval=1h`: JSON for live updates.
pub async fn latest(
    State(state): State<AppState>,
    RequireUser(_user): RequireUser,
    Path(symbol): Path<String>,
    Query(query): Query<IntervalQuery>,
) -> Result<Response, AppError> {
    let (symbol, interval) = parse_market(&symbol, &query)?;
    let (snapshot, price) = tokio::join!(
        state.market.candles(symbol, interval),
        state.market.price(symbol)
    );
    let snapshot = match snapshot {
        Ok(s) => s,
        Err(err) => return Ok(unavailable(&err)),
    };
    let forming = snapshot.forming().map(|k| LatestCandle {
        open: fmt_price(k.open),
        high: fmt_price(k.high),
        low: fmt_price(k.low),
        close: fmt_price(k.close),
        closes_at: format_time(k.close_time + 1),
    });
    let body = Latest {
        price: price.as_ref().ok().map(|q| fmt_price(q.price)),
        price_live: price.is_ok_and(|q| q.source == PriceSource::Live),
        forming,
        last_closed_open_time: snapshot.closed().last().map_or(0, |k| k.open_time),
        stream: stream_text(&state.market.stream_status()),
        updated_at: now_millis(),
    };
    Ok(Json(body).into_response())
}
