//! Custom pattern pages: build a pattern from predefined conditions,
//! combine them with AND or OR, choose the market to watch, and see where
//! it matched.
//!
//! Evaluation happens in the background ([`crate::monitoring`]); these
//! handlers only read and change the stored definition, plus a preview of
//! matches on recent candles. Every query is scoped to the signed-in user,
//! so other users' patterns are "not found".

use askama::Template;
use axum::Form;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::AppState;
use crate::auth::{CsrfToken, RequireUser};
use crate::error::AppError;
use crate::handlers::monitors::{Fields, field};
use crate::handlers::{Nav, pretty_time};
use crate::market::{Interval, Kline, Symbol, format_price, format_time};
use crate::models::custom_pattern::{self, CustomPattern, Definition, MAX_PER_USER};
use crate::models::user::User;
use crate::monitoring::{TICK, custom_summary};
use crate::patterns::Candle;
use crate::patterns::conditions::{Combine, Condition, ConditionKind, MA_PERIODS, Rule};

/// Alerts shown on a pattern's page.
const PATTERN_ALERTS: i64 = 100;
/// Matches listed in the recent-candles preview.
const PREVIEW_MATCHES: usize = 10;
pub const MAX_NAME_CHARS: usize = 80;
const DEFAULT_MA_PERIOD: usize = 50;

/// Pairs of conditions that can never happen on the same candle, so an
/// "all conditions" rule holding both could never match.
const EXCLUSIVE: [(ConditionKind, ConditionKind); 2] = [
    (
        ConditionKind::BullishEngulfing,
        ConditionKind::BearishEngulfing,
    ),
    (
        ConditionKind::BreakAboveSwingHigh,
        ConditionKind::BreakBelowSwingLow,
    ),
];

/// Reads and validates the definition form. Unknown values are rejected,
/// not ignored, so a tampered form is noticed.
fn parse_definition(fields: &Fields) -> Result<Definition, String> {
    let name = field(fields, "name").trim();
    if name.is_empty() {
        return Err("Give the pattern a name.".into());
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(format!(
            "Keep the name to {MAX_NAME_CHARS} characters or fewer."
        ));
    }
    if name.chars().any(char::is_control) {
        return Err("The name cannot contain control characters.".into());
    }
    let (Some(symbol), Some(interval)) = (
        Symbol::parse(field(fields, "symbol")),
        Interval::parse(field(fields, "interval")),
    ) else {
        return Err("Choose a trading pair and a timeframe from the lists.".into());
    };
    let combine = Combine::from_slug(field(fields, "match"))
        .ok_or("Choose whether all conditions or any one of them must happen.")?;
    let mut conditions: Vec<Condition> = Vec::new();
    for (_, value) in fields.iter().filter(|(k, _)| k == "condition") {
        let kind = ConditionKind::from_slug(value).ok_or("Choose conditions from the list.")?;
        let period = field(fields, "ma_period").parse().ok();
        let condition = Condition::new(kind, period).ok_or_else(|| {
            "Choose a moving average length of 20, 50, 100 or 200 candles.".to_owned()
        })?;
        if !conditions.contains(&condition) {
            conditions.push(condition);
        }
    }
    if conditions.is_empty() {
        return Err("Choose at least one condition.".into());
    }
    if combine == Combine::All {
        let has = |k: ConditionKind| conditions.iter().any(|c| c.kind() == k);
        if let Some((a, b)) = EXCLUSIVE.into_iter().find(|(a, b)| has(*a) && has(*b)) {
            return Err(format!(
                "\u{201c}{}\u{201d} and \u{201c}{}\u{201d} can never happen on the same candle. \
                 Remove one, or match any condition instead of all of them.",
                a.name(),
                b.name()
            ));
        }
    }
    Ok(Definition {
        name: name.to_owned(),
        symbol,
        interval,
        rule: Rule {
            combine,
            conditions,
        },
    })
}

struct Choice {
    value: &'static str,
    label: &'static str,
    selected: bool,
}

struct ConditionChoice {
    slug: &'static str,
    name: &'static str,
    rule: &'static str,
    checked: bool,
    /// The moving average condition shows a period select.
    moving_average: bool,
}

struct PeriodChoice {
    value: usize,
    selected: bool,
}

/// The definition form, filled in.
struct FormView {
    action: String,
    submit: &'static str,
    name: String,
    symbols: Vec<Choice>,
    intervals: Vec<Choice>,
    match_all: bool,
    conditions: Vec<ConditionChoice>,
    ma_periods: Vec<PeriodChoice>,
    max_name: usize,
}

