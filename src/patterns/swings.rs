//! Swing point detection.
//!
//! A swing high is a candle whose high is above the highs of the
//! `window` candles before it and not below the highs of the `window`
//! candles after it (a "fractal" pivot). Swing lows mirror this with lows.
//! Ties go to the earlier candle, so a flat top produces one swing, and
//! perfectly flat data produces none.
//!
//! Because `window` candles must follow a swing, the last `window`
//! candles of a series can never be swings yet: a swing is only reported
//! once it is confirmed by later price action.
//!
//! The raw pivots are then reduced to an alternating high-low-high
//! sequence: of two consecutive highs only the higher is kept, of two
//! consecutive lows only the lower. Every pattern rule works on that
//! alternating sequence.

use super::candle::Candle;

/// Default number of candles on each side a swing must stand out from.
pub const DEFAULT_WINDOW: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwingKind {
    High,
    Low,
}

/// A confirmed swing point: the candle position and its high (for swing
/// highs) or low (for swing lows).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Swing {
    pub kind: SwingKind,
    pub index: usize,
    pub price: f64,
}

fn is_swing_high(candles: &[Candle], i: usize, window: usize) -> bool {
    let h = candles[i].high;
    candles[i - window..i].iter().all(|c| h > c.high)
        && candles[i + 1..=i + window].iter().all(|c| h >= c.high)
}

fn is_swing_low(candles: &[Candle], i: usize, window: usize) -> bool {
    let l = candles[i].low;
    candles[i - window..i].iter().all(|c| l < c.low)
        && candles[i + 1..=i + window].iter().all(|c| l <= c.low)
}

/// Finds swing points and returns them as an alternating sequence,
/// oldest first. `window` must be at least 1.
pub fn find_swings(candles: &[Candle], window: usize) -> Vec<Swing> {
    let window = window.max(1);
    let mut raw = Vec::new();
    if candles.len() < 2 * window + 1 {
        return raw;
    }
    for i in window..candles.len() - window {
        let high = is_swing_high(candles, i, window).then_some(Swing {
            kind: SwingKind::High,
            index: i,
            price: candles[i].high,
        });
        let low = is_swing_low(candles, i, window).then_some(Swing {
            kind: SwingKind::Low,
            index: i,
            price: candles[i].low,
        });
        match (high, low) {
            // A wide candle can be both. A rising candle most likely made
            // its low first, a falling one its high first.
            (Some(h), Some(l)) => {
                if candles[i].close >= candles[i].open {
                    raw.extend([l, h]);
                } else {
                    raw.extend([h, l]);
                }
            }
            (Some(s), None) | (None, Some(s)) => raw.push(s),
            (None, None) => {}
        }
    }
    alternate(raw)
}

/// Collapses runs of same-kind swings to their most extreme member.
fn alternate(raw: Vec<Swing>) -> Vec<Swing> {
    let mut out: Vec<Swing> = Vec::with_capacity(raw.len());
    for swing in raw {
        match out.last_mut() {
            Some(last) if last.kind == swing.kind => {
                let more_extreme = match swing.kind {
                    SwingKind::High => swing.price > last.price,
                    SwingKind::Low => swing.price < last.price,
                };
                if more_extreme {
                    *last = swing;
                }
            }
            _ => out.push(swing),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patterns::samples::candles_from_path;

    fn kinds(swings: &[Swing]) -> Vec<SwingKind> {
        swings.iter().map(|s| s.kind).collect()
    }

    #[test]
    fn finds_peaks_and_troughs_of_a_zigzag() {
        // Waypoints every 5 candles: up to 120, down to 100, up to 130, down to 90.
        let candles = candles_from_path(&[100.0, 120.0, 100.0, 130.0, 90.0], 5);
        let swings = find_swings(&candles, 3);
        assert_eq!(
            kinds(&swings),
            vec![SwingKind::High, SwingKind::Low, SwingKind::High]
        );
        // On a tie (the candle closing at the peak and the next one opening
        // there) the earlier candle is the swing.
        assert_eq!(swings[0].index, 4);
        assert_eq!(swings[1].index, 9);
        assert_eq!(swings[2].index, 14);
        assert!(swings[0].price > 120.0 && swings[2].price > 130.0);
        assert!(swings[1].price < 100.0);
    }

    #[test]
    fn flat_data_has_no_swings() {
        let candle = Candle {
            open: 50.0,
            high: 50.0,
            low: 50.0,
            close: 50.0,
        };
        assert!(find_swings(&vec![candle; 40], 3).is_empty());
    }

    #[test]
    fn too_short_series_has_no_swings() {
        let candles = candles_from_path(&[100.0, 110.0], 3);
        assert!(find_swings(&candles, 3).is_empty());
    }

    #[test]
    fn last_window_candles_are_not_swings_yet() {
        // The peak is 2 candles from the end: not confirmed with window 3.
        let mut candles = candles_from_path(&[100.0, 90.0, 120.0], 10);
        candles.truncate(candles.len() - 8);
        let swings = find_swings(&candles, 3);
        assert!(swings.iter().all(|s| s.index + 3 < candles.len()));
    }

    #[test]
    fn equal_highs_produce_one_swing() {
        let flat_top = Candle {
            open: 10.0,
            high: 12.0,
            low: 9.5,
            close: 10.0,
        };
        let low = Candle {
            open: 9.0,
            high: 9.5,
            low: 8.0,
            close: 9.0,
        };
        let candles = [low, low, low, flat_top, flat_top, low, low, low, low];
        let swings = find_swings(&candles, 3);
        let highs: Vec<_> = swings
            .iter()
            .filter(|s| s.kind == SwingKind::High)
            .collect();
        assert_eq!(highs.len(), 1);
        assert_eq!(highs[0].index, 3);
    }

    #[test]
    fn alternation_keeps_the_most_extreme() {
        let s = |kind, index, price| Swing { kind, index, price };
        let raw = vec![
            s(SwingKind::High, 1, 10.0),
            s(SwingKind::High, 3, 12.0),
            s(SwingKind::Low, 5, 8.0),
            s(SwingKind::Low, 7, 9.0),
            s(SwingKind::High, 9, 11.0),
        ];
        let out = alternate(raw);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].index, 3);
        assert_eq!(out[1].index, 5);
        assert_eq!(out[2].index, 9);
    }
}
