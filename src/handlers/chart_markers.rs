//! Turns a stored analysis into what the chart page shows: the findings
//! grouped into titled sections, and the markers the browser draws on top of
//! the chart image (see `static/js/annotations.js`).
//!
//! Each finding that has a trustworthy position gets a number. The same
//! number appears next to the marker on the chart and next to the finding
//! in the list, so the two can be matched up.

use serde::Serialize;

use crate::services::analysis::{ChartAnalysis, Finding, FindingStatus};
use crate::services::annotation::Shape;

/// Longest label drawn on the chart; the full label is in the list.
const MAX_MARKER_LABEL: usize = 32;

/// One finding in the list, with the number of its marker if it is drawn.
pub struct FindingView {
    pub f: Finding,
    pub marker: Option<usize>,
}

/// A titled list of findings on the chart page.
pub struct FindingSection {
    pub title: &'static str,
    pub empty: &'static str,
    pub items: Vec<FindingView>,
}

/// A shape for the browser to draw, in fractions of the image size.
#[derive(Debug, Serialize, PartialEq)]
pub struct Marker {
    /// Shown on the chart and in the findings list; `None` for HH/HL/LH/LL
    /// points, which are labelled by their name instead.
    pub n: Option<usize>,
    /// Stable key used for colour and the show/hide toggles.
    pub category: &'static str,
    /// Human-readable name of the category, for the toggles.
    pub group: &'static str,
    pub label: String,
    pub confirmed: bool,
    pub shape: Shape,
    pub x1: f64,
    pub y1: f64,
    pub x2: Option<f64>,
    pub y2: Option<f64>,
}

/// Everything the chart page needs from an analysis.
pub struct ChartMarkers {
    pub sections: Vec<FindingSection>,
    pub markers: Vec<Marker>,
}

impl ChartMarkers {
    /// The markers as JSON for the page's `data-annotations` attribute.
    /// The template HTML-escapes it, and the browser decodes the attribute
    /// before the script parses it, so labels cannot break out of it.
    pub fn json(&self) -> String {
        serde_json::to_string(&self.markers).unwrap_or_else(|_| "[]".to_owned())
    }
}

fn short_label(label: &str) -> String {
    if label.chars().count() <= MAX_MARKER_LABEL {
        label.to_owned()
    } else {
        let cut: String = label.chars().take(MAX_MARKER_LABEL - 1).collect();
        format!("{}…", cut.trim_end())
    }
}

