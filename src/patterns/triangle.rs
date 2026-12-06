//! Ascending, descending and symmetrical triangles.
//!
//! A triangle is looked for in every run of 5 to 7 consecutive swings
//! (so each boundary is touched at least twice and one of them three
//! times). The upper boundary runs through the first and last swing high
//! of the run, the lower boundary through the first and last swing low.
//! The longest run that passes every rule is kept for each end swing.

use super::{
    Bias, Context, Criterion, DetectedPattern, Draft, KeyPoint, Line, Outcome, PatternKind, Swing,
    SwingKind, pct, scan_breakout,
};

/// Fewest consecutive swings in a triangle.
pub const MIN_SWINGS: usize = 5;
/// Most consecutive swings considered for one triangle.
pub const MAX_SWINGS: usize = 7;
/// Smallest starting width, in average true ranges.
pub const MIN_WIDTH_ATR: f64 = 2.0;
/// A "flat" boundary: its swings spread over at most this share of the
/// starting width.
pub const FLAT_TOLERANCE: f64 = 0.1;
/// A "rising" or "falling" boundary: every swing must move at least this
/// share of the starting width beyond the previous one.
pub const MIN_STEP: f64 = 0.05;
/// Middle swings may sit this share of the starting width off their
/// boundary, and closes inside the triangle may poke this far outside.
pub const LINE_TOLERANCE: f64 = 0.15;
/// Fewest candles a triangle is given to break out (unless its lines
/// meet sooner).
pub const MIN_BREAKOUT_WAIT: usize = 10;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    Ascending,
    Descending,
    Symmetrical,
}

fn line_through(label: &'static str, first: Swing, last: Swing) -> Line {
    Line {
        label,
        start_index: first.index,
        start_price: first.price,
        end_index: last.index,
        end_price: last.price,
    }
}

fn spread(swings: &[Swing]) -> f64 {
    let max = swings.iter().map(|s| s.price).fold(f64::MIN, f64::max);
    let min = swings.iter().map(|s| s.price).fold(f64::MAX, f64::min);
    max - min
}

/// Each swing at least `step` above (`rising`) or below the previous one.
fn trends(swings: &[Swing], step: f64, rising: bool) -> bool {
    swings.windows(2).all(|w| {
        if rising {
            w[1].price > w[0].price + step
        } else {
            w[1].price < w[0].price - step
        }
    })
}

/// Largest distance of any swing from its boundary.
fn max_deviation(swings: &[Swing], line: &Line) -> f64 {
    swings
        .iter()
        .map(|s| (s.price - line.price_at(s.index)).abs())
        .fold(0.0, f64::max)
}

pub(crate) fn triangles(ctx: &Context) -> Vec<DetectedPattern> {
    let mut found = Vec::new();
    for end in 0..ctx.swings.len() {
        for len in (MIN_SWINGS..=MAX_SWINGS).rev() {
            if end + 1 < len {
                continue;
            }
            let window = &ctx.swings[end + 1 - len..=end];
            if let Some(pattern) = evaluate(ctx, window) {
                found.push(pattern);
                break;
            }
        }
    }
    found
}

