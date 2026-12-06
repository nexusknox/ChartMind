//! Where on the screenshot a finding is, so the chart page can draw it.
//!
//! The vision model gives positions as fractions of the whole image:
//! `x` runs from 0.0 (left edge) to 1.0 (right edge) and `y` from 0.0 (top
//! edge) to 1.0 (bottom edge). Fractions instead of pixels keep the numbers
//! independent of the image's size, so the browser can scale them to however
//! large the image is displayed.
//!
//! A drawn marker looks authoritative, so positions are treated with more
//! suspicion than text. [`Annotation::validated`] drops (rather than guesses
//! at) anything malformed: values that are not numbers, positions well
//! outside the image, shapes missing a coordinate, and shapes too small to
//! see or so large they mark nothing in particular. The caller additionally
//! drops positions for low-confidence findings and hard-to-read images.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// How far outside the image (as a fraction) a coordinate may be and still
/// be clamped to the edge. Models often answer 1.01 for "at the right
/// edge"; anything further out is treated as a wrong answer.
const EDGE_TOLERANCE: f64 = 0.03;
/// Smallest width, height or length (as a fraction of the image) for a
/// shape to be drawn. Anything smaller is not a real location.
const MIN_EXTENT: f64 = 0.01;
/// Tallest a zone may be. A "zone" covering half the chart marks nothing.
const MAX_ZONE_HEIGHT: f64 = 0.5;
/// Largest share of the image a box may cover.
const MAX_BOX_AREA: f64 = 0.9;

/// The kind of mark drawn on the chart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    /// A single spot, e.g. a swing high: `(x1, y1)`.
    Point,
    /// A horizontal price level from `x1` to `x2` at height `y1`, e.g. a
    /// support line or the level a break of structure crossed.
    Level,
    /// A horizontal band from `x1` to `x2`, between heights `y1` and `y2`,
    /// e.g. a support/resistance zone or a liquidity area.
    Zone,
    /// A straight line from `(x1, y1)` to `(x2, y2)`, e.g. a trendline or
    /// a pattern's neckline.
    Segment,
    /// A rectangle with corners `(x1, y1)` and `(x2, y2)`, e.g. the extent
    /// of a chart pattern.
    Box,
}

/// A finding's position on the chart, in fractions of the image size.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Annotation {
    pub shape: Shape,
    pub x1: f64,
    pub y1: f64,
    pub x2: Option<f64>,
    pub y2: Option<f64>,
}

/// The label of a point in a higher-highs/higher-lows or
/// lower-highs/lower-lows sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SwingLabel {
    #[serde(rename = "HH")]
    HigherHigh,
    #[serde(rename = "HL")]
    HigherLow,
    #[serde(rename = "LH")]
    LowerHigh,
    #[serde(rename = "LL")]
    LowerLow,
}

impl SwingLabel {
    pub fn short(self) -> &'static str {
        match self {
            SwingLabel::HigherHigh => "HH",
            SwingLabel::HigherLow => "HL",
            SwingLabel::LowerHigh => "LH",
            SwingLabel::LowerLow => "LL",
        }
    }

    /// Whether the label belongs to an uptrend sequence (HH/HL) rather than
    /// a downtrend one (LH/LL).
    pub fn is_rising(self) -> bool {
        matches!(self, SwingLabel::HigherHigh | SwingLabel::HigherLow)
    }
}

/// One labelled swing point in a sequence.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwingMark {
    pub label: SwingLabel,
    pub x: f64,
    pub y: f64,
}

/// Brings a coordinate into `0.0..=1.0`, or `None` if it is not a number or
/// is too far outside the image to be a plausible position.
fn coord(v: f64) -> Option<f64> {
    if !v.is_finite() || !(-EDGE_TOLERANCE..=1.0 + EDGE_TOLERANCE).contains(&v) {
        return None;
    }
    Some(v.clamp(0.0, 1.0))
}

/// Orders two values so the first is the smaller.
fn ordered(a: f64, b: f64) -> (f64, f64) {
    if a <= b { (a, b) } else { (b, a) }
}