/// Builds the page sections and markers for an analysis.
pub fn build(a: &ChartAnalysis) -> ChartMarkers {
    // (category key, group name, section title, text when empty, findings)
    let groups: [(
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &[Finding],
    ); 6] = [
        (
            "bos",
            "Break of structure",
            "Break of Structure (BOS)",
            "No break of structure identified.",
            &a.break_of_structure,
        ),
        (
            "choch",
            "Change of character",
            "Change of Character (CHoCH)",
            "No change of character identified.",
            &a.change_of_character,
        ),
        (
            "sr",
            "Support and resistance",
            "Support and resistance",
            "No clear support or resistance areas identified.",
            &a.support_resistance,
        ),
        (
            "swing",
            "Swing points",
            "Swing highs and lows",
            "No swing points identified.",
            &a.swing_points,
        ),
        (
            "liquidity",
            "Liquidity areas",
            "Possible liquidity areas",
            "No liquidity areas identified.",
            &a.liquidity_areas,
        ),
        (
            "pattern",
            "Chart patterns",
            "Chart patterns",
            "No recognisable chart pattern identified.",
            &a.chart_patterns,
        ),
    ];

    let mut markers = Vec::new();

    // HH/HL and LH/LL points first, so numbered findings draw on top.
    for (seq, category, group) in [
        (
            &a.higher_highs_higher_lows,
            "rising",
            "Higher highs and lows",
        ),
        (&a.lower_highs_lower_lows, "falling", "Lower highs and lows"),
    ] {
        for p in &seq.points {
            markers.push(Marker {
                n: None,
                category,
                group,
                label: p.label.short().to_owned(),
                confirmed: true,
                shape: Shape::Point,
                x1: p.x,
                y1: p.y,
                x2: None,
                y2: None,
            });
        }
    }

    let mut next = 1;
    let sections = groups
        .into_iter()
        .map(|(category, group, title, empty, findings)| FindingSection {
            title,
            empty,
            items: findings
                .iter()
                .map(|f| {
                    let marker = f.annotation.map(|ann| {
                        let n = next;
                        next += 1;
                        markers.push(Marker {
                            n: Some(n),
                            category,
                            group,
                            label: short_label(&f.label),
                            confirmed: f.status == FindingStatus::Confirmed,
                            shape: ann.shape,
                            x1: ann.x1,
                            y1: ann.y1,
                            x2: ann.x2,
                            y2: ann.y2,
                        });
                        n
                    });
                    FindingView {
                        f: f.clone(),
                        marker,
                    }
                })
                .collect(),
        })
        .collect();

    ChartMarkers { sections, markers }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::analysis::parse_and_validate;
    use serde_json::json;

    fn finding(label: &str, annotation: serde_json::Value) -> serde_json::Value {
        json!({
            "label": label, "status": "possible", "confidence": "medium",
            "location": "somewhere", "price_label": null,
            "visible_evidence": "Seen.", "interpretation": "Means.",
            "annotation": annotation
        })
    }

    fn analysis() -> ChartAnalysis {
        let seq = |present: &str, points: serde_json::Value| {
            json!({
                "present": present, "confidence": "medium",
                "visible_evidence": "Seen.", "interpretation": "Means.", "points": points
            })
        };
        let reply = json!({
            "is_chart": true,
            "image_quality": { "readability": "clear", "notes": "" },
            "summary": "Summary.",
            "market_direction": { "direction": "bullish", "confidence": "medium",
                                  "visible_evidence": "Seen.", "interpretation": "Means." },
            "market_structure": { "description": "Up.", "confidence": "medium",
                                  "visible_evidence": "Seen.", "interpretation": "Means." },
            "higher_highs_higher_lows": seq("yes", json!([{ "label": "HH", "x": 0.3, "y": 0.2 }])),
            "lower_highs_lower_lows": seq("no", json!([])),
            "break_of_structure": [
                finding("Bullish BOS", json!({ "shape": "level", "x1": 0.2, "y1": 0.3, "x2": 0.6, "y2": null }))
            ],
            "change_of_character": [],
            "support_resistance": [
                finding("Support zone", json!(null)),
                finding("A very long resistance label that goes on and on", json!({ "shape": "zone", "x1": 0.1, "y1": 0.5, "x2": 0.9, "y2": 0.55 }))
            ],
            "swing_points": [],
            "liquidity_areas": [],
            "chart_patterns": [],
            "uncertainties": []
        });
        parse_and_validate(&reply.to_string()).unwrap()
    }

    #[test]
    fn numbers_only_findings_with_positions() {
        let built = build(&analysis());
        let numbers: Vec<Option<usize>> = built
            .sections
            .iter()
            .flat_map(|s| s.items.iter().map(|i| i.marker))
            .collect();
        // BOS gets 1, the support zone without a position none, resistance 2.
        assert_eq!(numbers, [Some(1), None, Some(2)]);
        assert_eq!(built.sections.len(), 6);
    }

    #[test]
    fn markers_carry_shape_category_and_short_labels() {
        let built = build(&analysis());
        assert_eq!(built.markers.len(), 3);

        let hh = &built.markers[0];
        assert_eq!(
            (hh.n, hh.category, hh.label.as_str()),
            (None, "rising", "HH")
        );

        let bos = &built.markers[1];
        assert_eq!(
            (bos.n, bos.category, bos.shape),
            (Some(1), "bos", Shape::Level)
        );
        assert!(!bos.confirmed);

        let res = &built.markers[2];
        assert_eq!(res.shape, Shape::Zone);
        assert!(res.label.ends_with('…') && res.label.chars().count() <= MAX_MARKER_LABEL);
    }

    #[test]
    fn json_is_a_list_of_markers() {
        let built = build(&analysis());
        let parsed: serde_json::Value = serde_json::from_str(&built.json()).unwrap();
        assert_eq!(parsed[1]["shape"], "level");
        assert_eq!(parsed[1]["n"], 1);
        assert_eq!(parsed[0]["n"], serde_json::Value::Null);
    }
}
