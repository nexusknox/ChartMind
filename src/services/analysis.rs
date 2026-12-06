//! The structured chart analysis: its shape, the instructions given to the
//! vision model, and the validation applied before anything is saved.
//!
//! The model is asked for JSON matching [`json_schema`]. Its reply is then
//! parsed into [`ChartAnalysis`] (unknown fields are rejected) and checked by
//! [`parse_and_validate`]: required explanations must be present, text and
//! lists are bounded, and claims stronger than the evidence allows are
//! downgraded. Only the validated value is stored.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::services::annotation::{self, Annotation, SwingMark};

/// Longest accepted text field, in characters.
const MAX_TEXT: usize = 1500;
const MAX_LABEL: usize = 120;
const MAX_PRICE_LABEL: usize = 40;
/// Most items accepted in any one list.
const MAX_ITEMS: usize = 12;
/// Most swing points kept per sequence; extras are dropped.
const MAX_POINTS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Readability {
    Clear,
    Partial,
    Poor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Bullish,
    Bearish,
    Ranging,
    Unclear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Presence {
    Yes,
    No,
    Unclear,
}

/// Whether the screenshot itself shows enough to call something confirmed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingStatus {
    Confirmed,
    Possible,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageQuality {
    pub readability: Readability,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectionAssessment {
    pub direction: Direction,
    pub confidence: Confidence,
    pub visible_evidence: String,
    pub interpretation: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StructureAssessment {
    pub description: String,
    pub confidence: Confidence,
    pub visible_evidence: String,
    pub interpretation: String,
}

/// Higher highs/higher lows or lower highs/lower lows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SequenceAssessment {
    pub present: Presence,
    pub confidence: Confidence,
    pub visible_evidence: String,
    pub interpretation: String,
    /// The labelled swing points, for drawing on the chart. Analyses saved
    /// before positions existed have none.
    #[serde(default)]
    pub points: Vec<SwingMark>,
}

/// One identified item: a BOS, a support level, a pattern, and so on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    pub label: String,
    pub status: FindingStatus,
    pub confidence: Confidence,
    /// Where on the chart, in words ("right third, near the top").
    pub location: String,
    /// A price exactly as printed on the chart, or `None`.
    pub price_label: Option<String>,
    pub visible_evidence: String,
    pub interpretation: String,
    /// Where to draw the finding on the chart, or `None` when the position
    /// is unknown or not trustworthy (see [`annotation`]). Analyses saved
    /// before positions existed have none.
    #[serde(default)]
    pub annotation: Option<Annotation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChartAnalysis {
    pub is_chart: bool,
    pub image_quality: ImageQuality,
    pub summary: String,
    pub market_direction: DirectionAssessment,
    pub market_structure: StructureAssessment,
    pub higher_highs_higher_lows: SequenceAssessment,
    pub lower_highs_lower_lows: SequenceAssessment,
    pub break_of_structure: Vec<Finding>,
    pub change_of_character: Vec<Finding>,
    pub support_resistance: Vec<Finding>,
    pub swing_points: Vec<Finding>,
    pub liquidity_areas: Vec<Finding>,
    pub chart_patterns: Vec<Finding>,
    pub uncertainties: Vec<String>,
}

/// Why a model reply was not accepted. The text is logged, not shown.
#[derive(Debug, thiserror::Error, PartialEq)]
pub enum ValidationError {
    #[error("reply is not valid analysis JSON: {0}")]
    Json(String),
    #[error("{0} is empty")]
    Empty(String),
    #[error("{0} is too long")]
    TooLong(String),
    #[error("{0} has too many items")]
    TooMany(String),
}

/// The system instructions sent with every analysis request: the analysis
/// rules plus how to give positions on the image.
pub fn system_prompt() -> String {
    format!("{SYSTEM_PROMPT}\n\n{}", annotation::PROMPT_RULES)
}

/// The analysis rules, without the position instructions.
const SYSTEM_PROMPT: &str = "\
You are a careful technical analysis assistant. You explain what a chart screenshot shows; \
you never give financial advice, trade recommendations, entries, targets or stop losses.

Rules:
- Base every statement on what is actually visible in the image. Never invent prices, \
dates, indicator values or chart levels. Only fill price_label with a number that is \
printed and legible on the chart (axis label, price tag or annotation), copied exactly; \
otherwise use null and describe the location in words instead.
- Keep visible evidence (what can be seen: candles, wicks, swings, labels) separate from \
interpretation (what it may mean). Put each in its own field.
- Explain why you identified each structure or pattern.
- Communicate uncertainty. When details are unclear (low resolution, cropped, no axis, \
too few candles), say so, lower your confidence, and list the limitation in uncertainties.
- Use status \"confirmed\" only when the screenshot clearly shows the completed structure \
(for example a candle close beyond the swing level for a break of structure, or a completed \
breakout for a pattern). Otherwise use \"possible\".
- Empty lists are fine. Do not include an item just to fill a section.
- If the image is not a price chart, set is_chart to false, explain in summary, set \
direction to unclear and leave all lists empty.

Definitions:
- Market direction: bullish, bearish, ranging, or unclear.
- Break of Structure (BOS): price breaking a prior swing high (uptrend) or swing low \
(downtrend) in the direction of the existing trend.
- Change of Character (CHoCH): the first break against the prevailing structure, \
suggesting a possible trend change.
- Liquidity areas: zones where stop orders plausibly cluster, such as equal highs/lows or \
just beyond obvious swing points.";

/// The user message that accompanies the screenshot.
pub const USER_PROMPT: &str = "\
Analyse this chart screenshot. Identify and explain: overall market direction; market \
structure; higher highs and higher lows; lower highs and lower lows; breaks of structure; \
changes of character; support and resistance areas; swing highs and swing lows; possible \
liquidity areas; and recognisable chart patterns. Where you can locate a finding precisely, \
give its position on the image; otherwise leave it out. Reply with JSON only, following the \
schema.";

/// JSON Schema for the model's reply, in the strict form OpenAI's
/// structured outputs require (every property required, no extras).
pub fn json_schema() -> Value {
    let confidence = json!({ "type": "string", "enum": ["low", "medium", "high"] });
    let text = json!({ "type": "string" });
    let finding = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["label", "status", "confidence", "location", "price_label",
                     "visible_evidence", "interpretation", "annotation"],
        "properties": {
            "label": text,
            "status": { "type": "string", "enum": ["confirmed", "possible"] },
            "confidence": confidence,
            "location": text,
            "price_label": { "type": ["string", "null"] },
            "visible_evidence": text,
            "interpretation": text,
            "annotation": annotation::annotation_schema()
        }
    });
    let findings = json!({ "type": "array", "items": finding });
    let sequence = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["present", "confidence", "visible_evidence", "interpretation", "points"],
        "properties": {
            "present": { "type": "string", "enum": ["yes", "no", "unclear"] },
            "confidence": confidence,
            "visible_evidence": text,
            "interpretation": text,
            "points": annotation::points_schema()
        }
    });
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["is_chart", "image_quality", "summary", "market_direction",
                     "market_structure", "higher_highs_higher_lows", "lower_highs_lower_lows",
                     "break_of_structure", "change_of_character", "support_resistance",
                     "swing_points", "liquidity_areas", "chart_patterns", "uncertainties"],
        "properties": {
            "is_chart": { "type": "boolean" },
            "image_quality": {
                "type": "object",
                "additionalProperties": false,
                "required": ["readability", "notes"],
                "properties": {
                    "readability": { "type": "string", "enum": ["clear", "partial", "poor"] },
                    "notes": text
                }
            },
            "summary": text,
            "market_direction": {
                "type": "object",
                "additionalProperties": false,
                "required": ["direction", "confidence", "visible_evidence", "interpretation"],
                "properties": {
                    "direction": { "type": "string",
                                   "enum": ["bullish", "bearish", "ranging", "unclear"] },
                    "confidence": confidence,
                    "visible_evidence": text,
                    "interpretation": text
                }
            },
            "market_structure": {
                "type": "object",
                "additionalProperties": false,
                "required": ["description", "confidence", "visible_evidence", "interpretation"],
                "properties": {
                    "description": text,
                    "confidence": confidence,
                    "visible_evidence": text,
                    "interpretation": text
                }
            },
            "higher_highs_higher_lows": sequence,
            "lower_highs_lower_lows": sequence,
            "break_of_structure": findings,
            "change_of_character": findings,
            "support_resistance": findings,
            "swing_points": findings,
            "liquidity_areas": findings,
            "chart_patterns": findings,
            "uncertainties": { "type": "array", "items": text }
        }
    })
}

