//! Custom pattern conditions: a small, fixed set of explicit rules a user
//! can combine with AND or OR.
//!
//! Each condition is an *event* that either happens on a given candle or
//! does not, judged only from that candle and the candles before it (never
//! later ones), so evaluating the newest closed candle gives the same
//! answer it will give forever after:
//!
//! - **Break above the previous swing high**: the candle closes above the
//!   most recent confirmed swing high after the previous candle closed at
//!   or below it.
//! - **Break below the previous swing low (support)**: the mirror image.
//! - **Higher high after a higher low**: the last confirmed swing is a low
//!   above the swing low before it (a higher low), and this is the first
//!   candle since that low whose high goes above the swing high between
//!   them (a higher high).
//! - **Bullish / bearish engulfing**: the candle's body is opposite in
//!   colour to the previous candle's and fully covers it.
//! - **Return to a moving average**: the candle's range touches the simple
//!   moving average of closes (20, 50, 100 or 200 candles) after the
//!   previous candle stayed entirely above or below it.
//!
//! Swing points come from [`swings::find_swings`] run on the candles
//! *before* the evaluated one, so a swing counts only once later candles
//! have confirmed it, exactly as on a live chart.
//!
//! A rule combines conditions with [`Combine::All`] (every condition on the
//! same candle) or [`Combine::Any`] (at least one). There is no nesting and
//! no scripting: that keeps every alert explainable in one sentence.

use super::candle::Candle;
use super::swings::{self, Swing, SwingKind};

/// Moving average lengths a user can choose.
pub const MA_PERIODS: [usize; 4] = [20, 50, 100, 200];

/// One predefined condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Condition {
    BreakAboveSwingHigh,
    BreakBelowSwingLow,
    HigherHighAfterHigherLow,
    BullishEngulfing,
    BearishEngulfing,
    /// Price returns to the simple moving average of this many closes
    /// (one of [`MA_PERIODS`]).
    ReturnToMovingAverage(usize),
}

/// The kinds of condition, for forms: the moving average period is chosen
/// separately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConditionKind {
    BreakAboveSwingHigh,
    BreakBelowSwingLow,
    HigherHighAfterHigherLow,
    BullishEngulfing,
    BearishEngulfing,
    ReturnToMovingAverage,
}

impl ConditionKind {
    pub const ALL: [ConditionKind; 6] = [
        ConditionKind::BreakAboveSwingHigh,
        ConditionKind::BreakBelowSwingLow,
        ConditionKind::HigherHighAfterHigherLow,
        ConditionKind::BullishEngulfing,
        ConditionKind::BearishEngulfing,
        ConditionKind::ReturnToMovingAverage,
    ];

    /// Form value.
    pub fn slug(self) -> &'static str {
        match self {
            ConditionKind::BreakAboveSwingHigh => "break-above-swing-high",
            ConditionKind::BreakBelowSwingLow => "break-below-swing-low",
            ConditionKind::HigherHighAfterHigherLow => "higher-high-after-higher-low",
            ConditionKind::BullishEngulfing => "bullish-engulfing",
            ConditionKind::BearishEngulfing => "bearish-engulfing",
            ConditionKind::ReturnToMovingAverage => "return-to-ma",
        }
    }

    pub fn from_slug(slug: &str) -> Option<ConditionKind> {
        ConditionKind::ALL.into_iter().find(|k| k.slug() == slug)
    }

    pub fn name(self) -> &'static str {
        match self {
            ConditionKind::BreakAboveSwingHigh => "Price breaks above the previous swing high",
            ConditionKind::BreakBelowSwingLow => {
                "Price breaks below support (the previous swing low)"
            }
            ConditionKind::HigherHighAfterHigherLow => "A higher high forms after a higher low",
            ConditionKind::BullishEngulfing => "A bullish engulfing candle appears",
            ConditionKind::BearishEngulfing => "A bearish engulfing candle appears",
            ConditionKind::ReturnToMovingAverage => "Price returns to a moving average",
        }
    }

    /// The rule, in one sentence.
    pub fn rule(self) -> &'static str {
        match self {
            ConditionKind::BreakAboveSwingHigh => {
                "A candle closes above the most recent confirmed swing high, after the previous candle closed at or below it."
            }
            ConditionKind::BreakBelowSwingLow => {
                "A candle closes below the most recent confirmed swing low, after the previous candle closed at or above it."
            }
            ConditionKind::HigherHighAfterHigherLow => {
                "The last swing low is above the one before it, and a candle's high goes above the swing high between them for the first time."
            }
            ConditionKind::BullishEngulfing => {
                "A rising candle whose body fully covers the falling body of the candle before it."
            }
            ConditionKind::BearishEngulfing => {
                "A falling candle whose body fully covers the rising body of the candle before it."
            }
            ConditionKind::ReturnToMovingAverage => {
                "A candle's high-low range touches the simple moving average of closes, after the previous candle stayed entirely above or below it."
            }
        }
    }
}

