//! Deterministic pattern recognition over OHLC candles.
//!
//! Everything here is plain computation: no I/O, no HTTP, no AI. Given a
//! series of candles (oldest first) the engine:
//!
//! 1. validates the candles ([`candle::validate_series`]);
//! 2. finds confirmed swing highs and lows ([`swings::find_swings`]);
//! 3. checks explicit rules for each supported pattern against those
//!    swings (see the `reversal`, `triangle` and `flag` modules);
//! 4. reports each match with the candles and price levels involved, a
//!    score built from named criteria, and whether the pattern is still
//!    developing or has been confirmed by a breakout.
//!
//! Sizes are measured in multiples of the average true range (ATR) or of
//! the pattern's own height, so the same rules work at any price level.
//!
//! A detected pattern describes past price action. It is not a forecast:
//! patterns fail often, and nothing here predicts what price will do.

pub mod candle;
pub mod conditions;
mod flag;
mod reversal;
pub mod samples;
pub mod swings;
mod triangle;

pub use candle::{Candle, CandleError, SeriesError};
pub use swings::{Swing, SwingKind};

/// The patterns the engine recognises.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PatternKind {
    DoubleTop,
    DoubleBottom,
    HeadAndShoulders,
    InverseHeadAndShoulders,
    AscendingTriangle,
    DescendingTriangle,
    SymmetricalTriangle,
    BullishFlag,
    BearishFlag,
}

impl PatternKind {
    pub const ALL: [PatternKind; 9] = [
        PatternKind::DoubleTop,
        PatternKind::DoubleBottom,
        PatternKind::HeadAndShoulders,
        PatternKind::InverseHeadAndShoulders,
        PatternKind::AscendingTriangle,
        PatternKind::DescendingTriangle,
        PatternKind::SymmetricalTriangle,
        PatternKind::BullishFlag,
        PatternKind::BearishFlag,
    ];

    pub fn name(self) -> &'static str {
        match self {
            PatternKind::DoubleTop => "Double top",
            PatternKind::DoubleBottom => "Double bottom",
            PatternKind::HeadAndShoulders => "Head and shoulders",
            PatternKind::InverseHeadAndShoulders => "Inverse head and shoulders",
            PatternKind::AscendingTriangle => "Ascending triangle",
            PatternKind::DescendingTriangle => "Descending triangle",
            PatternKind::SymmetricalTriangle => "Symmetrical triangle",
            PatternKind::BullishFlag => "Bullish flag",
            PatternKind::BearishFlag => "Bearish flag",
        }
    }

    /// Stable identifier used in URLs, forms and the database.
    pub fn slug(self) -> &'static str {
        match self {
            PatternKind::DoubleTop => "double-top",
            PatternKind::DoubleBottom => "double-bottom",
            PatternKind::HeadAndShoulders => "head-and-shoulders",
            PatternKind::InverseHeadAndShoulders => "inverse-head-and-shoulders",
            PatternKind::AscendingTriangle => "ascending-triangle",
            PatternKind::DescendingTriangle => "descending-triangle",
            PatternKind::SymmetricalTriangle => "symmetrical-triangle",
            PatternKind::BullishFlag => "bullish-flag",
            PatternKind::BearishFlag => "bearish-flag",
        }
    }

    pub fn from_slug(slug: &str) -> Option<PatternKind> {
        PatternKind::ALL.into_iter().find(|k| k.slug() == slug)
    }

    /// The rule the engine applies, in one sentence.
    pub fn rule(self) -> &'static str {
        match self {
            PatternKind::DoubleTop => {
                "Two swing highs at about the same level with a clear dip between them; confirmed when a candle closes below the dip (the neckline)."
            }
            PatternKind::DoubleBottom => {
                "Two swing lows at about the same level with a clear bounce between them; confirmed when a candle closes above the bounce (the neckline)."
            }
            PatternKind::HeadAndShoulders => {
                "Three swing highs where the middle one (the head) is highest and the outer two (the shoulders) are similar; confirmed by a close below the neckline through the two lows."
            }
            PatternKind::InverseHeadAndShoulders => {
                "Three swing lows where the middle one is lowest and the outer two are similar; confirmed by a close above the neckline through the two highs."
            }
            PatternKind::AscendingTriangle => {
                "Swing highs at a flat level while swing lows keep rising; confirmed by a close above the flat top."
            }
            PatternKind::DescendingTriangle => {
                "Swing lows at a flat level while swing highs keep falling; confirmed by a close below the flat bottom."
            }
            PatternKind::SymmetricalTriangle => {
                "Falling swing highs and rising swing lows that squeeze price into a narrowing range; confirmed by a close outside either line."
            }
            PatternKind::BullishFlag => {
                "A fast, strong rise (the pole) followed by a short, shallow pullback or sideways drift; confirmed by a close above the top of the pole."
            }
            PatternKind::BearishFlag => {
                "A fast, strong drop (the pole) followed by a short, shallow bounce or sideways drift; confirmed by a close below the bottom of the pole."
            }
        }
    }
}