/// Raw values to show in the form: from a submission or a stored pattern.
struct FormValues<'a> {
    name: &'a str,
    symbol: &'a str,
    interval: &'a str,
    match_all: bool,
    kinds: Vec<ConditionKind>,
    ma_period: usize,
}

impl<'a> FormValues<'a> {
    fn blank() -> Self {
        FormValues {
            name: "",
            symbol: "btcusdt",
            interval: "1h",
            match_all: true,
            kinds: Vec::new(),
            ma_period: DEFAULT_MA_PERIOD,
        }
    }

    fn from_fields(fields: &'a Fields) -> Self {
        FormValues {
            name: field(fields, "name"),
            symbol: field(fields, "symbol"),
            interval: field(fields, "interval"),
            match_all: field(fields, "match") != "any",
            kinds: fields
                .iter()
                .filter(|(k, _)| k == "condition")
                .filter_map(|(_, v)| ConditionKind::from_slug(v))
                .collect(),
            ma_period: field(fields, "ma_period")
                .parse()
                .unwrap_or(DEFAULT_MA_PERIOD),
        }
    }

    fn from_pattern(p: &'a CustomPattern) -> Self {
        let rule = p.rule();
        FormValues {
            name: &p.name,
            symbol: &p.symbol,
            interval: &p.interval,
            match_all: rule.combine == Combine::All,
            kinds: rule.conditions.iter().map(|c| c.kind()).collect(),
            ma_period: rule
                .conditions
                .iter()
                .find_map(|c| match c {
                    Condition::ReturnToMovingAverage(p) => Some(*p),
                    _ => None,
                })
                .unwrap_or(DEFAULT_MA_PERIOD),
        }
    }

    fn into_view(self, action: String, submit: &'static str) -> FormView {
        FormView {
            action,
            submit,
            name: self.name.to_owned(),
            symbols: Symbol::ALL
                .into_iter()
                .map(|s| Choice {
                    value: s.slug(),
                    label: s.display(),
                    selected: s.slug() == self.symbol,
                })
                .collect(),
            intervals: Interval::ALL
                .into_iter()
                .map(|i| Choice {
                    value: i.as_str(),
                    label: i.label(),
                    selected: i.as_str() == self.interval,
                })
                .collect(),
            match_all: self.match_all,
            conditions: ConditionKind::ALL
                .into_iter()
                .map(|k| ConditionChoice {
                    slug: k.slug(),
                    name: k.name(),
                    rule: k.rule(),
                    checked: self.kinds.contains(&k),
                    moving_average: k == ConditionKind::ReturnToMovingAverage,
                })
                .collect(),
            ma_periods: MA_PERIODS
                .into_iter()
                .map(|p| PeriodChoice {
                    value: p,
                    selected: p == self.ma_period,
                })
                .collect(),
            max_name: MAX_NAME_CHARS,
        }
    }
}

fn market_label(symbol: &str, interval: &str) -> String {
    match (Symbol::parse(symbol), Interval::parse(interval)) {
        (Some(s), Some(i)) => format!("{} · {}", s.display(), i.label()),
        _ => format!("{symbol} · {interval}"),
    }
}

/// "A and B", "A or B or C".
fn rule_text(rule: &Rule) -> String {
    let joiner = match rule.combine {
        Combine::All => " and ",
        Combine::Any => " or ",
    };
    rule.conditions
        .iter()
        .map(|c| c.name())
        .collect::<Vec<_>>()
        .join(joiner)
}

struct PatternRow {
    id: i64,
    name: String,
    market: String,
    rule: String,
    active: bool,
    alert_count: i64,
    last_checked: Option<String>,
    last_error: Option<String>,
}

struct ConditionHelp {
    name: &'static str,
    rule: &'static str,
}

#[derive(Template)]
#[template(path = "custom_patterns/list.html")]
struct ListTemplate {
    title: &'static str,
    nav: Nav,
    csrf_token: String,
    patterns: Vec<PatternRow>,
    form: FormView,
    help: Vec<ConditionHelp>,
    max_patterns: i64,
    tick_seconds: u64,
    message: Option<&'static str>,
    error: Option<String>,
}

#[derive(Deserialize)]
pub struct MessageQuery {
    msg: Option<String>,
}

fn flash(query: &MessageQuery) -> Option<&'static str> {
    match query.msg.as_deref()? {
        "deleted" => Some("Custom pattern deleted."),
        "created" => {
            Some("Custom pattern created. It is checked each time a candle closes on its market.")
        }
        "updated" => Some("Custom pattern updated. The next closed candle is checked with it."),
        "paused" => Some("Watching paused."),
        "resumed" => Some("Watching resumed."),
        _ => None,
    }
}