impl Condition {
    pub fn kind(self) -> ConditionKind {
        match self {
            Condition::BreakAboveSwingHigh => ConditionKind::BreakAboveSwingHigh,
            Condition::BreakBelowSwingLow => ConditionKind::BreakBelowSwingLow,
            Condition::HigherHighAfterHigherLow => ConditionKind::HigherHighAfterHigherLow,
            Condition::BullishEngulfing => ConditionKind::BullishEngulfing,
            Condition::BearishEngulfing => ConditionKind::BearishEngulfing,
            Condition::ReturnToMovingAverage(_) => ConditionKind::ReturnToMovingAverage,
        }
    }

    /// Builds a condition from its kind, rejecting an unsupported moving
    /// average period.
    pub fn new(kind: ConditionKind, ma_period: Option<usize>) -> Option<Condition> {
        Some(match kind {
            ConditionKind::BreakAboveSwingHigh => Condition::BreakAboveSwingHigh,
            ConditionKind::BreakBelowSwingLow => Condition::BreakBelowSwingLow,
            ConditionKind::HigherHighAfterHigherLow => Condition::HigherHighAfterHigherLow,
            ConditionKind::BullishEngulfing => Condition::BullishEngulfing,
            ConditionKind::BearishEngulfing => Condition::BearishEngulfing,
            ConditionKind::ReturnToMovingAverage => {
                Condition::ReturnToMovingAverage(ma_period.filter(|p| MA_PERIODS.contains(p))?)
            }
        })
    }

    /// Stable identifier stored in the database, e.g. `bullish-engulfing`
    /// or `return-to-ma-50`.
    pub fn slug(self) -> String {
        match self {
            Condition::ReturnToMovingAverage(p) => format!("return-to-ma-{p}"),
            other => other.kind().slug().to_owned(),
        }
    }

    pub fn from_slug(slug: &str) -> Option<Condition> {
        if let Some(period) = slug.strip_prefix("return-to-ma-") {
            return Condition::new(ConditionKind::ReturnToMovingAverage, period.parse().ok());
        }
        let kind = ConditionKind::from_slug(slug)?;
        (kind != ConditionKind::ReturnToMovingAverage).then(|| Condition::new(kind, None))?
    }

    /// Display name, with the moving average period filled in.
    pub fn name(self) -> String {
        match self {
            Condition::ReturnToMovingAverage(p) => {
                format!("Price returns to the {p}-candle moving average")
            }
            other => other.kind().name().to_owned(),
        }
    }