impl Annotation {
    /// Returns a cleaned copy fit to draw, or `None` if the position cannot
    /// be trusted. Coordinates are clamped to the image, and pairs are
    /// ordered (left before right, top before bottom) where order carries
    /// no meaning.
    pub fn validated(self) -> Option<Annotation> {
        let x1 = coord(self.x1)?;
        let y1 = coord(self.y1)?;
        let second = || -> Option<(f64, f64)> { Some((coord(self.x2?)?, coord(self.y2?)?)) };

        match self.shape {
            Shape::Point => Some(Annotation {
                shape: Shape::Point,
                x1,
                y1,
                x2: None,
                y2: None,
            }),
            Shape::Level => {
                let (left, right) = ordered(x1, coord(self.x2?)?);
                (right - left >= MIN_EXTENT).then_some(Annotation {
                    shape: Shape::Level,
                    x1: left,
                    y1,
                    x2: Some(right),
                    y2: None,
                })
            }
            Shape::Zone => {
                let (x2, y2) = second()?;
                let (left, right) = ordered(x1, x2);
                let (top, bottom) = ordered(y1, y2);
                if right - left < MIN_EXTENT || bottom - top > MAX_ZONE_HEIGHT {
                    return None;
                }
                if bottom - top < MIN_EXTENT / 2.0 {
                    // A zone too thin to see as a band is drawn as a level.
                    return Some(Annotation {
                        shape: Shape::Level,
                        x1: left,
                        y1: top,
                        x2: Some(right),
                        y2: None,
                    });
                }
                Some(Annotation {
                    shape: Shape::Zone,
                    x1: left,
                    y1: top,
                    x2: Some(right),
                    y2: Some(bottom),
                })
            }
            Shape::Segment => {
                // Direction matters for a line only in that its ends are
                // where the model said; keep them as given.
                let (x2, y2) = second()?;
                ((x2 - x1).hypot(y2 - y1) >= MIN_EXTENT).then_some(Annotation {
                    shape: Shape::Segment,
                    x1,
                    y1,
                    x2: Some(x2),
                    y2: Some(y2),
                })
            }
            Shape::Box => {
                let (x2, y2) = second()?;
                let (left, right) = ordered(x1, x2);
                let (top, bottom) = ordered(y1, y2);
                let (w, h) = (right - left, bottom - top);
                if w < MIN_EXTENT || h < MIN_EXTENT || w * h > MAX_BOX_AREA {
                    return None;
                }
                Some(Annotation {
                    shape: Shape::Box,
                    x1: left,
                    y1: top,
                    x2: Some(right),
                    y2: Some(bottom),
                })
            }
        }
    }
}

impl SwingMark {
    /// Returns the mark with its position clamped to the image, or `None`
    /// if the position is not plausible.
    pub fn validated(self) -> Option<SwingMark> {
        Some(SwingMark {
            label: self.label,
            x: coord(self.x)?,
            y: coord(self.y)?,
        })
    }
}

/// The text sent to the model explaining how to give positions.
pub const PROMPT_RULES: &str = "\
Positions on the image (annotation and points):
- Give positions as fractions of the WHOLE image, including axes and margins: x from 0.0 \
(left edge) to 1.0 (right edge), y from 0.0 (top edge) to 1.0 (bottom edge). Example: \
x 0.5, y 0.25 is horizontally centred, a quarter of the way down.
- annotation shapes: \"point\" (x1, y1) for a single spot such as a swing high; \"level\" \
(x1 to x2 at height y1) for a horizontal price level; \"zone\" (x1 to x2, between heights \
y1 and y2) for a support/resistance zone or liquidity area; \"segment\" ((x1, y1) to \
(x2, y2)) for a trendline or neckline; \"box\" (corners (x1, y1) and (x2, y2)) for the extent \
of a chart pattern. Set unused coordinates to null.
- Set annotation to null whenever you cannot point to the location precisely. A missing \
annotation is far better than a misleading one: the user will see your marker drawn on \
their chart.
- For higher_highs_higher_lows list the visible HH and HL swing points in points; for \
lower_highs_lower_lows list LH and LL points. Use an empty list when the sequence is not \
present or the points cannot be located precisely.";

/// JSON Schema for [`Annotation`] or null, in OpenAI's strict form.
pub fn annotation_schema() -> Value {
    let number = json!({ "type": "number" });
    let optional_number = json!({ "type": ["number", "null"] });
    json!({
        "anyOf": [
            {
                "type": "object",
                "additionalProperties": false,
                "required": ["shape", "x1", "y1", "x2", "y2"],
                "properties": {
                    "shape": { "type": "string",
                               "enum": ["point", "level", "zone", "segment", "box"] },
                    "x1": number,
                    "y1": number,
                    "x2": optional_number,
                    "y2": optional_number
                }
            },
            { "type": "null" }
        ]
    })
}

