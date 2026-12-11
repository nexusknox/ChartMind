//! Alert and monitoring service: evaluates active market monitors with the
//! deterministic pattern engine and records alerts.
//!
//! A background task ([`run`]) wakes every [`TICK`]. For each market (pair
//! and timeframe) that has at least one active monitor waiting for a newly
//! closed candle, it loads recent candles from the market data service,
//! runs the pattern engine **once** on the closed candles only, and gives
//! every waiting monitor the detections it asked for. Markets are evaluated
//! concurrently, at most [`MAX_CONCURRENT_MARKETS`] at a time.
//!
//! Repeated alerts are avoided in two ways:
//!
//! - each monitor remembers the newest candle it has evaluated
//!   (`last_candle_time`), so a candle is evaluated once, even across
//!   restarts;
//! - each detection is stored per occurrence (see
//!   [`monitor::record_alert`]); seeing the same pattern again changes
//!   nothing, except that a developing pattern is marked confirmed when it
//!   breaks out.
//!
//! Only current detections become alerts: developing patterns (which the
//! engine drops once they fail or go stale), and confirmed patterns whose
//! breakout candle is among the last [`RECENT_BREAKOUT_CANDLES`] candles.
//! A new monitor therefore does not raise alerts for history.
//!
//! The same pass evaluates users' custom patterns
//! ([`crate::patterns::conditions`]) on the same candles: each newly closed
//! candle is checked once, and a match is stored once per pattern and
//! candle. A custom pattern that has not been evaluated yet starts with the
//! newest closed candle; after an outage it catches up on at most
//! [`CUSTOM_CATCH_UP_CANDLES`] candles.

use std::collections::BTreeMap;
use std::panic::AssertUnwindSafe;
use std::time::Duration;

use futures_util::{FutureExt, StreamExt};
use sqlx::SqlitePool;
use tokio::sync::watch;

use crate::market::service::SETTLE_MILLIS;
use crate::market::{Interval, Kline, MarketData, Symbol, format_price, format_time, now_millis};
use crate::models::custom_pattern::{self, CustomPattern};
use crate::models::monitor::{self, Monitor, NewAlert, Recorded};
use crate::patterns::conditions::{Combine, ConditionKind, Hit, Rule};
use crate::patterns::{self, Analysis, Candle, PatternKind, Status};

/// How often the evaluator wakes up. Candles close at most once a minute,
/// so this bounds how late an alert can be.
pub const TICK: Duration = Duration::from_secs(15);
pub const MAX_CONCURRENT_MARKETS: usize = 4;
/// A confirmed pattern alerts only if it broke out this recently.
pub const RECENT_BREAKOUT_CANDLES: usize = 5;
/// Alerts (and their notifications) are kept this many days.
pub const ALERT_RETENTION_DAYS: i64 = 180;
/// How often old records are pruned.
pub const PRUNE_EVERY: Duration = Duration::from_secs(60 * 60);

/// The most candles a custom pattern evaluates in one pass, if several
/// closed since its last evaluation.
pub const CUSTOM_CATCH_UP_CANDLES: usize = 5;

/// Open time of the newest candle that has closed (and settled) at `now`.
pub fn latest_closed_open_time(now: i64, interval: Interval) -> i64 {
    let ms = interval.millis();
    ((now - SETTLE_MILLIS).div_euclid(ms) - 1) * ms
}

/// Whether a monitor or custom pattern whose newest evaluated candle opened
/// at `last_candle_time` has a closed candle it has not evaluated yet.
pub fn is_due(last_candle_time: Option<i64>, interval: Interval, now: i64) -> bool {
    last_candle_time.is_none_or(|t| t < latest_closed_open_time(now, interval))
}

fn summary(p: &patterns::DetectedPattern, klines: &[Kline]) -> String {
    let at = |index: usize| format_time(klines[index].open_time);
    let mut parts: Vec<String> = p
        .points
        .iter()
        .map(|k| format!("{} {} ({})", k.label, format_price(k.price), at(k.index)))
        .collect();
    if let Some(b) = p.breakout {
        parts.push(format!(
            "{} {} ({})",
            b.label,
            format_price(b.price),
            at(b.index)
        ));
    }
    format!(
        "Score {}/100 ({}). {}.",
        p.score,
        p.quality(),
        parts.join("; ")
    )
}