/// Trims a text field and checks it is present and not too long.
fn check_text(value: &mut String, field: &str, max: usize) -> Result<(), ValidationError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(ValidationError::Empty(field.to_owned()));
    }
    if trimmed.chars().count() > max {
        return Err(ValidationError::TooLong(field.to_owned()));
    }
    *value = trimmed.to_owned();
    Ok(())
}

fn check_finding(f: &mut Finding, field: &str, poor_image: bool) -> Result<(), ValidationError> {
    check_text(&mut f.label, &format!("{field}.label"), MAX_LABEL)?;
    check_text(&mut f.location, &format!("{field}.location"), MAX_TEXT)?;
    check_text(
        &mut f.visible_evidence,
        &format!("{field}.visible_evidence"),
        MAX_TEXT,
    )?;
    check_text(
        &mut f.interpretation,
        &format!("{field}.interpretation"),
        MAX_TEXT,
    )?;

    // A price label must look like a number read off the chart. Anything
    // else (blank, prose, an overlong string) is dropped rather than shown
    // as if it were a real level.
    f.price_label = f
        .price_label
        .take()
        .map(|p| p.trim().to_owned())
        .filter(|p| {
            !p.is_empty()
                && p.chars().count() <= MAX_PRICE_LABEL
                && p.chars().any(|c| c.is_ascii_digit())
        });

    // "Confirmed" needs both clear evidence and a readable image.
    if f.status == FindingStatus::Confirmed && (f.confidence == Confidence::Low || poor_image) {
        f.status = FindingStatus::Possible;
    }

    // A marker drawn on the chart looks precise, so only keep positions for
    // findings the model is reasonably sure of on a readable image, and only
    // if the coordinates themselves make sense.
    f.annotation = if f.confidence == Confidence::Low || poor_image {
        None
    } else {
        f.annotation.take().and_then(Annotation::validated)
    };
    Ok(())
}

