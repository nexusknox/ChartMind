//! Reversal patterns: double top/bottom and (inverse) head and shoulders.
//!
//! Each rule is written once for the "top" orientation and applied to
//! bottoms through [`Side`]: on oriented prices a double bottom is a
//! double top.

use super::{
    Bias, Context, Criterion, DetectedPattern, Draft, KeyPoint, Line, Outcome, PatternKind, Side,
    Swing, clamp01, pct, scan_breakout,
};

/// Smallest pattern height, in average true ranges. Anything smaller is
/// ordinary noise.
pub const MIN_HEIGHT_ATR: f64 = 2.0;
/// Height (in ATR) at which the "pattern height" criterion is fully met.
pub const FULL_HEIGHT_ATR: f64 = 5.0;

/// Double top: the two peaks may differ by at most this share of the
/// pattern height.
pub const PEAK_TOLERANCE: f64 = 0.2;
/// Double top: fewest candles between the two peaks.
pub const MIN_PEAK_SPACING: usize = 5;

/// Head and shoulders: the shoulders may differ by at most this share of
/// the height.
pub const SHOULDER_TOLERANCE: f64 = 0.3;
/// Head and shoulders: the head must stand out above the higher shoulder
/// by at least this share of the height.
pub const MIN_HEAD_PROMINENCE: f64 = 0.05;
/// Head and shoulders: the two neckline lows may differ by at most this
/// share of the height (a gently sloped neckline is allowed).
pub const NECKLINE_TOLERANCE: f64 = 0.5;
/// Head and shoulders: the shorter side must be at least this fraction of
/// the longer side, in candles.
pub const MIN_TIME_SYMMETRY: f64 = 0.33;

/// Fewest candles allowed for the breakout to happen after the last
/// swing; patterns allow at least this long before they expire.
pub const MIN_BREAKOUT_WAIT: usize = 10;

fn bias_for(side: Side) -> Bias {
    match side {
        Side::Top => Bias::Bearish,
        Side::Bottom => Bias::Bullish,
    }
}

/// How far price rose (oriented) into the pattern: from the swing before
/// the pattern to the pattern's first trough, as a share of the height.
fn prior_trend(ctx: &Context, side: Side, first: usize, neckline: f64, height: f64) -> Criterion {
    let sign = side.sign();
    let weight = 20;
    match first.checked_sub(1).map(|i| ctx.swings[i]) {
        Some(prev) => {
            let move_in = (neckline - sign * prev.price) / height;
            let direction = match side {
                Side::Top => "rise",
                Side::Bottom => "fall",
            };
            Criterion::new(
                "Prior trend",
                weight,
                move_in,
                format!(
                    "Price had a {direction} of {} of the pattern height into the pattern",
                    pct(move_in.max(0.0))
                ),
            )
        }
        None => Criterion::new(
            "Prior trend",
            weight,
            0.0,
            "Not enough data before the pattern to see the trend".into(),
        ),
    }
}

fn height_criterion(height: f64, atr: f64) -> Criterion {
    let in_atr = height / atr;
    Criterion::new(
        "Pattern height",
        15,
        (in_atr - MIN_HEIGHT_ATR) / (FULL_HEIGHT_ATR - MIN_HEIGHT_ATR) * 0.5 + 0.5,
        format!("{in_atr:.1}× the average candle range (minimum {MIN_HEIGHT_ATR})"),
    )
}

fn confirmation_criterion(outcome: Outcome, level: &str) -> Criterion {
    let confirmed = matches!(outcome, Outcome::Confirmed(_));
    Criterion::new(
        "Breakout",
        25,
        if confirmed { 1.0 } else { 0.0 },
        if confirmed {
            format!("A candle closed beyond the {level}")
        } else {
            format!("No close beyond the {level} yet")
        },
    )
}

fn point(label: &'static str, swing: Swing) -> KeyPoint {
    KeyPoint {
        label,
        index: swing.index,
        price: swing.price,
    }
}