fn evaluate(ctx: &Context, window: &[Swing]) -> Option<DetectedPattern> {
    let highs: Vec<Swing> = window
        .iter()
        .copied()
        .filter(|s| s.kind == SwingKind::High)
        .collect();
    let lows: Vec<Swing> = window
        .iter()
        .copied()
        .filter(|s| s.kind == SwingKind::Low)
        .collect();
    let (first, last) = (window[0], window[window.len() - 1]);

    let mut upper = line_through("Upper boundary", highs[0], highs[highs.len() - 1]);
    let mut lower = line_through("Lower boundary", lows[0], lows[lows.len() - 1]);
    let width_start = upper.price_at(first.index) - lower.price_at(first.index);
    let width_end = upper.price_at(last.index) - lower.price_at(last.index);
    let atr = ctx.atr[last.index];
    if width_start <= 0.0 || width_end <= 0.0 || width_end >= width_start {
        return None;
    }
    if width_start < MIN_WIDTH_ATR * atr {
        return None;
    }

    let flat = FLAT_TOLERANCE * width_start;
    let step = MIN_STEP * width_start;
    let flat_highs = spread(&highs) <= flat;
    let flat_lows = spread(&lows) <= flat;
    let rising_lows = trends(&lows, step, true);
    let falling_highs = trends(&highs, step, false);
    let shape = if flat_highs && rising_lows {
        Shape::Ascending
    } else if flat_lows && falling_highs {
        Shape::Descending
    } else if falling_highs && rising_lows {
        Shape::Symmetrical
    } else {
        return None;
    };

    let tolerance = LINE_TOLERANCE * width_start;
    let deviation = max_deviation(&highs, &upper).max(max_deviation(&lows, &lower));
    if deviation > tolerance {
        return None;
    }
    // Price must have stayed inside the triangle while it formed.
    let inside = (first.index..=last.index).all(|j| {
        let close = ctx.candles[j].close;
        close <= upper.price_at(j) + tolerance && close >= lower.price_at(j) - tolerance
    });
    if !inside {
        return None;
    }

    // Candles until the boundaries meet; a breakout must come before that.
    let closing_speed = (width_start - width_end) / (last.index - first.index).max(1) as f64;
    let to_apex = (width_end / closing_speed).floor() as usize;
    if to_apex < 1 {
        return None;
    }
    let span = last.index - first.index;
    let max_wait = span.max(MIN_BREAKOUT_WAIT).min(to_apex);

    let above = |j: usize, close: f64| close > upper.price_at(j);
    let below = |j: usize, close: f64| close < lower.price_at(j);
    let outcome = match shape {
        Shape::Ascending => scan_breakout(
            ctx.candles,
            last.index,
            max_wait,
            |j, c| above(j, c.close),
            |j, c| below(j, c.close),
        ),
        Shape::Descending => scan_breakout(
            ctx.candles,
            last.index,
            max_wait,
            |j, c| below(j, c.close),
            |j, c| above(j, c.close),
        ),
        Shape::Symmetrical => scan_breakout(
            ctx.candles,
            last.index,
            max_wait,
            |j, c| above(j, c.close) || below(j, c.close),
            |_, _| false,
        ),
    };
    if outcome == Outcome::Rejected {
        return None;
    }

    let (kind, bias, labels) = match shape {
        Shape::Ascending => (
            PatternKind::AscendingTriangle,
            Bias::Bullish,
            ("Flat resistance", "Rising support"),
        ),
        Shape::Descending => (
            PatternKind::DescendingTriangle,
            Bias::Bearish,
            ("Falling resistance", "Flat support"),
        ),
        Shape::Symmetrical => {
            let bias = match outcome {
                Outcome::Confirmed(j) if above(j, ctx.candles[j].close) => Bias::Bullish,
                Outcome::Confirmed(_) => Bias::Bearish,
                _ => Bias::Neutral,
            };
            (
                PatternKind::SymmetricalTriangle,
                bias,
                ("Falling resistance", "Rising support"),
            )
        }
    };
    upper.label = labels.0;
    lower.label = labels.1;

    let confirmed = matches!(outcome, Outcome::Confirmed(_));
    let in_atr = width_start / atr;
    let contraction = 1.0 - width_end / width_start;
    let criteria = vec![
        Criterion::new(
            "Boundary touches",
            25,
            (window.len() - 4) as f64 / 3.0,
            format!(
                "{} swing highs and {} swing lows touch the boundaries",
                highs.len(),
                lows.len()
            ),
        ),
        Criterion::new(
            "Clean boundaries",
            20,
            1.0 - deviation / tolerance,
            format!(
                "Swings sit at most {} of the starting width off their boundary (limit {})",
                pct(deviation / width_start),
                pct(LINE_TOLERANCE)
            ),
        ),
        Criterion::new(
            "Range contraction",
            20,
            contraction / 0.6,
            format!(
                "The range narrowed by {} while the triangle formed",
                pct(contraction)
            ),
        ),
        Criterion::new(
            "Triangle size",
            10,
            (in_atr - MIN_WIDTH_ATR) / 3.0 * 0.5 + 0.5,
            format!(
                "Starting width is {in_atr:.1}× the average candle range (minimum {MIN_WIDTH_ATR})"
            ),
        ),
        Criterion::new(
            "Breakout",
            25,
            if confirmed { 1.0 } else { 0.0 },
            match (confirmed, shape) {
                (true, _) => "A candle closed outside the triangle".into(),
                (false, Shape::Ascending) => "No close above the flat resistance yet".into(),
                (false, Shape::Descending) => "No close below the flat support yet".into(),
                (false, Shape::Symmetrical) => "No close outside either boundary yet".into(),
            },
        ),
    ];

    let points = window
        .iter()
        .map(|s| KeyPoint {
            label: match s.kind {
                SwingKind::High => "Swing high",
                SwingKind::Low => "Swing low",
            },
            index: s.index,
            price: s.price,
        })
        .collect();
    let draft = Draft {
        kind,
        bias,
        points,
        lines: vec![upper, lower],
        fixed_lines: vec![],
        criteria,
    };
    Some(draft.finish(outcome, ctx))
}