fn check_findings(
    list: &mut [Finding],
    field: &str,
    poor_image: bool,
) -> Result<(), ValidationError> {
    if list.len() > MAX_ITEMS {
        return Err(ValidationError::TooMany(field.to_owned()));
    }
    list.iter_mut()
        .try_for_each(|f| check_finding(f, field, poor_image))
}

/// Keeps only swing points that can be drawn honestly: the sequence must be
/// present with at least medium confidence on a readable chart, and each
/// point must carry a label belonging to this sequence (HH/HL for rising,
/// LH/LL for falling) and a plausible position.
fn keep_trustworthy_points(seq: &mut SequenceAssessment, rising: bool, unreadable: bool) {
    if unreadable || seq.present != Presence::Yes || seq.confidence == Confidence::Low {
        seq.points.clear();
        return;
    }
    seq.points = seq
        .points
        .iter()
        .filter(|p| p.label.is_rising() == rising)
        .filter_map(|p| p.validated())
        .take(MAX_POINTS)
        .collect();
}

/// Parses the model's JSON reply and validates it. On success the returned
/// value is safe to store and display.
pub fn parse_and_validate(raw: &str) -> Result<ChartAnalysis, ValidationError> {
    let mut a: ChartAnalysis =
        serde_json::from_str(raw).map_err(|err| ValidationError::Json(err.to_string()))?;

    check_text(&mut a.summary, "summary", MAX_TEXT)?;
    // Notes may legitimately be empty for a clean image.
    a.image_quality.notes = a.image_quality.notes.trim().to_owned();
    if a.image_quality.notes.chars().count() > MAX_TEXT {
        return Err(ValidationError::TooLong("image_quality.notes".into()));
    }

    if !a.is_chart {
        // Nothing about market structure can be said about a non-chart.
        a.market_direction.direction = Direction::Unclear;
        a.market_direction.confidence = Confidence::Low;
        for list in [
            &mut a.break_of_structure,
            &mut a.change_of_character,
            &mut a.support_resistance,
            &mut a.swing_points,
            &mut a.liquidity_areas,
            &mut a.chart_patterns,
        ] {
            list.clear();
        }
    }

    let d = &mut a.market_direction;
    check_text(
        &mut d.visible_evidence,
        "market_direction.visible_evidence",
        MAX_TEXT,
    )?;
    check_text(
        &mut d.interpretation,
        "market_direction.interpretation",
        MAX_TEXT,
    )?;

    let s = &mut a.market_structure;
    check_text(&mut s.description, "market_structure.description", MAX_TEXT)?;
    check_text(
        &mut s.visible_evidence,
        "market_structure.visible_evidence",
        MAX_TEXT,
    )?;
    check_text(
        &mut s.interpretation,
        "market_structure.interpretation",
        MAX_TEXT,
    )?;

    for (seq, name) in [
        (&mut a.higher_highs_higher_lows, "higher_highs_higher_lows"),
        (&mut a.lower_highs_lower_lows, "lower_highs_lower_lows"),
    ] {
        check_text(
            &mut seq.visible_evidence,
            &format!("{name}.visible_evidence"),
            MAX_TEXT,
        )?;
        check_text(
            &mut seq.interpretation,
            &format!("{name}.interpretation"),
            MAX_TEXT,
        )?;
    }

    let poor = a.image_quality.readability == Readability::Poor;
    keep_trustworthy_points(&mut a.higher_highs_higher_lows, true, poor || !a.is_chart);
    keep_trustworthy_points(&mut a.lower_highs_lower_lows, false, poor || !a.is_chart);
    check_findings(&mut a.break_of_structure, "break_of_structure", poor)?;
    check_findings(&mut a.change_of_character, "change_of_character", poor)?;
    check_findings(&mut a.support_resistance, "support_resistance", poor)?;
    check_findings(&mut a.swing_points, "swing_points", poor)?;
    check_findings(&mut a.liquidity_areas, "liquidity_areas", poor)?;
    check_findings(&mut a.chart_patterns, "chart_patterns", poor)?;

    if a.uncertainties.len() > MAX_ITEMS {
        return Err(ValidationError::TooMany("uncertainties".into()));
    }
    a.uncertainties = a
        .uncertainties
        .into_iter()
        .map(|u| u.trim().to_owned())
        .filter(|u| !u.is_empty())
        .collect();
    if a.uncertainties.iter().any(|u| u.chars().count() > MAX_TEXT) {
        return Err(ValidationError::TooLong("uncertainties".into()));
    }

    Ok(a)
}