/// JSON Schema for a list of [`SwingMark`]s.
pub fn points_schema() -> Value {
    json!({
        "type": "array",
        "items": {
            "type": "object",
            "additionalProperties": false,
            "required": ["label", "x", "y"],
            "properties": {
                "label": { "type": "string", "enum": ["HH", "HL", "LH", "LL"] },
                "x": { "type": "number" },
                "y": { "type": "number" }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ann(shape: Shape, x1: f64, y1: f64, x2: Option<f64>, y2: Option<f64>) -> Annotation {
        Annotation {
            shape,
            x1,
            y1,
            x2,
            y2,
        }
    }

    #[test]
    fn clamps_slight_overshoot_and_rejects_far_outside() {
        let a = ann(Shape::Point, 1.02, -0.01, None, None)
            .validated()
            .unwrap();
        assert_eq!((a.x1, a.y1), (1.0, 0.0));

        for bad in [1.2, -0.5, f64::NAN, f64::INFINITY] {
            assert_eq!(ann(Shape::Point, bad, 0.5, None, None).validated(), None);
            assert_eq!(ann(Shape::Point, 0.5, bad, None, None).validated(), None);
        }
        // Pixel values instead of fractions.
        assert_eq!(
            ann(Shape::Box, 120.0, 40.0, Some(300.0), Some(200.0)).validated(),
            None
        );
    }

    #[test]
    fn point_ignores_unused_coordinates() {
        let a = ann(Shape::Point, 0.3, 0.4, Some(0.9), Some(0.9))
            .validated()
            .unwrap();
        assert_eq!((a.x2, a.y2), (None, None));
    }

    #[test]
    fn shapes_need_their_coordinates() {
        assert_eq!(ann(Shape::Level, 0.1, 0.4, None, None).validated(), None);
        for shape in [Shape::Zone, Shape::Segment, Shape::Box] {
            assert_eq!(ann(shape, 0.1, 0.4, Some(0.6), None).validated(), None);
            assert_eq!(ann(shape, 0.1, 0.4, None, Some(0.6)).validated(), None);
        }
    }

    #[test]
    fn orders_corners_and_turns_flat_zones_into_levels() {
        let b = ann(Shape::Box, 0.8, 0.7, Some(0.2), Some(0.3))
            .validated()
            .unwrap();
        assert_eq!((b.x1, b.y1, b.x2, b.y2), (0.2, 0.3, Some(0.8), Some(0.7)));

        let level = ann(Shape::Level, 0.9, 0.5, Some(0.1), Some(0.2))
            .validated()
            .unwrap();
        assert_eq!((level.x1, level.x2, level.y2), (0.1, Some(0.9), None));

        let flat = ann(Shape::Zone, 0.1, 0.5, Some(0.9), Some(0.5))
            .validated()
            .unwrap();
        assert_eq!(flat.shape, Shape::Level);
        assert_eq!(flat.y1, 0.5);
    }

    #[test]
    fn segments_keep_their_direction() {
        let s = ann(Shape::Segment, 0.8, 0.2, Some(0.1), Some(0.9))
            .validated()
            .unwrap();
        assert_eq!((s.x1, s.y1, s.x2, s.y2), (0.8, 0.2, Some(0.1), Some(0.9)));
    }

    #[test]
    fn rejects_shapes_too_small_or_too_large_to_mean_anything() {
        assert_eq!(
            ann(Shape::Level, 0.5, 0.5, Some(0.505), None).validated(),
            None
        );
        assert_eq!(
            ann(Shape::Segment, 0.5, 0.5, Some(0.502), Some(0.502)).validated(),
            None
        );
        assert_eq!(
            ann(Shape::Box, 0.5, 0.5, Some(0.505), Some(0.8)).validated(),
            None
        );
        // Whole-image box and half-chart zone.
        assert_eq!(
            ann(Shape::Box, 0.0, 0.0, Some(1.0), Some(1.0)).validated(),
            None
        );
        assert_eq!(
            ann(Shape::Zone, 0.0, 0.1, Some(1.0), Some(0.7)).validated(),
            None
        );
    }

    #[test]
    fn swing_marks_are_clamped_or_dropped() {
        let ok = SwingMark {
            label: SwingLabel::HigherHigh,
            x: 0.5,
            y: 1.01,
        };
        assert_eq!(ok.validated().unwrap().y, 1.0);
        let bad = SwingMark {
            label: SwingLabel::LowerLow,
            x: 2.0,
            y: 0.5,
        };
        assert_eq!(bad.validated(), None);
    }
}