/// Whether the decisive breakout has happened yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// The shape is in place but price has not yet closed beyond the
    /// pattern's breakout level. It may still complete or fail.
    Developing,
    /// A candle has closed beyond the breakout level.
    Confirmed,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Developing => "Developing",
            Status::Confirmed => "Confirmed",
        }
    }
}

/// How traders conventionally read the pattern. Not a prediction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bias {
    Bullish,
    Bearish,
    /// A symmetrical triangle before it breaks out either way.
    Neutral,
}

impl Bias {
    pub fn label(self) -> &'static str {
        match self {
            Bias::Bullish => "Bullish",
            Bias::Bearish => "Bearish",
            Bias::Neutral => "Neutral",
        }
    }
}

/// A candle position and price that is part of a pattern.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KeyPoint {
    pub label: &'static str,
    /// Zero-based candle position.
    pub index: usize,
    pub price: f64,
}

/// A straight line between two candle positions, such as a neckline or a
/// triangle boundary. Horizontal levels have equal prices at both ends.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line {
    pub label: &'static str,
    pub start_index: usize,
    pub start_price: f64,
    pub end_index: usize,
    pub end_price: f64,
}

impl Line {
    /// Price on the line (or its extension) at a candle position.
    pub fn price_at(&self, index: usize) -> f64 {
        if self.end_index == self.start_index {
            return self.start_price;
        }
        let slope =
            (self.end_price - self.start_price) / (self.end_index as f64 - self.start_index as f64);
        self.start_price + slope * (index as f64 - self.start_index as f64)
    }

    /// The same line, redrawn to end at `index`.
    fn extended_to(self, index: usize) -> Line {
        Line {
            end_index: index,
            end_price: self.price_at(index),
            ..self
        }
    }
}

/// One named, explicit check that feeds the score.
#[derive(Debug, Clone, PartialEq)]
pub struct Criterion {
    pub name: &'static str,
    /// Share of the score this criterion carries (weights add up to 100).
    pub weight: u32,
    /// How well the criterion is met, from 0.0 (not at all) to 1.0.
    pub value: f64,
    /// Human-readable measurement behind the value.
    pub detail: String,
}

impl Criterion {
    fn new(name: &'static str, weight: u32, value: f64, detail: String) -> Self {
        Criterion {
            name,
            weight,
            value: clamp01(value),
            detail,
        }
    }

    /// Points this criterion contributes to the score.
    pub fn points(&self) -> f64 {
        self.weight as f64 * self.value
    }
}

/// A pattern found in the series.
#[derive(Debug, Clone, PartialEq)]
pub struct DetectedPattern {
    pub kind: PatternKind,
    pub status: Status,
    pub bias: Bias,
    /// First candle of the pattern.
    pub start_index: usize,
    /// Breakout candle for confirmed patterns, the last candle of the
    /// series for developing ones.
    pub end_index: usize,
    /// Swing points that make up the shape.
    pub points: Vec<KeyPoint>,
    /// Necklines, boundaries and levels.
    pub lines: Vec<Line>,
    /// The candle whose close confirmed the pattern.
    pub breakout: Option<KeyPoint>,
    pub criteria: Vec<Criterion>,
    /// 0–100, the weighted sum of the criteria.
    pub score: u8,
}

/// A pattern whose shape matched, before its outcome is attached.
pub(crate) struct Draft {
    pub kind: PatternKind,
    pub bias: Bias,
    pub points: Vec<KeyPoint>,
    /// Lines extended to the end of the pattern (necklines, boundaries).
    pub lines: Vec<Line>,
    /// Lines drawn exactly as given (a flag's pole, its box).
    pub fixed_lines: Vec<Line>,
    pub criteria: Vec<Criterion>,
}

