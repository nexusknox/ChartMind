//! Geometry for the server-drawn candlestick charts on the pattern
//! scanner pages. Everything is converted to SVG coordinates here, so the
//! templates only place shapes and need no JavaScript.

use std::ops::Range;

use crate::patterns::{Candle, DetectedPattern};

/// SVG viewBox size. The chart scales to its container.
pub const WIDTH: f64 = 1000.0;
const PLOT_LEFT: f64 = 8.0;
/// Room on the right for price labels.
const PLOT_RIGHT: f64 = 920.0;
const PLOT_TOP: f64 = 14.0;

/// Rounds to one decimal place: plenty for SVG, and keeps the HTML small.
fn r(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

pub struct CandleMark {
    pub x: f64,
    pub wick_top: f64,
    pub wick_bottom: f64,
    pub body_x: f64,
    pub body_y: f64,
    pub body_width: f64,
    pub body_height: f64,
    pub rising: bool,
}

pub struct GridLine {
    pub y: f64,
    pub label: String,
}

/// A shaded band over a pattern's candles (overview chart).
pub struct SpanMark {
    pub x: f64,
    pub width: f64,
    pub number: usize,
    /// Where the number label sits.
    pub label_x: f64,
}

pub struct LineMark {
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
    pub label: &'static str,
    /// Lines drawn as given (a flag's pole and box) rather than levels.
    pub structural: bool,
}

pub struct PointMark {
    pub x: f64,
    pub y: f64,
    pub label: &'static str,
    /// Put the text above the point (highs) or below it (lows).
    pub text_y: f64,
}

pub struct CandleChart {
    /// Unique per page, for the SVG clip path.
    pub id: String,
    pub height: f64,
    pub plot_left: f64,
    pub plot_right: f64,
    pub plot_top: f64,
    pub plot_bottom: f64,
    pub label_x: f64,
    pub candles: Vec<CandleMark>,
    pub grid: Vec<GridLine>,
    pub spans: Vec<SpanMark>,
    pub lines: Vec<LineMark>,
    pub points: Vec<PointMark>,
    pub breakout: Option<PointMark>,
    /// Text alternative describing the chart.
    pub description: String,
}

/// Maps candle positions and prices in `range` onto the plot area.
struct Scale {
    start: usize,
    slot: f64,
    max: f64,
    min: f64,
    bottom: f64,
}

impl Scale {
    /// `padding` is the share of the price range left free above and
    /// below the candles (room for labels).
    fn new(candles: &[Candle], range: &Range<usize>, height: f64, padding: f64) -> Self {
        let visible = &candles[range.clone()];
        let hi = visible.iter().map(|c| c.high).fold(f64::MIN, f64::max);
        let lo = visible.iter().map(|c| c.low).fold(f64::MAX, f64::min);
        // Flat data still needs a non-zero range.
        let pad = ((hi - lo) * padding).max(hi.abs() * 0.001).max(1e-9);
        Scale {
            start: range.start,
            slot: (PLOT_RIGHT - PLOT_LEFT) / range.len().max(1) as f64,
            max: hi + pad,
            min: lo - pad,
            bottom: height - 14.0,
        }
    }

    fn x(&self, index: f64) -> f64 {
        PLOT_LEFT + self.slot * (index - self.start as f64 + 0.5)
    }

    fn y(&self, price: f64) -> f64 {
        PLOT_TOP + (self.max - price) / (self.max - self.min) * (self.bottom - PLOT_TOP)
    }
}

fn base(
    id: String,
    candles: &[Candle],
    range: Range<usize>,
    height: f64,
    padding: f64,
    fmt_price: &dyn Fn(f64) -> String,
) -> (CandleChart, Scale) {
    let scale = Scale::new(candles, &range, height, padding);
    let body_width = (scale.slot * 0.7).max(0.6);
    let marks = range
        .clone()
        .map(|i| {
            let c = candles[i];
            let x = scale.x(i as f64);
            let (top, bottom) = (c.open.max(c.close), c.open.min(c.close));
            let body_y = scale.y(top);
            CandleMark {
                x: r(x),
                wick_top: r(scale.y(c.high)),
                wick_bottom: r(scale.y(c.low)),
                body_x: r(x - body_width / 2.0),
                body_y: r(body_y),
                body_width: r(body_width).max(0.6),
                body_height: r((scale.y(bottom) - body_y).max(0.8)),
                rising: c.close >= c.open,
            }
        })
        .collect();
    let grid = (0..=4)
        .map(|k| {
            let price = scale.min + (scale.max - scale.min) * k as f64 / 4.0;
            GridLine {
                y: r(scale.y(price)),
                label: fmt_price(price),
            }
        })
        .collect();
    let chart = CandleChart {
        id,
        height,
        plot_left: PLOT_LEFT,
        plot_right: PLOT_RIGHT,
        plot_top: PLOT_TOP,
        plot_bottom: scale.bottom,
        label_x: PLOT_RIGHT + 8.0,
        candles: marks,
        grid,
        spans: Vec::new(),
        lines: Vec::new(),
        points: Vec::new(),
        breakout: None,
        description: String::new(),
    };
    (chart, scale)
}

/// The whole series, with each detected pattern's candles shaded and
/// numbered (pattern 1 is the first in `patterns`).
pub fn overview(
    candles: &[Candle],
    patterns: &[DetectedPattern],
    fmt_price: &dyn Fn(f64) -> String,
) -> CandleChart {
    let (mut chart, scale) = base(
        "overview".into(),
        candles,
        0..candles.len(),
        340.0,
        0.06,
        fmt_price,
    );
    chart.spans = patterns
        .iter()
        .enumerate()
        .map(|(n, p)| {
            let x = scale.x(p.start_index as f64 - 0.5);
            let width = scale.slot * (p.end_index - p.start_index + 1) as f64;
            SpanMark {
                x: r(x),
                width: r(width),
                number: n + 1,
                label_x: r(x + width / 2.0),
            }
        })
        .collect();
    chart.description = format!(
        "Candlestick chart of all {} candles with {} detected pattern{} shaded.",
        candles.len(),
        patterns.len(),
        if patterns.len() == 1 { "" } else { "s" }
    );
    chart
}

/// A close-up of one pattern: its candles plus some context, with its
/// lines, swing points and breakout drawn on top.
pub fn pattern_detail(
    candles: &[Candle],
    pattern: &DetectedPattern,
    number: usize,
    fmt_price: &dyn Fn(f64) -> String,
) -> CandleChart {
    let span = pattern.end_index - pattern.start_index + 1;
    let context = (span / 4).clamp(4, 20);
    let start = pattern.start_index.saturating_sub(context);
    let end = (pattern.end_index + context / 2 + 1).min(candles.len());
    let (mut chart, scale) = base(
        format!("pattern-{number}"),
        candles,
        start..end,
        280.0,
        0.15,
        fmt_price,
    );

    chart.lines = pattern
        .lines
        .iter()
        .map(|l| LineMark {
            x1: r(scale.x(l.start_index as f64)),
            y1: r(scale.y(l.start_price)),
            x2: r(scale.x(l.end_index as f64)),
            y2: r(scale.y(l.end_price)),
            label: l.label,
            structural: matches!(l.label, "Pole" | "Flag edge"),
        })
        .collect();
    chart.points = pattern
        .points
        .iter()
        .map(|p| {
            let y = scale.y(p.price);
            let c = candles[p.index];
            // Highs are labelled above, lows below.
            let is_high = (p.price - c.high).abs() <= (p.price - c.low).abs();
            PointMark {
                x: r(scale.x(p.index as f64)),
                y: r(y),
                label: p.label,
                text_y: r(if is_high { y - 8.0 } else { y + 16.0 }),
            }
        })
        .collect();
    chart.breakout = pattern.breakout.map(|b| {
        let y = scale.y(b.price);
        PointMark {
            x: r(scale.x(b.index as f64)),
            y: r(y),
            label: b.label,
            text_y: r(y + 16.0),
        }
    });
    chart.description = format!(
        "Close-up of pattern {number}, {}, over candles {} to {}.",
        pattern.kind.name().to_lowercase(),
        pattern.start_index + 1,
        pattern.end_index + 1
    );
    chart
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patterns::{detect, samples};

    fn price(p: f64) -> String {
        format!("{p:.2}")
    }

    #[test]
    fn candles_fill_the_plot_left_to_right() {
        let candles = samples::find("double-top").unwrap().candles();
        let chart = overview(&candles, &[], &price);
        assert_eq!(chart.candles.len(), candles.len());
        let first = &chart.candles[0];
        let last = &chart.candles[candles.len() - 1];
        assert!(first.x > PLOT_LEFT && last.x < PLOT_RIGHT);
        assert!(chart.candles.windows(2).all(|w| w[0].x < w[1].x));
        // Higher prices are drawn higher up (smaller y).
        for (mark, candle) in chart.candles.iter().zip(&candles) {
            assert!(
                mark.wick_top <= mark.body_y
                    && mark.body_y + mark.body_height <= mark.wick_bottom + 0.1
            );
            assert_eq!(mark.rising, candle.close >= candle.open);
        }
        assert_eq!(chart.grid.len(), 5);
    }

    #[test]
    fn overview_shades_each_pattern() {
        let candles = samples::find("double-top").unwrap().candles();
        let analysis = detect(&candles).unwrap();
        let chart = overview(&candles, &analysis.patterns, &price);
        assert_eq!(chart.spans.len(), analysis.patterns.len());
        assert_eq!(chart.spans[0].number, 1);
        assert!(chart.spans[0].width > 0.0);
    }

    #[test]
    fn detail_places_points_on_their_candles() {
        let candles = samples::find("head-and-shoulders").unwrap().candles();
        let analysis = detect(&candles).unwrap();
        let p = &analysis.patterns[0];
        let chart = pattern_detail(&candles, p, 1, &price);
        assert_eq!(chart.points.len(), p.points.len());
        assert_eq!(chart.lines.len(), p.lines.len());
        assert!(chart.breakout.is_some());
        // The head is the highest point, so it has the smallest y.
        let head = chart.points.iter().find(|pt| pt.label == "Head").unwrap();
        assert!(chart.points.iter().all(|pt| pt.y >= head.y));
        assert!(head.text_y < head.y);
    }

    #[test]
    fn flat_data_does_not_divide_by_zero() {
        let flat = Candle {
            open: 5.0,
            high: 5.0,
            low: 5.0,
            close: 5.0,
        };
        let chart = overview(&vec![flat; 30], &[], &price);
        assert!(chart.candles.iter().all(|c| c.body_y.is_finite()));
    }
}