async fn render_list(
    state: &AppState,
    user: &User,
    csrf: &CsrfToken,
    status: StatusCode,
    message: Option<&'static str>,
    error: Option<String>,
    form: Option<&Fields>,
) -> Result<Response, AppError> {
    let patterns = custom_pattern::list_for_user(&state.db, user.id).await?;
    let values = form.map_or_else(FormValues::blank, FormValues::from_fields);
    let page = ListTemplate {
        title: "Custom patterns",
        nav: Nav::new(Some(user), csrf),
        csrf_token: csrf.as_str().to_owned(),
        patterns: patterns
            .iter()
            .map(|s| PatternRow {
                id: s.pattern.id,
                name: s.pattern.name.clone(),
                market: market_label(&s.pattern.symbol, &s.pattern.interval),
                rule: rule_text(&s.pattern.rule()),
                active: s.pattern.active,
                alert_count: s.alert_count,
                last_checked: s.pattern.last_checked_at.as_deref().map(pretty_time),
                last_error: s.pattern.last_error.clone(),
            })
            .collect(),
        form: values.into_view("/custom-patterns".into(), "Create pattern"),
        help: ConditionKind::ALL
            .into_iter()
            .map(|k| ConditionHelp {
                name: k.name(),
                rule: k.rule(),
            })
            .collect(),
        max_patterns: MAX_PER_USER,
        tick_seconds: TICK.as_secs(),
        message,
        error,
    };
    Ok((status, Html(page.render()?)).into_response())
}

/// `GET /custom-patterns`: the user's custom patterns and the form to add
/// one.
pub async fn list(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
    Query(query): Query<MessageQuery>,
) -> Result<Response, AppError> {
    render_list(
        &state,
        &user,
        &csrf,
        StatusCode::OK,
        flash(&query),
        None,
        None,
    )
    .await
}

/// `POST /custom-patterns`: creates a custom pattern.
pub async fn create(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
    Form(fields): Form<Fields>,
) -> Result<Response, AppError> {
    csrf.verify(field(&fields, "csrf_token"))?;
    let invalid = |message: String| {
        render_list(
            &state,
            &user,
            &csrf,
            StatusCode::UNPROCESSABLE_ENTITY,
            None,
            Some(message),
            Some(&fields),
        )
    };
    let def = match parse_definition(&fields) {
        Ok(def) => def,
        Err(message) => return invalid(message).await,
    };
    match custom_pattern::create(&state.db, user.id, &def).await? {
        Some(created) => {
            tracing::info!(
                user_id = user.id,
                custom_pattern_id = created.id,
                symbol = %def.symbol,
                interval = %def.interval,
                "custom pattern created"
            );
            Ok(
                Redirect::to(&format!("/custom-patterns/{}?msg=created", created.id))
                    .into_response(),
            )
        }
        None => {
            invalid(format!(
                "You can keep up to {MAX_PER_USER} custom patterns. Delete one to add another."
            ))
            .await
        }
    }
}

fn pattern_id(raw: &str) -> Result<i64, AppError> {
    raw.parse::<i64>()
        .ok()
        .filter(|id| *id > 0)
        .ok_or(AppError::NotFound)
}

async fn owned_pattern(
    state: &AppState,
    user: &User,
    raw_id: &str,
) -> Result<CustomPattern, AppError> {
    custom_pattern::find_for_user(&state.db, pattern_id(raw_id)?, user.id)
        .await?
        .ok_or(AppError::NotFound)
}

struct AlertView {
    candle: String,
    close: String,
    detected: String,
    market: String,
    market_href: String,
    summary: String,
}

impl AlertView {
    fn new(a: &custom_pattern::Alert) -> Self {
        AlertView {
            candle: format!("{} UTC", format_time(a.candle_time)),
            close: format_price(a.close),
            detected: pretty_time(&a.detected_at),
            market: market_label(&a.symbol, &a.interval),
            market_href: format!("/markets/{}?interval={}", a.symbol, a.interval),
            summary: a.summary.clone(),
        }
    }
}

struct MatchView {
    candle: String,
    summary: String,
}

/// Where the pattern matched on the market's recent closed candles.
struct Preview {
    /// `None` when market data could not be loaded.
    candles: Option<usize>,
    total: usize,
    matches: Vec<MatchView>,
}

