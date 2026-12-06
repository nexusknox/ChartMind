//! Bullish and bearish flags.
//!
//! A flag starts with a pole: two consecutive swings (a low then a high
//! for a bullish flag) joined by a fast, large move. The flag is the
//! short pause that follows: price drifts back or sideways without giving
//! up more than 40% of the pole. A close beyond the pole's tip confirms it.
//!
//! Bearish flags are bullish flags mirrored through [`Side`]
//! (`Side::Top` = bullish, the pole ends at a swing high).

use super::{
    Bias, Context, Criterion, DetectedPattern, Draft, KeyPoint, Line, Outcome, PatternKind, Side,
    pct, slope,
};

/// Most candles in the pole.
pub const MAX_POLE_CANDLES: usize = 15;
/// Smallest pole, in average true ranges measured before the pole.
pub const MIN_POLE_ATR: f64 = 4.0;
/// Pole size (in ATR) at which the "strong pole" criterion is fully met.
pub const FULL_POLE_ATR: f64 = 8.0;
/// Slowest allowed pole, in average true ranges per candle.
pub const MIN_POLE_SPEED_ATR: f64 = 0.6;
/// Fewest candles in the flag before a breakout counts.
pub const MIN_FLAG_CANDLES: usize = 3;
/// Most candles in the flag; a longer pause is no longer a flag.
pub const MAX_FLAG_CANDLES: usize = 20;
/// The flag may give back at most this share of the pole (on a close).
/// Deeper pullbacks are ordinary swings rather than a pause.
pub const MAX_RETRACE: f64 = 0.4;