/// Double tops (`Side::Top`) or double bottoms (`Side::Bottom`).
pub(crate) fn double_tops(ctx: &Context, side: Side) -> Vec<DetectedPattern> {
    let sign = side.sign();
    let mut found = Vec::new();
    for i in 0..ctx.swings.len().saturating_sub(2) {
        let (p1, trough, p2) = (ctx.swings[i], ctx.swings[i + 1], ctx.swings[i + 2]);
        if p1.kind != side.peak_kind() {
            continue;
        }
        let (v1, vt, v2) = (sign * p1.price, sign * trough.price, sign * p2.price);
        let height = v1.min(v2) - vt;
        let atr = ctx.atr[p2.index];
        if height <= 0.0 || height < MIN_HEIGHT_ATR * atr {
            continue;
        }
        let diff = (v1 - v2).abs();
        let tolerance = PEAK_TOLERANCE * height;
        if diff > tolerance {
            continue;
        }
        let spacing = p2.index - p1.index;
        if spacing < MIN_PEAK_SPACING {
            continue;
        }

        let top = v1.max(v2);
        let outcome = scan_breakout(
            ctx.candles,
            p2.index,
            spacing.max(MIN_BREAKOUT_WAIT),
            |_, c| sign * c.close < vt,
            |_, c| sign * c.close > top,
        );
        if outcome == Outcome::Rejected {
            continue;
        }

        let (kind, labels) = match side {
            Side::Top => (
                PatternKind::DoubleTop,
                ["First peak", "Trough", "Second peak"],
            ),
            Side::Bottom => (
                PatternKind::DoubleBottom,
                ["First trough", "Peak", "Second trough"],
            ),
        };
        let criteria = vec![
            Criterion::new(
                "Matching extremes",
                30,
                1.0 - diff / tolerance,
                format!(
                    "The two extremes differ by {} of the pattern height (limit {})",
                    pct(diff / height),
                    pct(PEAK_TOLERANCE)
                ),
            ),
            height_criterion(height, atr),
            prior_trend(ctx, side, i, vt, height),
            Criterion::new(
                "Spacing",
                10,
                clamp01((spacing as f64 - MIN_PEAK_SPACING as f64) / 10.0 + 0.5),
                format!("{spacing} candles between the two extremes (minimum {MIN_PEAK_SPACING})"),
            ),
            confirmation_criterion(outcome, "neckline"),
        ];
        let draft = Draft {
            kind,
            bias: bias_for(side),
            points: vec![
                point(labels[0], p1),
                point(labels[1], trough),
                point(labels[2], p2),
            ],
            lines: vec![Line {
                label: "Neckline",
                start_index: p1.index,
                start_price: trough.price,
                end_index: p2.index,
                end_price: trough.price,
            }],
            fixed_lines: vec![],
            criteria,
        };
        found.push(draft.finish(outcome, ctx));
    }
    found
}