async fn preview(state: &AppState, p: &CustomPattern) -> Preview {
    let unavailable = Preview {
        candles: None,
        total: 0,
        matches: Vec::new(),
    };
    let Some((symbol, interval)) = p.market() else {
        return unavailable;
    };
    let klines: Vec<Kline> = match state.market.candles(symbol, interval).await {
        Ok(s) => s.closed().to_vec(),
        Err(_) => return unavailable,
    };
    let Some(candles) = klines
        .iter()
        .map(Kline::to_candle)
        .collect::<Option<Vec<Candle>>>()
    else {
        return unavailable;
    };
    let rule = p.rule();
    // Checking every candle runs swing detection once per candle: plain
    // CPU work, kept off the async worker threads.
    let found = {
        let rule = rule.clone();
        let candles = candles.clone();
        tokio::task::spawn_blocking(move || rule.matches(&candles, 0..candles.len())).await
    };
    let Ok(found) = found else {
        return unavailable;
    };
    Preview {
        candles: Some(candles.len()),
        total: found.len(),
        matches: found
            .iter()
            .rev()
            .take(PREVIEW_MATCHES)
            .map(|m| MatchView {
                candle: format!("{} UTC", format_time(klines[m.index].open_time)),
                summary: custom_summary(&rule, &m.hits, &klines[m.index]),
            })
            .collect(),
    }
}

#[derive(Template)]
#[template(path = "custom_patterns/show.html")]
struct ShowTemplate {
    title: String,
    nav: Nav,
    csrf_token: String,
    id: i64,
    name: String,
    market: String,
    market_href: String,
    rule: String,
    match_label: &'static str,
    active: bool,
    created: String,
    last_checked: Option<String>,
    last_error: Option<String>,
    form: FormView,
    alerts: Vec<AlertView>,
    preview: Preview,
    message: Option<&'static str>,
    error: Option<String>,
}