impl Draft {
    /// Attaches the breakout outcome. Lines are extended to the breakout
    /// candle (confirmed) or the last candle (developing).
    fn finish(self, outcome: Outcome, ctx: &Context) -> DetectedPattern {
        let (status, end_index, breakout) = match outcome {
            Outcome::Confirmed(j) => (
                Status::Confirmed,
                j,
                Some(KeyPoint {
                    label: "Breakout close",
                    index: j,
                    price: ctx.candles[j].close,
                }),
            ),
            _ => (Status::Developing, ctx.last_index(), None),
        };
        let start_index = self.points.iter().map(|p| p.index).min().unwrap_or(0);
        let lines = self
            .lines
            .into_iter()
            .map(|l| l.extended_to(end_index))
            .chain(self.fixed_lines)
            .collect();
        let score = score(&self.criteria);
        DetectedPattern {
            kind: self.kind,
            status,
            bias: self.bias,
            start_index,
            end_index,
            points: self.points,
            lines,
            breakout,
            criteria: self.criteria,
            score,
        }
    }
}

impl DetectedPattern {
    /// A plain-words reading of the score.
    pub fn quality(&self) -> &'static str {
        match self.score {
            70.. => "Strong",
            45..=69 => "Moderate",
            _ => "Weak",
        }
    }
}

/// Weighted sum of criteria, scaled to 0–100.
fn score(criteria: &[Criterion]) -> u8 {
    let total: u32 = criteria.iter().map(|c| c.weight).sum();
    if total == 0 {
        return 0;
    }
    let points: f64 = criteria.iter().map(Criterion::points).sum();
    (points / total as f64 * 100.0).round().clamp(0.0, 100.0) as u8
}

fn clamp01(value: f64) -> f64 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

/// Engine settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// Candles on each side a swing point must stand out from.
    pub swing_window: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            swing_window: swings::DEFAULT_WINDOW,
        }
    }
}

/// The result of analysing one series.
#[derive(Debug, Clone, PartialEq)]
pub struct Analysis {
    pub swings: Vec<Swing>,
    /// Detected patterns, most recent first.
    pub patterns: Vec<DetectedPattern>,
}

/// Analyses `candles` with the default settings.
pub fn detect(candles: &[Candle]) -> Result<Analysis, SeriesError> {
    detect_with(candles, Settings::default())
}

/// Analyses `candles` (oldest first).
pub fn detect_with(candles: &[Candle], settings: Settings) -> Result<Analysis, SeriesError> {
    candle::validate_series(candles)?;
    let swings = swings::find_swings(candles, settings.swing_window);
    let ctx = Context {
        candles,
        swings: &swings,
        atr: candle::average_true_range(candles),
    };

    let mut patterns = Vec::new();
    for side in [Side::Top, Side::Bottom] {
        patterns.extend(reversal::double_tops(&ctx, side));
        patterns.extend(reversal::head_and_shoulders(&ctx, side));
        patterns.extend(flag::flags(&ctx, side));
    }
    patterns.extend(triangle::triangles(&ctx));
    let mut patterns = remove_overlaps(patterns);
    patterns.sort_by(|a, b| {
        b.end_index
            .cmp(&a.end_index)
            .then(b.start_index.cmp(&a.start_index))
            .then(b.score.cmp(&a.score))
    });
    Ok(Analysis { swings, patterns })
}

/// When two detections of the same kind cover mostly the same candles,
/// keeps one: the version built from more swing points (for triangles, the
/// most complete drawing of the shape), then the higher score.
fn remove_overlaps(mut patterns: Vec<DetectedPattern>) -> Vec<DetectedPattern> {
    patterns.sort_by(|a, b| {
        b.points
            .len()
            .cmp(&a.points.len())
            .then(b.score.cmp(&a.score))
            .then((b.end_index - b.start_index).cmp(&(a.end_index - a.start_index)))
    });
    let mut kept: Vec<DetectedPattern> = Vec::new();
    for p in patterns {
        let overlaps = kept.iter().any(|k| {
            if k.kind != p.kind {
                return false;
            }
            let shared =
                k.end_index.min(p.end_index) as i64 - k.start_index.max(p.start_index) as i64;
            let shorter = (k.end_index - k.start_index)
                .min(p.end_index - p.start_index)
                .max(1);
            shared as f64 > 0.5 * shorter as f64
        });
        if !overlaps {
            kept.push(p);
        }
    }
    kept
}

/// Data shared by every pattern detector.
pub(crate) struct Context<'a> {
    pub candles: &'a [Candle],
    pub swings: &'a [Swing],
    /// Average true range at each candle.
    pub atr: Vec<f64>,
}