/// The alerts a monitor watching `selected` should receive for an
/// analysis of `klines` (closed candles, oldest first, the same series the
/// engine analysed).
pub fn alerts_from(
    klines: &[Kline],
    analysis: &Analysis,
    selected: &[PatternKind],
) -> Vec<NewAlert> {
    let last = klines.len().saturating_sub(1);
    analysis
        .patterns
        .iter()
        .filter(|p| selected.contains(&p.kind))
        .filter(|p| match p.status {
            Status::Developing => true,
            Status::Confirmed => p
                .breakout
                .is_some_and(|b| last - b.index < RECENT_BREAKOUT_CANDLES),
        })
        .map(|p| {
            let first_point = p
                .points
                .iter()
                .map(|k| k.index)
                .min()
                .unwrap_or(p.start_index);
            NewAlert {
                pattern: p.kind,
                confirmed: p.status == Status::Confirmed,
                score: p.score,
                occurrence_time: klines[first_point].open_time,
                start_time: klines[p.start_index].open_time,
                end_time: klines[p.end_index].open_time,
                breakout_time: p.breakout.map(|b| klines[b.index].open_time),
                breakout_price: p.breakout.map(|b| b.price),
                summary: summary(p, klines),
            }
        })
        .collect()
}

/// Describes a custom pattern match in one line, e.g. `All conditions
/// met on the candle opened 2026-01-01 09:00 UTC (close 101.50): ...`.
pub fn custom_summary(rule: &Rule, hits: &[Hit], kline: &Kline) -> String {
    let what = match (rule.combine, rule.conditions.len()) {
        (_, 1) => "Condition met",
        (Combine::All, _) => "All conditions met",
        (Combine::Any, _) => "Conditions met",
    };
    let details: Vec<String> = hits
        .iter()
        .map(|h| match h.condition.kind() {
            // The level of an engulfing candle is its own close, already shown.
            ConditionKind::BullishEngulfing | ConditionKind::BearishEngulfing => h.condition.name(),
            _ => format!("{} (level {})", h.condition.name(), format_price(h.level)),
        })
        .collect();
    format!(
        "{what} on the candle opened {} UTC (close {}): {}.",
        format_time(kline.open_time),
        format_price(kline.close),
        details.join("; ")
    )
}

/// The alerts a custom pattern should receive for `klines` (closed
/// candles, oldest first): matches on candles it has not evaluated yet,
/// at most [`CUSTOM_CATCH_UP_CANDLES`] of the newest, or only the newest
/// candle if it has never been evaluated.
pub fn custom_alerts_from(
    klines: &[Kline],
    candles: &[Candle],
    rule: &Rule,
    last_candle_time: Option<i64>,
) -> Vec<custom_pattern::NewAlert> {
    let unevaluated = match last_candle_time {
        Some(t) => klines.iter().rev().take_while(|k| k.open_time > t).count(),
        None => 1,
    };
    let count = unevaluated.min(CUSTOM_CATCH_UP_CANDLES).min(klines.len());
    rule.matches(candles, klines.len() - count..klines.len())
        .into_iter()
        .map(|m| {
            let kline = &klines[m.index];
            custom_pattern::NewAlert {
                candle_time: kline.open_time,
                close: kline.close,
                summary: custom_summary(rule, &m.hits, kline),
            }
        })
        .collect()
}

/// What one evaluation pass did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PassReport {
    pub markets_evaluated: usize,
    pub monitors_evaluated: usize,
    pub alerts_created: usize,
    pub alerts_confirmed: usize,
    pub custom_patterns_evaluated: usize,
    pub custom_alerts_created: usize,
    pub failures: usize,
}