pub(crate) fn flags(ctx: &Context, side: Side) -> Vec<DetectedPattern> {
    let sign = side.sign();
    let mut found = Vec::new();
    for i in 0..ctx.swings.len().saturating_sub(1) {
        let (base, tip) = (ctx.swings[i], ctx.swings[i + 1]);
        if tip.kind != side.peak_kind() {
            continue;
        }
        let pole_len = tip.index - base.index;
        if pole_len == 0 || pole_len > MAX_POLE_CANDLES {
            continue;
        }
        let atr = ctx.atr[base.index];
        let (vb, vt) = (sign * base.price, sign * tip.price);
        let pole = vt - vb;
        if pole < MIN_POLE_ATR * atr || pole / (pole_len as f64) < MIN_POLE_SPEED_ATR * atr {
            continue;
        }

        let retrace_limit = vt - MAX_RETRACE * pole;
        let mut outcome = Outcome::Developing;
        for (j, c) in ctx.candles.iter().enumerate().skip(tip.index + 1) {
            let flag_len = j - tip.index - 1;
            let close = sign * c.close;
            if close < retrace_limit {
                outcome = Outcome::Rejected;
                break;
            }
            if close > vt {
                // Breaking out straight away is a continuation of the
                // pole, not a flag.
                outcome = if flag_len >= MIN_FLAG_CANDLES {
                    Outcome::Confirmed(j)
                } else {
                    Outcome::Rejected
                };
                break;
            }
            if flag_len >= MAX_FLAG_CANDLES {
                outcome = Outcome::Rejected;
                break;
            }
        }
        let flag_end = match outcome {
            Outcome::Rejected => continue,
            Outcome::Confirmed(j) => j - 1,
            Outcome::Developing => ctx.last_index(),
        };
        if flag_end < tip.index + MIN_FLAG_CANDLES {
            // Too early to call: the pause has only just started.
            continue;
        }

        // The flag's extremes, on oriented prices: `deep` is how far it
        // pulled back, `crest` its top (bottom for bearish flags).
        let flag = &ctx.candles[tip.index + 1..=flag_end];
        let against = |c: &super::Candle| match side {
            Side::Top => c.low,
            Side::Bottom => c.high,
        };
        let with = |c: &super::Candle| match side {
            Side::Top => c.high,
            Side::Bottom => c.low,
        };
        let (deep_offset, deep_candle) = flag
            .iter()
            .enumerate()
            .min_by(|a, b| (sign * against(a.1)).total_cmp(&(sign * against(b.1))))
            .expect("flag has candles");
        let deep_price = against(deep_candle);
        let crest_price = flag.iter().map(|c| sign * with(c)).fold(f64::MIN, f64::max) * sign;
        let retrace = (vt - sign * deep_price) / pole;
        let flag_range = (sign * crest_price - sign * deep_price) / pole;
        let closes: Vec<f64> = flag.iter().map(|c| sign * c.close).collect();
        let drift = slope(&closes) / atr;
        let pole_atr = pole / atr;

        let (kind, bias, labels) = match side {
            Side::Top => (
                PatternKind::BullishFlag,
                Bias::Bullish,
                ["Pole start", "Pole top", "Flag low"],
            ),
            Side::Bottom => (
                PatternKind::BearishFlag,
                Bias::Bearish,
                ["Pole start", "Pole bottom", "Flag high"],
            ),
        };
        let confirmed = matches!(outcome, Outcome::Confirmed(_));
        let criteria = vec![
            Criterion::new(
                "Strong pole",
                25,
                (pole_atr - MIN_POLE_ATR) / (FULL_POLE_ATR - MIN_POLE_ATR) * 0.5 + 0.5,
                format!(
                    "The pole moved {pole_atr:.1}× the average candle range in {pole_len} candles (minimum {MIN_POLE_ATR})"
                ),
            ),
            Criterion::new(
                "Shallow pullback",
                20,
                1.0 - retrace / MAX_RETRACE,
                format!(
                    "The flag gave back {} of the pole (limit {})",
                    pct(retrace),
                    pct(MAX_RETRACE)
                ),
            ),
            Criterion::new(
                "Tight flag",
                15,
                1.0 - flag_range / 0.6,
                format!("The flag spans {} of the pole's size", pct(flag_range)),
            ),
            Criterion::new(
                "Drifts against the pole",
                10,
                if drift <= 0.0 { 1.0 } else { 1.0 - drift / 0.2 },
                if drift <= 0.0 {
                    "Closes in the flag drift back against the pole or sideways".into()
                } else {
                    "Closes in the flag keep creeping in the pole's direction".into()
                },
            ),
            Criterion::new(
                "Breakout",
                30,
                if confirmed { 1.0 } else { 0.0 },
                if confirmed {
                    format!(
                        "A candle closed beyond the {} after {} flag candles",
                        labels[1].to_lowercase(),
                        flag.len()
                    )
                } else {
                    format!(
                        "No close beyond the {} yet ({} flag candles so far)",
                        labels[1].to_lowercase(),
                        flag.len()
                    )
                },
            ),
        ];

        let flag_start = tip.index + 1;
        let draft = Draft {
            kind,
            bias,
            points: vec![
                KeyPoint {
                    label: labels[0],
                    index: base.index,
                    price: base.price,
                },
                KeyPoint {
                    label: labels[1],
                    index: tip.index,
                    price: tip.price,
                },
                KeyPoint {
                    label: labels[2],
                    index: flag_start + deep_offset,
                    price: deep_price,
                },
            ],
            lines: vec![Line {
                label: "Breakout level",
                start_index: tip.index,
                start_price: tip.price,
                end_index: flag_end,
                end_price: tip.price,
            }],
            fixed_lines: vec![
                Line {
                    label: "Pole",
                    start_index: base.index,
                    start_price: base.price,
                    end_index: tip.index,
                    end_price: tip.price,
                },
                Line {
                    label: "Flag edge",
                    start_index: flag_start,
                    start_price: crest_price,
                    end_index: flag_end,
                    end_price: crest_price,
                },
                Line {
                    label: "Flag edge",
                    start_index: flag_start,
                    start_price: deep_price,
                    end_index: flag_end,
                    end_price: deep_price,
                },
            ],
            criteria,
        };
        found.push(draft.finish(outcome, ctx));
    }
    found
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
    fn bullish_flag_sample_is_confirmed() {
        let candles = find("bullish-flag").unwrap().candles();
        let found = of_kind(&candles, PatternKind::BullishFlag);
        assert_eq!(found.len(), 1, "{found:#?}");
        let p = &found[0];
        assert_eq!(p.status, Status::Confirmed);
        assert_eq!(p.bias, Bias::Bullish);
        let tip = p.points[1];
        assert_eq!(tip.label, "Pole top");
        let breakout = p.breakout.unwrap();
        assert!(breakout.price > tip.price);
        // The flag low keeps most of the pole's gain.
        let base = p.points[0];
        assert!(p.points[2].price > base.price + (tip.price - base.price) / 2.0);
        assert_eq!(p.criteria.iter().map(|c| c.weight).sum::<u32>(), 100);
        assert!(p.score >= 70, "score {}", p.score);
    }

    #[test]
    fn bearish_flag_sample_is_confirmed() {
        let candles = find("bearish-flag").unwrap().candles();
        let found = of_kind(&candles, PatternKind::BearishFlag);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].status, Status::Confirmed);
        assert_eq!(found[0].points[1].label, "Pole bottom");
        assert!(found[0].breakout.unwrap().price < found[0].points[1].price);
        assert!(of_kind(&candles, PatternKind::BullishFlag).is_empty());
    }

    #[test]
    fn flag_without_breakout_is_developing() {
        let candles = candles_from_path(
            &[100.0, 102.0, 98.0, 100.0, 97.0, 125.0, 120.0, 122.0, 119.0],
            4,
        );
        let found = of_kind(&candles, PatternKind::BullishFlag);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].status, Status::Developing);
        assert!(found[0].breakout.is_none());
    }

    #[test]
    fn deep_pullback_is_not_a_flag() {
        // Gives back far more than half the pole.
        let candles = candles_from_path(
            &[100.0, 102.0, 98.0, 100.0, 97.0, 125.0, 104.0, 110.0, 130.0],
            4,
        );
        assert!(of_kind(&candles, PatternKind::BullishFlag).is_empty());
    }

    #[test]
    fn slow_rise_has_no_pole() {
        let candles = candles_from_path(&[100.0, 97.0, 125.0, 120.0, 122.0, 118.0, 130.0], 20);
        assert!(of_kind(&candles, PatternKind::BullishFlag).is_empty());
    }

    #[test]
    fn pause_that_drags_on_is_not_a_flag() {
        let mut points = vec![100.0, 102.0, 98.0, 100.0, 97.0, 125.0];
        // Eight more swings in the flag zone: 32 candles of sideways action.
        for _ in 0..4 {
            points.extend([120.0, 123.0]);
        }
        points.push(130.0);
        let candles = candles_from_path(&points, 4);
        assert!(of_kind(&candles, PatternKind::BullishFlag).is_empty());
    }
}