// Labels used by the templates.

impl Readability {
    pub fn label(self) -> &'static str {
        match self {
            Readability::Clear => "Clear",
            Readability::Partial => "Partly readable",
            Readability::Poor => "Hard to read",
        }
    }
}

impl Direction {
    pub fn label(self) -> &'static str {
        match self {
            Direction::Bullish => "Bullish",
            Direction::Bearish => "Bearish",
            Direction::Ranging => "Ranging",
            Direction::Unclear => "Unclear",
        }
    }

    /// CSS class for colouring.
    pub fn class(self) -> &'static str {
        match self {
            Direction::Bullish => "bull",
            Direction::Bearish => "bear",
            Direction::Ranging | Direction::Unclear => "neutral",
        }
    }
}

impl Confidence {
    pub fn label(self) -> &'static str {
        match self {
            Confidence::Low => "Low confidence",
            Confidence::Medium => "Medium confidence",
            Confidence::High => "High confidence",
        }
    }
}

impl Presence {
    pub fn label(self) -> &'static str {
        match self {
            Presence::Yes => "Present",
            Presence::No => "Not present",
            Presence::Unclear => "Unclear",
        }
    }
}

impl FindingStatus {
    pub fn label(self) -> &'static str {
        match self {
            FindingStatus::Confirmed => "Confirmed on chart",
            FindingStatus::Possible => "Possible",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A complete, valid reply, as the model would send it.
    pub fn sample_reply() -> Value {
        let finding = json!({
            "label": "Bullish BOS",
            "status": "confirmed",
            "confidence": "high",
            "location": "middle of the chart",
            "price_label": " 64,250 ",
            "visible_evidence": "A candle closes above the prior swing high.",
            "interpretation": "Buyers broke the last high, continuing the uptrend.",
            "annotation": { "shape": "level", "x1": 0.4, "y1": 0.3, "x2": 0.7, "y2": null }
        });
        let seq = json!({
            "present": "yes",
            "confidence": "medium",
            "visible_evidence": "Three rising swing lows.",
            "interpretation": "An uptrend structure.",
            "points": [
                { "label": "HL", "x": 0.2, "y": 0.8 },
                { "label": "HH", "x": 0.35, "y": 0.4 },
                { "label": "LL", "x": 0.5, "y": 0.9 }
            ]
        });
        json!({
            "is_chart": true,
            "image_quality": { "readability": "clear", "notes": "" },
            "summary": "An uptrend with a recent break of structure.",
            "market_direction": {
                "direction": "bullish", "confidence": "medium",
                "visible_evidence": "Rising swings.", "interpretation": "Buyers in control."
            },
            "market_structure": {
                "description": "Higher highs and higher lows.", "confidence": "medium",
                "visible_evidence": "Swings step upward.", "interpretation": "Uptrend."
            },
            "higher_highs_higher_lows": seq,
            "lower_highs_lower_lows": {
                "present": "no", "confidence": "medium",
                "visible_evidence": "No falling highs.", "interpretation": "No downtrend.",
                "points": [{ "label": "LH", "x": 0.6, "y": 0.2 }]
            },
            "break_of_structure": [finding],
            "change_of_character": [],
            "support_resistance": [],
            "swing_points": [],
            "liquidity_areas": [],
            "chart_patterns": [],
            "uncertainties": ["  The time frame is not shown.  ", ""]
        })
    }

    #[test]
    fn accepts_and_normalises_a_valid_reply() {
        let a = parse_and_validate(&sample_reply().to_string()).unwrap();
        assert_eq!(a.market_direction.direction, Direction::Bullish);
        let bos = &a.break_of_structure[0];
        assert_eq!(bos.status, FindingStatus::Confirmed);
        assert_eq!(bos.price_label.as_deref(), Some("64,250"));
        assert_eq!(a.uncertainties, vec!["The time frame is not shown."]);
    }

    #[test]
    fn rejects_malformed_or_incomplete_replies() {
        assert!(matches!(
            parse_and_validate("not json"),
            Err(ValidationError::Json(_))
        ));

        let mut extra = sample_reply();
        extra["advice"] = json!("buy now");
        assert!(matches!(
            parse_and_validate(&extra.to_string()),
            Err(ValidationError::Json(_))
        ));

        let mut bad_enum = sample_reply();
        bad_enum["market_direction"]["direction"] = json!("to the moon");
        assert!(matches!(
            parse_and_validate(&bad_enum.to_string()),
            Err(ValidationError::Json(_))
        ));

        let mut empty = sample_reply();
        empty["break_of_structure"][0]["visible_evidence"] = json!("   ");
        assert_eq!(
            parse_and_validate(&empty.to_string()),
            Err(ValidationError::Empty(
                "break_of_structure.visible_evidence".into()
            ))
        );

        let mut long = sample_reply();
        long["summary"] = json!("x".repeat(MAX_TEXT + 1));
        assert_eq!(
            parse_and_validate(&long.to_string()),
            Err(ValidationError::TooLong("summary".into()))
        );

        let mut many = sample_reply();
        many["chart_patterns"] = json!(vec![sample_reply()["break_of_structure"][0].clone(); 13]);
        assert_eq!(
            parse_and_validate(&many.to_string()),
            Err(ValidationError::TooMany("chart_patterns".into()))
        );
    }

    #[test]
    fn downgrades_claims_the_evidence_does_not_support() {
        let mut low = sample_reply();
        low["break_of_structure"][0]["confidence"] = json!("low");
        let a = parse_and_validate(&low.to_string()).unwrap();
        assert_eq!(a.break_of_structure[0].status, FindingStatus::Possible);

        let mut poor = sample_reply();
        poor["image_quality"]["readability"] = json!("poor");
        let a = parse_and_validate(&poor.to_string()).unwrap();
        assert_eq!(a.break_of_structure[0].status, FindingStatus::Possible);
    }

    #[test]
    fn drops_price_labels_that_are_not_numbers() {
        for label in [json!("near the top"), json!(""), json!("9".repeat(41))] {
            let mut reply = sample_reply();
            reply["break_of_structure"][0]["price_label"] = label;
            let a = parse_and_validate(&reply.to_string()).unwrap();
            assert_eq!(a.break_of_structure[0].price_label, None);
        }
    }

    #[test]
    fn keeps_trustworthy_positions() {
        let a = parse_and_validate(&sample_reply().to_string()).unwrap();
        let bos = a.break_of_structure[0].annotation.unwrap();
        assert_eq!(bos.shape, annotation::Shape::Level);
        // The LL point does not belong in a rising sequence.
        let labels: Vec<&str> = a
            .higher_highs_higher_lows
            .points
            .iter()
            .map(|p| p.label.short())
            .collect();
        assert_eq!(labels, ["HL", "HH"]);
        // A sequence that is not present has nothing to draw.
        assert!(a.lower_highs_lower_lows.points.is_empty());
    }

    #[test]
    fn drops_positions_that_could_mislead() {
        // Low confidence finding: text kept, marker dropped.
        let mut low = sample_reply();
        low["break_of_structure"][0]["confidence"] = json!("low");
        let a = parse_and_validate(&low.to_string()).unwrap();
        assert_eq!(a.break_of_structure.len(), 1);
        assert_eq!(a.break_of_structure[0].annotation, None);

        // Hard-to-read image: no markers or points at all.
        let mut poor = sample_reply();
        poor["image_quality"]["readability"] = json!("poor");
        let a = parse_and_validate(&poor.to_string()).unwrap();
        assert_eq!(a.break_of_structure[0].annotation, None);
        assert!(a.higher_highs_higher_lows.points.is_empty());

        // Coordinates in pixels rather than fractions.
        let mut pixels = sample_reply();
        pixels["break_of_structure"][0]["annotation"] =
            json!({ "shape": "point", "x1": 412, "y1": 230, "x2": null, "y2": null });
        let a = parse_and_validate(&pixels.to_string()).unwrap();
        assert_eq!(a.break_of_structure[0].annotation, None);

        // Low-confidence sequence: no points.
        let mut unsure = sample_reply();
        unsure["higher_highs_higher_lows"]["confidence"] = json!("low");
        let a = parse_and_validate(&unsure.to_string()).unwrap();
        assert!(a.higher_highs_higher_lows.points.is_empty());
    }

    #[test]
    fn rejects_malformed_positions() {
        let mut bad_shape = sample_reply();
        bad_shape["break_of_structure"][0]["annotation"]["shape"] = json!("circle");
        assert!(matches!(
            parse_and_validate(&bad_shape.to_string()),
            Err(ValidationError::Json(_))
        ));
        let mut bad_label = sample_reply();
        bad_label["higher_highs_higher_lows"]["points"][0]["label"] = json!("XX");
        assert!(matches!(
            parse_and_validate(&bad_label.to_string()),
            Err(ValidationError::Json(_))
        ));
    }

    #[test]
    fn analyses_saved_before_positions_still_load() {
        let mut old = sample_reply();
        old["break_of_structure"][0]
            .as_object_mut()
            .unwrap()
            .remove("annotation");
        old["higher_highs_higher_lows"]
            .as_object_mut()
            .unwrap()
            .remove("points");
        let a: ChartAnalysis = serde_json::from_value(old).unwrap();
        assert_eq!(a.break_of_structure[0].annotation, None);
        assert!(a.higher_highs_higher_lows.points.is_empty());
    }

    #[test]
    fn schema_asks_for_positions() {
        let schema = json_schema();
        let finding = &schema["properties"]["break_of_structure"]["items"];
        assert!(
            finding["required"]
                .as_array()
                .unwrap()
                .contains(&json!("annotation"))
        );
        let seq = &schema["properties"]["higher_highs_higher_lows"];
        assert!(
            seq["required"]
                .as_array()
                .unwrap()
                .contains(&json!("points"))
        );
        assert!(system_prompt().contains("fractions of the WHOLE image"));
    }

    #[test]
    fn non_charts_have_no_findings() {
        let mut reply = sample_reply();
        reply["is_chart"] = json!(false);
        let a = parse_and_validate(&reply.to_string()).unwrap();
        assert!(a.break_of_structure.is_empty());
        assert!(a.higher_highs_higher_lows.points.is_empty());
        assert_eq!(a.market_direction.direction, Direction::Unclear);
    }

    #[test]
    fn sample_matches_the_schema_shape() {
        // Every property the schema requires is present in the sample, and
        // vice versa, so the schema and the Rust types stay in step.
        let schema = json_schema();
        let required: Vec<&str> = schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        let sample = sample_reply();
        let keys: Vec<&str> = sample
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        for key in &required {
            assert!(keys.contains(key), "sample lacks {key}");
        }
        assert_eq!(required.len(), keys.len());
    }
}