impl Context<'_> {
    fn last_index(&self) -> usize {
        self.candles.len() - 1
    }
}

/// Which way up a pattern is. Bottom patterns are top patterns mirrored,
/// so their rules are written once on "oriented" prices: the price itself
/// for tops, its negative for bottoms. "Above" in oriented terms then means
/// above for tops and below for bottoms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    Top,
    Bottom,
}

impl Side {
    fn sign(self) -> f64 {
        match self {
            Side::Top => 1.0,
            Side::Bottom => -1.0,
        }
    }

    /// The swing kind that forms the pattern's extremes.
    fn peak_kind(self) -> SwingKind {
        match self {
            Side::Top => SwingKind::High,
            Side::Bottom => SwingKind::Low,
        }
    }
}

/// What happened after a pattern's shape was complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// A candle at this position closed beyond the breakout level.
    Confirmed(usize),
    /// The series ended before a breakout or invalidation.
    Developing,
    /// Price invalidated the pattern, or waited too long to break out.
    Rejected,
}

/// Looks at the candles after position `from`, for at most `max_wait`
/// candles. Invalidation is checked before confirmation, so an ambiguous
/// candle never confirms a pattern.
pub(crate) fn scan_breakout(
    candles: &[Candle],
    from: usize,
    max_wait: usize,
    confirms: impl Fn(usize, &Candle) -> bool,
    invalidates: impl Fn(usize, &Candle) -> bool,
) -> Outcome {
    for (j, c) in candles.iter().enumerate().skip(from + 1) {
        if j - from > max_wait {
            return Outcome::Rejected;
        }
        if invalidates(j, c) {
            return Outcome::Rejected;
        }
        if confirms(j, c) {
            return Outcome::Confirmed(j);
        }
    }
    Outcome::Developing
}

/// Least-squares slope of `values` per step.
fn slope(values: &[f64]) -> f64 {
    let n = values.len() as f64;
    if values.len() < 2 {
        return 0.0;
    }
    let mean_x = (n - 1.0) / 2.0;
    let mean_y = values.iter().sum::<f64>() / n;
    let mut num = 0.0;
    let mut den = 0.0;
    for (i, y) in values.iter().enumerate() {
        let dx = i as f64 - mean_x;
        num += dx * (y - mean_y);
        den += dx * dx;
    }
    num / den
}