/// Renders a pattern's page. `rejected` holds the error and the submitted
/// form when an edit was invalid; the page is then answered with 422 and
/// shows what was entered.
async fn render_show(
    state: &AppState,
    user: &User,
    csrf: &CsrfToken,
    p: CustomPattern,
    message: Option<&'static str>,
    rejected: Option<(String, &Fields)>,
) -> Result<Response, AppError> {
    let status = if rejected.is_some() {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    let (error, form) = rejected.map_or((None, None), |(e, f)| (Some(e), Some(f)));
    let alerts =
        custom_pattern::alerts_for_pattern(&state.db, p.id, user.id, PATTERN_ALERTS).await?;
    let preview = preview(state, &p).await;
    let rule = p.rule();
    let values = match form {
        Some(fields) => FormValues::from_fields(fields),
        None => FormValues::from_pattern(&p),
    };
    let page = ShowTemplate {
        title: format!("Custom pattern: {}", p.name),
        nav: Nav::new(Some(user), csrf),
        csrf_token: csrf.as_str().to_owned(),
        id: p.id,
        name: p.name.clone(),
        market: market_label(&p.symbol, &p.interval),
        market_href: format!("/markets/{}?interval={}", p.symbol, p.interval),
        rule: rule_text(&rule),
        match_label: rule.combine.label(),
        active: p.active,
        created: pretty_time(&p.created_at),
        last_checked: p.last_checked_at.as_deref().map(pretty_time),
        last_error: p.last_error.clone(),
        form: values.into_view(format!("/custom-patterns/{}", p.id), "Save changes"),
        alerts: alerts.iter().map(AlertView::new).collect(),
        preview,
        message,
        error,
    };
    Ok((status, Html(page.render()?)).into_response())
}

/// `GET /custom-patterns/{id}`: one pattern, its alerts and where it
/// matched recently.
pub async fn show(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
    Path(id): Path<String>,
    Query(query): Query<MessageQuery>,
) -> Result<Response, AppError> {
    let p = owned_pattern(&state, &user, &id).await?;
    render_show(&state, &user, &csrf, p, flash(&query), None).await
}

/// `POST /custom-patterns/{id}`: replaces the pattern's definition.
pub async fn update(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
    Path(id): Path<String>,
    Form(fields): Form<Fields>,
) -> Result<Response, AppError> {
    csrf.verify(field(&fields, "csrf_token"))?;
    let p = owned_pattern(&state, &user, &id).await?;
    let def = match parse_definition(&fields) {
        Ok(def) => def,
        Err(message) => {
            return render_show(&state, &user, &csrf, p, None, Some((message, &fields))).await;
        }
    };
    if !custom_pattern::update(&state.db, p.id, user.id, &def).await? {
        return Err(AppError::NotFound);
    }
    tracing::info!(
        user_id = user.id,
        custom_pattern_id = p.id,
        "custom pattern updated"
    );
    Ok(Redirect::to(&format!("/custom-patterns/{}?msg=updated", p.id)).into_response())
}

#[derive(Deserialize)]
pub struct ToggleForm {
    csrf_token: String,
    /// The state to switch to. Sending the target (rather than "flip")
    /// makes a repeated submission harmless.
    active: String,
}

/// `POST /custom-patterns/{id}/toggle`: pauses or resumes watching.
pub async fn toggle(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
    Path(id): Path<String>,
    Form(form): Form<ToggleForm>,
) -> Result<Response, AppError> {
    csrf.verify(&form.csrf_token)?;
    let active = match form.active.as_str() {
        "true" => true,
        "false" => false,
        _ => return Err(AppError::NotFound),
    };
    let id = pattern_id(&id)?;
    if !custom_pattern::set_active(&state.db, id, user.id, active).await? {
        return Err(AppError::NotFound);
    }
    let msg = if active { "resumed" } else { "paused" };
    Ok(Redirect::to(&format!("/custom-patterns/{id}?msg={msg}")).into_response())
}

#[derive(Deserialize)]
pub struct DeleteForm {
    csrf_token: String,
}

/// `POST /custom-patterns/{id}/delete`: deletes a pattern and its alerts.
pub async fn delete(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
    Path(id): Path<String>,
    Form(form): Form<DeleteForm>,
) -> Result<Response, AppError> {
    csrf.verify(&form.csrf_token)?;
    if !custom_pattern::delete(&state.db, pattern_id(&id)?, user.id).await? {
        return Err(AppError::NotFound);
    }
    Ok(Redirect::to("/custom-patterns?msg=deleted").into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(pairs: &[(&str, &str)]) -> Fields {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn base() -> Vec<(&'static str, &'static str)> {
        vec![
            ("name", "  Breakout  "),
            ("symbol", "btcusdt"),
            ("interval", "1h"),
            ("match", "all"),
        ]
    }

    #[test]
    fn a_valid_form_becomes_a_definition() {
        let mut f = base();
        f.extend([
            ("condition", "bullish-engulfing"),
            ("condition", "return-to-ma"),
            ("condition", "bullish-engulfing"),
            ("ma_period", "200"),
        ]);
        let def = parse_definition(&fields(&f)).unwrap();
        assert_eq!(def.name, "Breakout");
        assert_eq!(def.symbol, Symbol::BtcUsdt);
        assert_eq!(def.interval, Interval::H1);
        assert_eq!(def.rule.combine, Combine::All);
        assert_eq!(
            def.rule.conditions,
            vec![
                Condition::BullishEngulfing,
                Condition::ReturnToMovingAverage(200)
            ]
        );
    }

    #[test]
    fn invalid_forms_explain_what_is_wrong() {
        let long = "x".repeat(MAX_NAME_CHARS + 1);
        let cases: Vec<(Vec<(&str, &str)>, &str)> = vec![
            (vec![("name", " ")], "Give the pattern a name"),
            (vec![("name", long.as_str())], "80 characters"),
            (vec![("name", "a\u{7}b")], "control characters"),
            (vec![("symbol", "dogeusdt")], "Choose a trading pair"),
            (vec![("interval", "2h")], "Choose a trading pair"),
            (vec![("match", "xor")], "all conditions or any"),
            (vec![], "at least one condition"),
            (vec![("condition", "cup-and-handle")], "from the list"),
            (vec![("condition", "return-to-ma")], "moving average length"),
            (
                vec![("condition", "return-to-ma"), ("ma_period", "33")],
                "moving average length",
            ),
            (
                vec![
                    ("condition", "bullish-engulfing"),
                    ("condition", "bearish-engulfing"),
                ],
                "can never happen on the same candle",
            ),
        ];
        for (overrides, message) in cases {
            let mut f = base();
            for (k, v) in &overrides {
                f.retain(|(key, _)| key != k || *k == "condition");
                f.push((k, v));
            }
            let err = parse_definition(&fields(&f)).unwrap_err();
            assert!(err.contains(message), "{overrides:?}: {err}");
        }
    }

    #[test]
    fn opposite_conditions_are_fine_with_any() {
        let mut f = base();
        f.retain(|(k, _)| *k != "match");
        f.extend([
            ("match", "any"),
            ("condition", "bullish-engulfing"),
            ("condition", "bearish-engulfing"),
        ]);
        assert!(parse_definition(&fields(&f)).is_ok());
    }
}