#[cfg(test)]
mod tests {
    use crate::patterns::samples::{candles_from_path, find};
    use crate::patterns::{Bias, Candle, DetectedPattern, PatternKind, Status, detect};

    fn of_kind(candles: &[Candle], kind: PatternKind) -> Vec<DetectedPattern> {
        detect(candles)
            .unwrap()
            .patterns
            .into_iter()
            .filter(|p| p.kind == kind)
            .collect()
    }

    #[test]
    fn ascending_triangle_sample_breaks_out_upwards() {
        let candles = find("ascending-triangle").unwrap().candles();
        let found = of_kind(&candles, PatternKind::AscendingTriangle);
        assert_eq!(found.len(), 1, "{found:#?}");
        let p = &found[0];
        assert_eq!(p.status, Status::Confirmed);
        assert_eq!(p.bias, Bias::Bullish);
        assert_eq!(p.points.len(), 7);
        assert_eq!(p.lines[0].label, "Flat resistance");
        let breakout = p.breakout.unwrap();
        assert!(breakout.price > p.lines[0].price_at(breakout.index));
        assert_eq!(p.criteria.iter().map(|c| c.weight).sum::<u32>(), 100);
    }

    #[test]
    fn descending_triangle_sample_breaks_down() {
        let candles = find("descending-triangle").unwrap().candles();
        let found = of_kind(&candles, PatternKind::DescendingTriangle);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].status, Status::Confirmed);
        assert_eq!(found[0].bias, Bias::Bearish);
        assert_eq!(found[0].lines[1].label, "Flat support");
    }

    #[test]
    fn symmetrical_triangle_takes_the_breakout_direction() {
        let candles = find("symmetrical-triangle").unwrap().candles();
        let found = of_kind(&candles, PatternKind::SymmetricalTriangle);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].status, Status::Confirmed);
        assert_eq!(found[0].bias, Bias::Bullish);

        // The same squeeze breaking downwards reads as bearish.
        let down = candles_from_path(
            &[100.0, 110.0, 90.0, 130.0, 100.0, 124.0, 106.0, 118.0, 96.0],
            6,
        );
        let found = of_kind(&down, PatternKind::SymmetricalTriangle);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].bias, Bias::Bearish);
    }

    #[test]
    fn triangle_still_inside_its_lines_is_developing_and_neutral() {
        // Stops three candles after the last swing low, still inside.
        let mut candles = candles_from_path(
            &[100.0, 90.0, 130.0, 100.0, 124.0, 106.0, 118.0, 111.0, 116.0],
            6,
        );
        candles.truncate(45);
        let found = of_kind(&candles, PatternKind::SymmetricalTriangle);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].status, Status::Developing, "{found:#?}");
        assert_eq!(found[0].bias, Bias::Neutral);
        assert!(found[0].breakout.is_none());
    }

    #[test]
    fn ascending_triangle_breaking_down_is_rejected() {
        let candles = candles_from_path(
            &[
                100.0, 90.0, 120.0, 100.0, 120.2, 106.0, 119.8, 111.0, 115.0, 98.0,
            ],
            6,
        );
        assert!(of_kind(&candles, PatternKind::AscendingTriangle).is_empty());
    }

    #[test]
    fn widening_swings_are_not_a_triangle() {
        let candles = candles_from_path(
            &[100.0, 110.0, 95.0, 115.0, 90.0, 120.0, 85.0, 125.0, 80.0],
            6,
        );
        let analysis = detect(&candles).unwrap();
        assert!(
            analysis.patterns.iter().all(|p| !matches!(
                p.kind,
                PatternKind::AscendingTriangle
                    | PatternKind::DescendingTriangle
                    | PatternKind::SymmetricalTriangle
            )),
            "{:#?}",
            analysis.patterns
        );
    }
}