impl PassReport {
    fn add(&mut self, other: PassReport) {
        self.markets_evaluated += other.markets_evaluated;
        self.monitors_evaluated += other.monitors_evaluated;
        self.alerts_created += other.alerts_created;
        self.alerts_confirmed += other.alerts_confirmed;
        self.custom_patterns_evaluated += other.custom_patterns_evaluated;
        self.custom_alerts_created += other.custom_alerts_created;
        self.failures += other.failures;
    }
}

/// The monitors and custom patterns waiting for one market's new candles.
#[derive(Default)]
struct Waiting {
    monitors: Vec<Monitor>,
    custom: Vec<CustomPattern>,
}

/// Evaluates every active monitor and custom pattern that is due, once.
pub async fn run_once(db: &SqlitePool, market: &MarketData) -> Result<PassReport, sqlx::Error> {
    let now = now_millis();
    let mut groups: BTreeMap<(Symbol, Interval), Waiting> = BTreeMap::new();
    for m in monitor::list_active(db).await? {
        let Some((symbol, interval)) = m.market() else {
            tracing::warn!(monitor_id = m.id, "monitor has an unsupported market");
            continue;
        };
        if is_due(m.last_candle_time, interval, now) {
            groups
                .entry((symbol, interval))
                .or_default()
                .monitors
                .push(m);
        }
    }
    for p in custom_pattern::list_active(db).await? {
        let Some((symbol, interval)) = p.market() else {
            tracing::warn!(
                custom_pattern_id = p.id,
                "custom pattern has an unsupported market"
            );
            continue;
        };
        if is_due(p.last_candle_time, interval, now) {
            groups.entry((symbol, interval)).or_default().custom.push(p);
        }
    }

    let mut report = PassReport::default();
    let mut results = futures_util::stream::iter(groups)
        .map(|((symbol, interval), waiting)| async move {
            let result = evaluate_market(db, market, symbol, interval, waiting).await;
            (symbol, interval, result)
        })
        .buffer_unordered(MAX_CONCURRENT_MARKETS);
    // A database error in one market (say, a monitor deleted while its
    // alert was being written) is logged and counted; the other markets
    // still finish. That market is retried on the next pass, because its
    // monitors' progress was not recorded.
    while let Some((symbol, interval, result)) = results.next().await {
        match result {
            Ok(market_report) => report.add(market_report),
            Err(err) => {
                tracing::error!(%symbol, %interval, %err, "market evaluation failed");
                report.failures += 1;
            }
        }
    }
    Ok(report)
}

/// Shown on the monitor page when market data could not be used.
const DATA_UNAVAILABLE: &str =
    "Market data was unavailable at the last check; it will be retried automatically.";

async fn evaluate_market(
    db: &SqlitePool,
    market: &MarketData,
    symbol: Symbol,
    interval: Interval,
    waiting: Waiting,
) -> Result<PassReport, sqlx::Error> {
    let mut report = PassReport::default();
    let snapshot = match market.candles(symbol, interval).await {
        Ok(s) if !s.stale => s,
        Ok(_) | Err(_) => {
            tracing::warn!(%symbol, %interval, "market data unavailable for monitors");
            for m in &waiting.monitors {
                monitor::record_check(db, m.id, None, Some(DATA_UNAVAILABLE)).await?;
            }
            for p in &waiting.custom {
                custom_pattern::record_check(db, p.id, None, Some(DATA_UNAVAILABLE)).await?;
            }
            report.failures += 1;
            return Ok(report);
        }
    };
    let klines = snapshot.closed().to_vec();
    let Some(newest) = klines.last().map(|k| k.open_time) else {
        return Ok(report);
    };
    let monitors: Vec<Monitor> = waiting
        .monitors
        .into_iter()
        .filter(|m| m.last_candle_time.is_none_or(|t| t < newest))
        .collect();
    let custom: Vec<CustomPattern> = waiting
        .custom
        .into_iter()
        .filter(|p| p.last_candle_time.is_none_or(|t| t < newest))
        .collect();
    if monitors.is_empty() && custom.is_empty() {
        return Ok(report);
    }

    let candles: Option<Vec<Candle>> = klines.iter().map(Kline::to_candle).collect();
    let Some(candles) = candles else {
        tracing::warn!(%symbol, %interval, "market data has an invalid candle");
        for m in &monitors {
            monitor::record_check(db, m.id, Some(newest), Some(DATA_UNAVAILABLE)).await?;
        }
        for p in &custom {
            custom_pattern::record_check(db, p.id, Some(newest), Some(DATA_UNAVAILABLE)).await?;
        }
        report.failures += 1;
        return Ok(report);
    };
    report.markets_evaluated += 1;
    if !monitors.is_empty() {
        evaluate_monitors(db, &klines, &candles, monitors, &mut report).await?;
    }
    evaluate_custom(db, &klines, &candles, custom, &mut report).await?;
    Ok(report)
}