/// Formats a ratio as a whole percentage for criterion details.
fn pct(ratio: f64) -> String {
    format!("{:.0}%", ratio * 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn criterion(weight: u32, value: f64) -> Criterion {
        Criterion::new("test", weight, value, String::new())
    }

    #[test]
    fn pattern_slugs_round_trip_and_match_the_samples() {
        for kind in PatternKind::ALL {
            assert_eq!(PatternKind::from_slug(kind.slug()), Some(kind));
            assert!(samples::find(kind.slug()).is_some(), "{}", kind.slug());
        }
        assert_eq!(PatternKind::from_slug("Double Top"), None);
    }

    #[test]
    fn slope_of_a_straight_line() {
        assert_eq!(slope(&[1.0, 3.0, 5.0, 7.0]), 2.0);
        assert_eq!(slope(&[4.0, 4.0, 4.0]), 0.0);
        assert_eq!(slope(&[9.0]), 0.0);
    }

    #[test]
    fn score_is_the_weighted_share() {
        assert_eq!(score(&[criterion(50, 1.0), criterion(50, 0.0)]), 50);
        assert_eq!(score(&[criterion(30, 0.5), criterion(70, 1.0)]), 85);
        assert_eq!(score(&[]), 0);
    }

    #[test]
    fn criterion_values_are_clamped() {
        assert_eq!(criterion(10, 3.0).value, 1.0);
        assert_eq!(criterion(10, -1.0).value, 0.0);
        assert_eq!(criterion(10, f64::NAN).value, 0.0);
    }

    #[test]
    fn line_price_extends_beyond_its_ends() {
        let line = Line {
            label: "l",
            start_index: 10,
            start_price: 100.0,
            end_index: 20,
            end_price: 110.0,
        };
        assert_eq!(line.price_at(15), 105.0);
        assert_eq!(line.price_at(30), 120.0);
        assert_eq!(line.extended_to(30).end_price, 120.0);
    }

    #[test]
    fn breakout_scan_outcomes() {
        let candles = samples::candles_from_path(&[100.0, 110.0, 90.0], 5);
        // Closes above 108 confirm; the rise reaches 110 at candle 4.
        let up = scan_breakout(
            &candles,
            0,
            20,
            |_, c| c.close > 108.0,
            |_, c| c.close < 95.0,
        );
        assert_eq!(up, Outcome::Confirmed(4));
        // Invalidation wins when it comes first.
        let down = scan_breakout(
            &candles,
            5,
            20,
            |_, c| c.close > 200.0,
            |_, c| c.close < 95.0,
        );
        assert_eq!(down, Outcome::Rejected);
        // Nothing happens before the data ends.
        let open = scan_breakout(&candles, 0, 20, |_, _| false, |_, _| false);
        assert_eq!(open, Outcome::Developing);
        // Too long without a decision.
        let late = scan_breakout(&candles, 0, 3, |_, _| false, |_, _| false);
        assert_eq!(late, Outcome::Rejected);
    }

    #[test]
    fn rejects_invalid_series_before_analysis() {
        let mut candles = samples::find("double-top").unwrap().candles();
        candles[3].low = -1.0;
        assert!(matches!(
            detect(&candles),
            Err(SeriesError::InvalidCandle { index: 3, .. })
        ));
        assert!(matches!(
            detect(&candles[..5]),
            Err(SeriesError::TooFew { .. })
        ));
    }

    #[test]
    fn every_sample_shows_its_pattern() {
        for sample in samples::SAMPLES {
            let analysis = detect(&sample.candles()).unwrap();
            let names: Vec<_> = analysis
                .patterns
                .iter()
                .map(|p| (p.kind.name(), p.status.label(), p.score))
                .collect();
            println!("{}: {names:?}", sample.slug);
            assert!(
                analysis
                    .patterns
                    .iter()
                    .any(|p| p.kind.name() == sample.name && p.status == Status::Confirmed),
                "{}: {names:?}",
                sample.slug
            );
        }
    }

    /// A noisy random walk from a fixed seed: no panics, sane output.
    #[test]
    fn noisy_series_of_maximum_length() {
        let mut seed: u64 = 42;
        let mut next = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as f64 / (1u64 << 31) as f64 - 0.5
        };
        let mut price = 1000.0;
        let candles: Vec<Candle> = (0..candle::MAX_CANDLES)
            .map(|_| {
                let open = price;
                price = (price + next() * 20.0).max(10.0);
                let close = price;
                Candle {
                    open,
                    high: open.max(close) + next().abs() * 8.0,
                    low: (open.min(close) - next().abs() * 8.0).max(1.0),
                    close,
                }
            })
            .collect();
        let started = std::time::Instant::now();
        let analysis = detect(&candles).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert!(!analysis.swings.is_empty());
        for p in &analysis.patterns {
            assert!(p.start_index <= p.end_index && p.end_index < candles.len());
            assert!(p.score <= 100);
            assert_eq!(p.criteria.iter().map(|c| c.weight).sum::<u32>(), 100);
            assert_eq!(p.status == Status::Confirmed, p.breakout.is_some());
            for line in &p.lines {
                assert!(line.start_price.is_finite() && line.end_price.is_finite());
            }
        }
        // Most recent first.
        assert!(
            analysis
                .patterns
                .windows(2)
                .all(|w| w[0].end_index >= w[1].end_index)
        );
    }

    #[test]
    fn flat_series_has_no_patterns() {
        let flat = Candle {
            open: 10.0,
            high: 10.0,
            low: 10.0,
            close: 10.0,
        };
        let analysis = detect(&vec![flat; 100]).unwrap();
        assert!(analysis.swings.is_empty());
        assert!(analysis.patterns.is_empty());
    }

    #[test]
    fn steady_trend_has_no_patterns() {
        let candles = samples::candles_from_path(&[100.0, 200.0], 60);
        let analysis = detect(&candles).unwrap();
        assert!(analysis.patterns.is_empty());
    }

    #[test]
    fn overlapping_detections_of_one_kind_are_merged() {
        let make = |start, end, score| DetectedPattern {
            kind: PatternKind::DoubleTop,
            status: Status::Developing,
            bias: Bias::Bearish,
            start_index: start,
            end_index: end,
            points: vec![],
            lines: vec![],
            breakout: None,
            criteria: vec![],
            score,
        };
        let kept = remove_overlaps(vec![make(0, 20, 40), make(2, 22, 60), make(40, 60, 30)]);
        let scores: Vec<u8> = kept.iter().map(|p| p.score).collect();
        assert_eq!(scores, vec![60, 30]);
    }
}