    /// Whether the condition happens on candle `index`, using only that
    /// candle and earlier ones. Returns the price level involved (the
    /// broken swing, the moving average, or the engulfing close).
    pub fn check(self, candles: &[Candle], index: usize) -> Option<Hit> {
        let current = candles.get(index)?;
        let previous = candles.get(index.checked_sub(1)?)?;
        let before = &candles[..index];
        let level = match self {
            Condition::BreakAboveSwingHigh => {
                let high = last_swing(before, SwingKind::High)?;
                (previous.close <= high.price && current.close > high.price)
                    .then_some(high.price)?
            }
            Condition::BreakBelowSwingLow => {
                let low = last_swing(before, SwingKind::Low)?;
                (previous.close >= low.price && current.close < low.price).then_some(low.price)?
            }
            Condition::HigherHighAfterHigherLow => higher_high(before, current)?,
            Condition::BullishEngulfing => (previous.close < previous.open
                && current.close > current.open
                && current.open <= previous.close
                && current.close >= previous.open
                && current.close - current.open > previous.open - previous.close)
                .then_some(current.close)?,
            Condition::BearishEngulfing => (previous.close > previous.open
                && current.close < current.open
                && current.open >= previous.close
                && current.close <= previous.open
                && current.open - current.close > previous.close - previous.open)
                .then_some(current.close)?,
            Condition::ReturnToMovingAverage(period) => {
                let now = sma(candles, index, period)?;
                let then = sma(candles, index - 1, period)?;
                let touches = |c: &Candle, ma: f64| c.low <= ma && ma <= c.high;
                (touches(current, now) && !touches(previous, then)).then_some(now)?
            }
        };
        Some(Hit {
            condition: self,
            level,
        })
    }
}

/// A condition that happened, with its price level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    pub condition: Condition,
    pub level: f64,
}

/// How a rule combines its conditions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combine {
    /// Every condition on the same candle (AND).
    All,
    /// At least one condition (OR).
    Any,
}

impl Combine {
    pub fn slug(self) -> &'static str {
        match self {
            Combine::All => "all",
            Combine::Any => "any",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Combine> {
        match slug {
            "all" => Some(Combine::All),
            "any" => Some(Combine::Any),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Combine::All => "All conditions on the same candle (AND)",
            Combine::Any => "Any one of the conditions (OR)",
        }
    }
}

/// A user's combination of conditions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub combine: Combine,
    pub conditions: Vec<Condition>,
}

/// The candle a rule matched and the conditions that happened on it.
#[derive(Debug, Clone, PartialEq)]
pub struct RuleMatch {
    pub index: usize,
    pub hits: Vec<Hit>,
}

impl Rule {
    /// Whether the rule matches on candle `index`. An empty rule never
    /// matches.
    pub fn check(&self, candles: &[Candle], index: usize) -> Option<RuleMatch> {
        let mut hits = Vec::new();
        for condition in &self.conditions {
            match condition.check(candles, index) {
                Some(hit) => hits.push(hit),
                None if self.combine == Combine::All => return None,
                None => {}
            }
        }
        (!hits.is_empty()).then_some(RuleMatch { index, hits })
    }

    /// Every candle in `range` the rule matches, oldest first.
    pub fn matches(&self, candles: &[Candle], range: std::ops::Range<usize>) -> Vec<RuleMatch> {
        range.filter_map(|i| self.check(candles, i)).collect()
    }
}

/// The most recent swing of `kind` in `candles`.
fn last_swing(candles: &[Candle], kind: SwingKind) -> Option<Swing> {
    swings::find_swings(candles, swings::DEFAULT_WINDOW)
        .into_iter()
        .rev()
        .find(|s| s.kind == kind)
}

/// The swing high a higher high breaks, if `current` is the first candle to
/// break it after a confirmed higher low.
fn higher_high(before: &[Candle], current: &Candle) -> Option<f64> {
    let swings = swings::find_swings(before, swings::DEFAULT_WINDOW);
    // Alternating sequence ending low, high, low: [.., L1, H, L2].
    let [.., l1, h, l2] = swings.as_slice() else {
        return None;
    };
    if l2.kind != SwingKind::Low || l2.price <= l1.price {
        return None;
    }
    let first_break = before[l2.index + 1..].iter().all(|c| c.high <= h.price);
    (first_break && current.high > h.price).then_some(h.price)
}