/// Head and shoulders (`Side::Top`) or inverse head and shoulders
/// (`Side::Bottom`).
pub(crate) fn head_and_shoulders(ctx: &Context, side: Side) -> Vec<DetectedPattern> {
    let sign = side.sign();
    let mut found = Vec::new();
    for i in 0..ctx.swings.len().saturating_sub(4) {
        let s = &ctx.swings[i..i + 5];
        if s[0].kind != side.peak_kind() {
            continue;
        }
        let (left, t1, head, t2, right) = (s[0], s[1], s[2], s[3], s[4]);
        let neckline = Line {
            label: "Neckline",
            start_index: t1.index,
            start_price: t1.price,
            end_index: t2.index,
            end_price: t2.price,
        };
        let neck_at = |index: usize| sign * neckline.price_at(index);
        let (vl, vh, vr) = (sign * left.price, sign * head.price, sign * right.price);

        let height = vh - neck_at(head.index);
        let atr = ctx.atr[right.index];
        if height <= 0.0 || height < MIN_HEIGHT_ATR * atr {
            continue;
        }
        let prominence = vh - vl.max(vr);
        if prominence < MIN_HEAD_PROMINENCE * height {
            continue;
        }
        let shoulder_diff = (vl - vr).abs();
        if shoulder_diff > SHOULDER_TOLERANCE * height {
            continue;
        }
        // Both shoulders must stand above the neckline.
        if vl <= neck_at(left.index) || vr <= neck_at(right.index) {
            continue;
        }
        let neck_diff = (t1.price - t2.price).abs();
        if neck_diff > NECKLINE_TOLERANCE * height {
            continue;
        }
        let left_span = (head.index - left.index) as f64;
        let right_span = (right.index - head.index) as f64;
        let time_symmetry = left_span.min(right_span) / left_span.max(right_span);
        if time_symmetry < MIN_TIME_SYMMETRY {
            continue;
        }

        let outcome = scan_breakout(
            ctx.candles,
            right.index,
            (right.index - left.index).max(MIN_BREAKOUT_WAIT),
            |j, c| sign * c.close < neck_at(j),
            |_, c| sign * c.close > vh,
        );
        if outcome == Outcome::Rejected {
            continue;
        }

        let (kind, labels) = match side {
            Side::Top => (
                PatternKind::HeadAndShoulders,
                [
                    "Left shoulder",
                    "Neckline low",
                    "Head",
                    "Neckline low",
                    "Right shoulder",
                ],
            ),
            Side::Bottom => (
                PatternKind::InverseHeadAndShoulders,
                [
                    "Left shoulder",
                    "Neckline high",
                    "Head",
                    "Neckline high",
                    "Right shoulder",
                ],
            ),
        };
        let criteria = vec![
            Criterion::new(
                "Matching shoulders",
                20,
                1.0 - shoulder_diff / (SHOULDER_TOLERANCE * height),
                format!(
                    "Shoulders differ by {} of the pattern height (limit {})",
                    pct(shoulder_diff / height),
                    pct(SHOULDER_TOLERANCE)
                ),
            ),
            Criterion::new(
                "Head stands out",
                10,
                prominence / (0.3 * height),
                format!(
                    "The head extends {} of the pattern height beyond the nearer shoulder",
                    pct(prominence / height)
                ),
            ),
            Criterion::new(
                "Level neckline",
                5,
                1.0 - neck_diff / (NECKLINE_TOLERANCE * height),
                format!(
                    "The neckline points differ by {} of the pattern height (limit {})",
                    pct(neck_diff / height),
                    pct(NECKLINE_TOLERANCE)
                ),
            ),
            Criterion::new(
                "Balanced timing",
                5,
                (time_symmetry - MIN_TIME_SYMMETRY) / (1.0 - MIN_TIME_SYMMETRY),
                format!(
                    "{left_span:.0} candles from left shoulder to head, {right_span:.0} from head to right shoulder"
                ),
            ),
            height_criterion(height, atr),
            prior_trend(ctx, side, i, sign * t1.price, height),
            confirmation_criterion(outcome, "neckline"),
        ];
        let draft = Draft {
            kind,
            bias: bias_for(side),
            points: s
                .iter()
                .zip(labels)
                .map(|(sw, label)| point(label, *sw))
                .collect(),
            lines: vec![neckline],
            fixed_lines: vec![],
            criteria,
        };
        found.push(draft.finish(outcome, ctx));
    }
    found
}

#[cfg(test)]
mod tests {
    use crate::patterns::samples::{candles_from_path, find};
    use crate::patterns::{DetectedPattern, PatternKind, Status, detect};

    fn of_kind(candles: &[crate::patterns::Candle], kind: PatternKind) -> Vec<DetectedPattern> {
        detect(candles)
            .unwrap()
            .patterns
            .into_iter()
            .filter(|p| p.kind == kind)
            .collect()
    }

    fn weights_add_to_100(p: &DetectedPattern) {
        assert_eq!(
            p.criteria.iter().map(|c| c.weight).sum::<u32>(),
            100,
            "{:?}",
            p.kind
        );
    }

    #[test]
    fn double_top_sample_is_confirmed() {
        let candles = find("double-top").unwrap().candles();
        let found = of_kind(&candles, PatternKind::DoubleTop);
        assert_eq!(found.len(), 1, "{found:#?}");
        let p = &found[0];
        assert_eq!(p.status, Status::Confirmed);
        assert_eq!(p.points.len(), 3);
        // Peaks at waypoints 2 and 4: the candles closing at them.
        assert_eq!(p.points[0].index, 11);
        assert_eq!(p.points[2].index, 23);
        let breakout = p.breakout.unwrap();
        // The neckline is the trough's low; the breakout candle closes below it.
        assert!(breakout.price < p.points[1].price);
        assert!(breakout.index > 23);
        assert_eq!(p.end_index, breakout.index);
        weights_add_to_100(p);
        assert!(p.score >= 70, "score {}", p.score);
    }