async fn evaluate_monitors(
    db: &SqlitePool,
    klines: &[Kline],
    candles: &[Candle],
    waiting: Vec<Monitor>,
    report: &mut PassReport,
) -> Result<(), sqlx::Error> {
    let newest = klines[klines.len() - 1].open_time;
    let (symbol, interval) = (&waiting[0].symbol, &waiting[0].interval);
    // The engine is pure CPU work; keep it off the async worker threads.
    let owned = candles.to_vec();
    let analysis = tokio::task::spawn_blocking(move || patterns::detect(&owned))
        .await
        .ok()
        .and_then(Result::ok);
    let Some(analysis) = analysis else {
        tracing::warn!(%symbol, %interval, candles = klines.len(), "pattern detection failed");
        for m in &waiting {
            monitor::record_check(db, m.id, Some(newest), Some(DATA_UNAVAILABLE)).await?;
        }
        report.failures += 1;
        return Ok(());
    };

    for m in &waiting {
        for alert in alerts_from(klines, &analysis, &m.pattern_kinds()) {
            match monitor::record_alert(db, m, &alert).await? {
                Recorded::Created => {
                    report.alerts_created += 1;
                    tracing::info!(
                        monitor_id = m.id,
                        user_id = m.user_id,
                        pattern = alert.pattern.slug(),
                        %symbol,
                        %interval,
                        confirmed = alert.confirmed,
                        "pattern alert created"
                    );
                }
                Recorded::Confirmed => {
                    report.alerts_confirmed += 1;
                    tracing::info!(
                        monitor_id = m.id,
                        pattern = alert.pattern.slug(),
                        "pattern alert confirmed"
                    );
                }
                Recorded::Duplicate => {}
            }
        }
        monitor::record_check(db, m.id, Some(newest), None).await?;
        report.monitors_evaluated += 1;
    }
    Ok(())
}

/// Checks each custom pattern's rule on its unevaluated candles. The
/// checks look at a handful of candles each, so they run inline.
async fn evaluate_custom(
    db: &SqlitePool,
    klines: &[Kline],
    candles: &[Candle],
    waiting: Vec<CustomPattern>,
    report: &mut PassReport,
) -> Result<(), sqlx::Error> {
    let newest = klines[klines.len() - 1].open_time;
    for p in &waiting {
        let rule = p.rule();
        for alert in custom_alerts_from(klines, candles, &rule, p.last_candle_time) {
            if custom_pattern::record_alert(db, p, &alert).await? {
                report.custom_alerts_created += 1;
                tracing::info!(
                    custom_pattern_id = p.id,
                    user_id = p.user_id,
                    symbol = %p.symbol,
                    interval = %p.interval,
                    candle_time = alert.candle_time,
                    "custom pattern alert created"
                );
            }
        }
        custom_pattern::record_check(db, p.id, Some(newest), None).await?;
        report.custom_patterns_evaluated += 1;
    }
    Ok(())
}

/// What [`prune`] removed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PruneReport {
    pub market_alerts: u64,
    pub custom_alerts: u64,
    pub ai_requests: u64,
    pub sessions: u64,
}