/// Simple moving average of the `period` closes ending at `index`.
fn sma(candles: &[Candle], index: usize, period: usize) -> Option<f64> {
    let start = (index + 1).checked_sub(period)?;
    let window = candles.get(start..=index)?;
    Some(window.iter().map(|c| c.close).sum::<f64>() / period as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patterns::samples::candles_from_path;

    fn c(open: f64, high: f64, low: f64, close: f64) -> Candle {
        Candle::new(open, high, low, close).unwrap()
    }

    fn indices(rule: &Rule, candles: &[Candle]) -> Vec<usize> {
        rule.matches(candles, 0..candles.len())
            .iter()
            .map(|m| m.index)
            .collect()
    }

    fn single(condition: Condition) -> Rule {
        Rule {
            combine: Combine::Any,
            conditions: vec![condition],
        }
    }

    #[test]
    fn slugs_round_trip_and_reject_unknown_values() {
        for kind in ConditionKind::ALL {
            let condition = Condition::new(kind, Some(50)).unwrap();
            assert_eq!(Condition::from_slug(&condition.slug()), Some(condition));
        }
        for period in MA_PERIODS {
            let ma = Condition::ReturnToMovingAverage(period);
            assert_eq!(Condition::from_slug(&ma.slug()), Some(ma));
        }
        for bad in [
            "",
            "return-to-ma",
            "return-to-ma-7",
            "return-to-ma-x",
            "cup",
        ] {
            assert_eq!(Condition::from_slug(bad), None, "{bad}");
        }
        assert_eq!(
            Condition::new(ConditionKind::ReturnToMovingAverage, None),
            None
        );
        assert_eq!(Combine::from_slug("all"), Some(Combine::All));
        assert_eq!(Combine::from_slug("xor"), None);
    }

    #[test]
    fn break_above_swing_high_fires_once_on_the_crossing_close() {
        // Up to 120, down to 100, then up through 120 to 130.
        let candles = candles_from_path(&[100.0, 120.0, 100.0, 130.0], 6);
        let hits = indices(&single(Condition::BreakAboveSwingHigh), &candles);
        assert_eq!(hits.len(), 1, "{hits:?}");
        let i = hits[0];
        let level = Condition::BreakAboveSwingHigh
            .check(&candles, i)
            .unwrap()
            .level;
        assert!(
            (level - 120.0).abs() < 2.0,
            "the swing high near 120: {level}"
        );
        assert!(candles[i].close > level && candles[i - 1].close <= level);
        assert!(i > 12, "after the pullback, not on the first rise");
    }

    #[test]
    fn break_below_swing_low_mirrors_the_break_above() {
        let candles = candles_from_path(&[130.0, 100.0, 120.0, 90.0], 6);
        let hits = indices(&single(Condition::BreakBelowSwingLow), &candles);
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert!(indices(&single(Condition::BreakAboveSwingHigh), &candles).is_empty());
    }

    #[test]
    fn a_swing_must_be_confirmed_before_it_can_be_broken() {
        // A V-shaped spike: the top is the last candle before the break,
        // so it is not a confirmed swing yet.
        let mut candles = candles_from_path(&[100.0, 110.0], 10);
        candles.push(c(110.0, 111.0, 109.0, 110.5));
        candles.push(c(110.5, 112.0, 110.0, 111.5));
        assert!(indices(&single(Condition::BreakAboveSwingHigh), &candles).is_empty());
    }

    #[test]
    fn higher_high_needs_a_higher_low_first() {
        // Low 100, high 120, higher low 110, then above 120.
        let rising = candles_from_path(&[110.0, 100.0, 120.0, 110.0, 130.0], 6);
        let hits = indices(&single(Condition::HigherHighAfterHigherLow), &rising);
        assert_eq!(hits.len(), 1, "{hits:?}");
        let level = Condition::HigherHighAfterHigherLow
            .check(&rising, hits[0])
            .unwrap()
            .level;
        assert!((level - 120.0).abs() < 2.0, "{level}");

        // Low 100, high 120, lower low 90, then above 120: no higher low.
        let v_shape = candles_from_path(&[110.0, 100.0, 120.0, 90.0, 130.0], 6);
        assert!(indices(&single(Condition::HigherHighAfterHigherLow), &v_shape).is_empty());
    }

    #[test]
    fn engulfing_candles() {
        let bearish = c(105.0, 106.0, 99.0, 100.0);
        let bullish = c(99.5, 107.0, 99.0, 106.0);
        let candles = [bearish, bullish];
        assert!(Condition::BullishEngulfing.check(&candles, 1).is_some());
        assert!(Condition::BearishEngulfing.check(&candles, 1).is_none());
        // The first candle has nothing before it.
        assert!(Condition::BullishEngulfing.check(&candles, 0).is_none());

        // A rising body that does not cover the falling one.
        let small = c(100.5, 104.0, 100.0, 103.0);
        assert!(
            Condition::BullishEngulfing
                .check(&[bearish, small], 1)
                .is_none()
        );

        let rising = c(100.0, 106.0, 99.0, 105.0);
        let falling = c(105.5, 106.0, 98.0, 99.0);
        assert!(
            Condition::BearishEngulfing
                .check(&[rising, falling], 1)
                .is_some()
        );
    }

    #[test]
    fn return_to_moving_average_fires_when_price_comes_back() {
        // 25 candles rising well above their average, then a fall back
        // through it.
        let mut candles = candles_from_path(&[100.0, 150.0], 24);
        let ma20 = Condition::ReturnToMovingAverage(20);
        assert!(
            indices(&single(ma20), &candles).is_empty(),
            "a steady rise stays above the average"
        );
        for step in 1..=10 {
            let close = 150.0 - step as f64 * 4.0;
            candles.push(c(close + 4.0, close + 4.5, close - 0.5, close));
        }
        let hits = indices(&single(ma20), &candles);
        assert_eq!(hits.len(), 1, "{hits:?}");
        let hit = ma20.check(&candles, hits[0]).unwrap();
        assert!(candles[hits[0]].low <= hit.level && hit.level <= candles[hits[0]].high);

        // Not enough candles for the 50-candle average.
        assert!(indices(&single(Condition::ReturnToMovingAverage(50)), &candles).is_empty());
    }

    #[test]
    fn all_needs_every_condition_on_one_candle_and_any_needs_one() {
        let bearish = c(105.0, 106.0, 99.0, 100.0);
        let bullish = c(99.5, 107.0, 99.0, 106.0);
        let candles = [bearish, bullish];
        let conditions = vec![Condition::BullishEngulfing, Condition::BearishEngulfing];
        let any = Rule {
            combine: Combine::Any,
            conditions: conditions.clone(),
        };
        let all = Rule {
            combine: Combine::All,
            conditions,
        };
        let m = any.check(&candles, 1).unwrap();
        assert_eq!(m.hits.len(), 1);
        assert_eq!(m.hits[0].condition, Condition::BullishEngulfing);
        assert!(all.check(&candles, 1).is_none());
        let empty = Rule {
            combine: Combine::All,
            conditions: vec![],
        };
        assert!(empty.check(&candles, 1).is_none());
    }

    #[test]
    fn a_result_never_changes_when_later_candles_arrive() {
        let candles = candles_from_path(&[100.0, 120.0, 110.0, 130.0, 105.0, 140.0], 6);
        let rule = Rule {
            combine: Combine::Any,
            conditions: vec![
                Condition::BreakAboveSwingHigh,
                Condition::BreakBelowSwingLow,
                Condition::HigherHighAfterHigherLow,
                Condition::ReturnToMovingAverage(20),
            ],
        };
        let full = rule.matches(&candles, 0..candles.len());
        assert!(!full.is_empty());
        for m in &full {
            let prefix = &candles[..=m.index];
            assert_eq!(rule.check(prefix, m.index).as_ref(), Some(m));
        }
    }
}