    #[test]
    fn double_top_without_break_is_developing() {
        // Second peak, then a pullback that stays above the trough.
        let candles = candles_from_path(&[95.0, 88.0, 120.0, 105.0, 119.5, 110.0], 6);
        let found = of_kind(&candles, PatternKind::DoubleTop);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].status, Status::Developing);
        assert!(found[0].breakout.is_none());
        assert_eq!(found[0].end_index, candles.len() - 1);
        // Same shape scores lower without a breakout.
        assert!(found[0].score < 80);
    }

    #[test]
    fn unequal_peaks_are_not_a_double_top() {
        let candles = candles_from_path(&[95.0, 88.0, 120.0, 105.0, 113.0, 98.0], 6);
        assert!(of_kind(&candles, PatternKind::DoubleTop).is_empty());
    }

    #[test]
    fn close_above_the_peaks_invalidates_a_double_top() {
        let candles = candles_from_path(&[95.0, 88.0, 120.0, 105.0, 119.5, 112.0, 130.0], 6);
        assert!(of_kind(&candles, PatternKind::DoubleTop).is_empty());
    }

    #[test]
    fn tiny_double_top_is_ignored_as_noise() {
        // Peaks 0.4 apart on a trough 0.5 below: smaller than 2 ATR.
        let candles = candles_from_path(&[95.0, 90.0, 100.0, 99.5, 100.0, 90.0], 6);
        assert!(of_kind(&candles, PatternKind::DoubleTop).is_empty());
    }

    #[test]
    fn double_bottom_sample_is_confirmed() {
        let candles = find("double-bottom").unwrap().candles();
        let found = of_kind(&candles, PatternKind::DoubleBottom);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].status, Status::Confirmed);
        assert_eq!(found[0].points[0].label, "First trough");
        assert!(found[0].breakout.unwrap().price > found[0].points[1].price);
        weights_add_to_100(&found[0]);
        assert!(of_kind(&candles, PatternKind::DoubleTop).is_empty());
    }

    #[test]
    fn head_and_shoulders_sample_is_confirmed() {
        let candles = find("head-and-shoulders").unwrap().candles();
        let found = of_kind(&candles, PatternKind::HeadAndShoulders);
        assert_eq!(found.len(), 1, "{found:#?}");
        let p = &found[0];
        assert_eq!(p.status, Status::Confirmed);
        let labels: Vec<_> = p.points.iter().map(|pt| pt.label).collect();
        assert_eq!(
            labels,
            [
                "Left shoulder",
                "Neckline low",
                "Head",
                "Neckline low",
                "Right shoulder"
            ]
        );
        assert!(p.points[2].price > p.points[0].price && p.points[2].price > p.points[4].price);
        weights_add_to_100(p);
    }

    #[test]
    fn head_lower_than_a_shoulder_is_rejected() {
        let candles = candles_from_path(&[90.0, 84.0, 112.0, 100.0, 110.0, 101.0, 113.0, 92.0], 6);
        assert!(of_kind(&candles, PatternKind::HeadAndShoulders).is_empty());
    }

    #[test]
    fn lopsided_shoulders_are_rejected() {
        let candles = candles_from_path(&[90.0, 84.0, 104.0, 100.0, 124.0, 101.0, 120.0, 92.0], 6);
        assert!(of_kind(&candles, PatternKind::HeadAndShoulders).is_empty());
    }

    #[test]
    fn inverse_head_and_shoulders_sample_is_confirmed() {
        let candles = find("inverse-head-and-shoulders").unwrap().candles();
        let found = of_kind(&candles, PatternKind::InverseHeadAndShoulders);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].status, Status::Confirmed);
        assert_eq!(found[0].points[1].label, "Neckline high");
        weights_add_to_100(&found[0]);
    }

    #[test]
    fn developing_head_and_shoulders() {
        // Right shoulder done, price drifting above the neckline.
        let candles = candles_from_path(&[90.0, 84.0, 112.0, 100.0, 124.0, 101.0, 113.0, 106.0], 6);
        let found = of_kind(&candles, PatternKind::HeadAndShoulders);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].status, Status::Developing);
    }
}