/// Removes records that are no longer needed, so tables do not grow
/// forever: alerts older than [`ALERT_RETENTION_DAYS`] (their
/// notifications go with them), AI usage records older than a day, and
/// expired sessions.
pub async fn prune(db: &SqlitePool) -> Result<PruneReport, sqlx::Error> {
    Ok(PruneReport {
        market_alerts: monitor::delete_alerts_older_than(db, ALERT_RETENTION_DAYS).await?,
        custom_alerts: custom_pattern::delete_alerts_older_than(db, ALERT_RETENTION_DAYS).await?,
        ai_requests: crate::models::ai_usage::delete_expired(db).await?,
        sessions: crate::models::session::delete_expired(db).await?,
    })
}

/// Runs [`run_once`] every [`TICK`] until `shutdown` becomes `true`. A pass
/// in progress is abandoned at shutdown; its work is safely redone after a
/// restart because progress is only recorded per completed monitor.
pub async fn run(db: SqlitePool, market: MarketData, mut shutdown: watch::Receiver<bool>) {
    tracing::info!("market monitoring started");
    let mut last_prune: Option<std::time::Instant> = None;
    loop {
        if *shutdown.borrow() {
            break;
        }
        if last_prune.is_none_or(|t| t.elapsed() >= PRUNE_EVERY) {
            last_prune = Some(std::time::Instant::now());
            match prune(&db).await {
                Ok(report) if report != PruneReport::default() => {
                    tracing::info!(?report, "old records pruned");
                }
                Ok(_) => {}
                Err(err) => tracing::error!(%err, "pruning old records failed"),
            }
        }
        // A panic in a pass (a bug) is caught and logged so monitoring
        // carries on with the next pass instead of stopping silently.
        let pass = AssertUnwindSafe(run_once(&db, &market)).catch_unwind();
        tokio::select! {
            result = pass => match result {
                Ok(Ok(report)) if report != PassReport::default() => {
                    tracing::info!(?report, "monitoring pass finished");
                }
                Ok(Ok(_)) => {}
                Ok(Err(err)) => tracing::error!(%err, "monitoring pass failed"),
                Err(_) => tracing::error!("monitoring pass panicked; continuing with the next pass"),
            },
            _ = shutdown.changed() => break,
        }
        tokio::select! {
            _ = tokio::time::sleep(TICK) => {}
            _ = shutdown.changed() => break,
        }
    }
    tracing::info!("market monitoring stopped");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patterns::samples;

    fn klines_for(candles: &[Candle], interval: Interval) -> Vec<Kline> {
        candles
            .iter()
            .enumerate()
            .map(|(i, c)| Kline {
                open_time: i as i64 * interval.millis(),
                close_time: (i as i64 + 1) * interval.millis() - 1,
                open: c.open,
                high: c.high,
                low: c.low,
                close: c.close,
                volume: 1.0,
                closed: true,
            })
            .collect()
    }

    /// Quiet candles with a bullish engulfing candle at each of `at`.
    fn engulfing_series(len: usize, at: &[usize]) -> Vec<Candle> {
        (0..len)
            .map(|i| {
                if at.contains(&i) {
                    Candle::new(99.5, 107.0, 99.0, 106.0).unwrap()
                } else if at.contains(&(i + 1)) {
                    Candle::new(105.0, 106.0, 99.0, 100.0).unwrap()
                } else {
                    Candle::new(100.0, 100.5, 99.5, 100.2).unwrap()
                }
            })
            .collect()
    }

    #[test]
    fn custom_patterns_check_only_unevaluated_candles() {
        use crate::patterns::conditions::{Combine, Condition, Rule};
        let rule = Rule {
            combine: Combine::Any,
            conditions: vec![Condition::BullishEngulfing],
        };
        let times = |alerts: &[custom_pattern::NewAlert], klines: &[Kline]| -> Vec<usize> {
            alerts
                .iter()
                .map(|a| {
                    klines
                        .iter()
                        .position(|k| k.open_time == a.candle_time)
                        .unwrap()
                })
                .collect()
        };
        // Engulfing candles at 10, 25 and 28 of 30.
        let candles = engulfing_series(30, &[10, 25, 28]);
        let klines = klines_for(&candles, Interval::H1);

        // Never evaluated: only the newest candle, which does not match.
        assert!(custom_alerts_from(&klines, &candles, &rule, None).is_empty());
        // Evaluated up to candle 26: candles 27 to 29 are new.
        let since = Some(klines[26].open_time);
        let alerts = custom_alerts_from(&klines, &candles, &rule, since);
        assert_eq!(times(&alerts, &klines), vec![28]);
        assert!(
            alerts[0]
                .summary
                .starts_with("Condition met on the candle opened")
        );
        assert!(
            alerts[0].summary.contains("bullish engulfing"),
            "{}",
            alerts[0].summary
        );
        // Long behind: at most CUSTOM_CATCH_UP_CANDLES candles (25..=29).
        let alerts = custom_alerts_from(&klines, &candles, &rule, Some(klines[5].open_time));
        assert_eq!(times(&alerts, &klines), vec![25, 28]);
        // Up to date: nothing new.
        let alerts = custom_alerts_from(&klines, &candles, &rule, Some(klines[29].open_time));
        assert!(alerts.is_empty());
    }

    #[test]
    fn latest_closed_candle_waits_for_the_settle_margin() {
        let hour = Interval::H1.millis();
        // 10:00:00.5 — the 09:00 candle has only just ended.
        let now = 10 * hour + 500;
        assert_eq!(latest_closed_open_time(now, Interval::H1), 8 * hour);
        // 10:00:05 — it has settled.
        assert_eq!(
            latest_closed_open_time(10 * hour + 5000, Interval::H1),
            9 * hour
        );
    }

    #[test]
    fn alerts_only_for_selected_and_current_patterns() {
        // Every sample ends with its pattern confirmed near the end, or
        // still developing.
        for sample in samples::SAMPLES {
            let candles = sample.candles();
            let klines = klines_for(&candles, Interval::H1);
            let analysis = patterns::detect(&candles).unwrap();
            let kind = PatternKind::from_slug(sample.slug).unwrap();
            let alerts = alerts_from(&klines, &analysis, &[kind]);
            assert!(!alerts.is_empty(), "{}: its pattern alerts", sample.slug);
            assert!(
                alerts.iter().all(|a| a.pattern == kind),
                "{}: only the selected pattern",
                sample.slug
            );
            for a in &alerts {
                assert!(a.start_time <= a.end_time);
                assert!(a.occurrence_time >= a.start_time);
                assert_eq!(a.confirmed, a.breakout_time.is_some());
                assert!(a.summary.starts_with("Score "), "{}", a.summary);
            }
            let other: Vec<PatternKind> = PatternKind::ALL
                .into_iter()
                .filter(|k| *k != kind)
                .collect();
            let unrelated = alerts_from(&klines, &analysis, &other);
            assert!(unrelated.iter().all(|a| a.pattern != kind));
        }
    }

    #[test]
    fn old_breakouts_do_not_alert() {
        let sample = samples::find("double-top").unwrap();
        let mut candles = sample.candles();
        let analysis = patterns::detect(&candles).unwrap();
        let confirmed = analysis
            .patterns
            .iter()
            .find(|p| p.kind == PatternKind::DoubleTop && p.status == Status::Confirmed)
            .expect("the sample confirms");
        let breakout = confirmed.breakout.unwrap().index;
        let klines = klines_for(&candles, Interval::H1);
        assert!(
            !alerts_from(&klines, &analysis, &[PatternKind::DoubleTop]).is_empty(),
            "recent breakout alerts"
        );

        // Extend the series with quiet candles so the breakout is old.
        let last = *candles.last().unwrap();
        while candles.len() - 1 - breakout < RECENT_BREAKOUT_CANDLES + 3 {
            candles.push(
                Candle::new(
                    last.close,
                    last.close * 1.001,
                    last.close * 0.999,
                    last.close,
                )
                .unwrap(),
            );
        }
        let analysis = patterns::detect(&candles).unwrap();
        let klines = klines_for(&candles, Interval::H1);
        assert!(
            alerts_from(&klines, &analysis, &[PatternKind::DoubleTop])
                .iter()
                .all(|a| !a.confirmed || a.breakout_time != Some(klines[breakout].open_time)),
            "an old breakout is history, not an alert"
        );
    }
}
