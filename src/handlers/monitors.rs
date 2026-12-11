//! Market monitor pages: create monitors, turn them on and off, choose
//! patterns, and see the alerts they produced.
//!
//! Evaluation happens in the background ([`crate::monitoring`]); these
//! handlers only read and change the stored configuration. Every query is
//! scoped to the signed-in user, so other users' monitors are "not found".

use askama::Template;
use axum::Form;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::AppState;
use crate::auth::{CsrfToken, RequireUser};
use crate::error::AppError;
use crate::handlers::{Nav, pretty_time};
use crate::market::{Interval, Symbol, format_price, format_time};
use crate::models::monitor::{self, Alert, Monitor};
use crate::models::user::User;
use crate::monitoring::TICK;
use crate::patterns::PatternKind;

/// Alerts shown on a monitor's page and in the recent list.
const MONITOR_ALERTS: i64 = 100;
const RECENT_ALERTS: i64 = 20;

/// A form with repeated fields (`pattern=a&pattern=b`), read as pairs.
pub(crate) type Fields = Vec<(String, String)>;

pub(crate) fn field<'a>(fields: &'a Fields, name: &str) -> &'a str {
    fields
        .iter()
        .find(|(k, _)| k == name)
        .map_or("", |(_, v)| v.as_str())
}

/// The selected patterns, or a message. Unknown values are rejected, not
/// ignored, so a tampered form is noticed.
fn selected_patterns(fields: &Fields) -> Result<Vec<PatternKind>, &'static str> {
    let mut kinds = Vec::new();
    for (_, value) in fields.iter().filter(|(k, _)| k == "pattern") {
        let kind = PatternKind::from_slug(value).ok_or("Choose patterns from the list.")?;
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    if kinds.is_empty() {
        return Err("Choose at least one pattern to monitor.");
    }
    Ok(kinds)
}

struct Choice {
    value: &'static str,
    label: &'static str,
    selected: bool,
}

struct PatternChoice {
    slug: &'static str,
    name: &'static str,
    checked: bool,
}

fn pattern_choices(selected: &[PatternKind]) -> Vec<PatternChoice> {
    PatternKind::ALL
        .into_iter()
        .map(|k| PatternChoice {
            slug: k.slug(),
            name: k.name(),
            checked: selected.contains(&k),
        })
        .collect()
}

struct AlertView {
    pattern: &'static str,
    market: String,
    market_href: String,
    confirmed: bool,
    status: &'static str,
    score: i64,
    detected: String,
    confirmed_at: Option<String>,
    span: String,
    breakout: Option<String>,
    summary: String,
}

impl AlertView {
    fn new(a: &Alert) -> Self {
        let symbol = Symbol::parse(&a.symbol);
        let confirmed = a.status == "confirmed";
        AlertView {
            pattern: PatternKind::from_slug(&a.pattern)
                .map_or("Unknown pattern", PatternKind::name),
            market: format!(
                "{} · {}",
                symbol.map_or_else(|| a.symbol.clone(), |s| s.display().to_owned()),
                a.interval
            ),
            market_href: format!("/markets/{}?interval={}", a.symbol, a.interval),
            confirmed,
            status: if confirmed {
                "Confirmed"
            } else {
                "Developing when detected"
            },
            score: a.score,
            detected: pretty_time(&a.detected_at),
            confirmed_at: a
                .confirmed_at
                .as_deref()
                .filter(|_| a.confirmed_at.as_deref() != Some(a.detected_at.as_str()))
                .map(pretty_time),
            span: format!(
                "Candles from {} to {} UTC",
                format_time(a.start_time),
                format_time(a.end_time)
            ),
            breakout: match (a.breakout_time, a.breakout_price) {
                (Some(t), Some(p)) => Some(format!(
                    "Breakout close {} on the candle opened {} UTC",
                    format_price(p),
                    format_time(t)
                )),
                _ => None,
            },
            summary: a.summary.clone(),
        }
    }
}

struct MonitorRow {
    id: i64,
    market: String,
    patterns: String,
    active: bool,
    alert_count: i64,
    last_checked: Option<String>,
    last_error: Option<String>,
}

fn market_label(m: &Monitor) -> String {
    match m.market() {
        Some((s, i)) => format!("{} · {}", s.display(), i.label()),
        None => format!("{} · {}", m.symbol, m.interval),
    }
}

fn pattern_names(m: &Monitor) -> String {
    m.pattern_kinds()
        .iter()
        .map(|k| k.name())
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Template)]
#[template(path = "monitors/list.html")]
struct ListTemplate {
    title: &'static str,
    nav: Nav,
    csrf_token: String,
    monitors: Vec<MonitorRow>,
    alerts: Vec<AlertView>,
    symbols: Vec<Choice>,
    intervals: Vec<Choice>,
    patterns: Vec<PatternChoice>,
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
        "deleted" => Some("Monitor deleted."),
        "created" => Some("Monitor created. It checks the market each time a candle closes."),
        "updated" => Some("Patterns updated."),
        "paused" => Some("Monitoring paused."),
        "resumed" => Some("Monitoring resumed."),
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
    let monitors = monitor::list_for_user(&state.db, user.id).await?;
    let alerts = monitor::recent_alerts_for_user(&state.db, user.id, RECENT_ALERTS).await?;
    let chosen_symbol = form.map_or("btcusdt", |f| field(f, "symbol"));
    let chosen_interval = form.map_or("1h", |f| field(f, "interval"));
    let chosen_patterns = form
        .and_then(|f| selected_patterns(f).ok())
        .unwrap_or_default();
    let page = ListTemplate {
        title: "Market monitors",
        nav: Nav::new(Some(user), csrf),
        csrf_token: csrf.as_str().to_owned(),
        monitors: monitors
            .iter()
            .map(|s| MonitorRow {
                id: s.monitor.id,
                market: market_label(&s.monitor),
                patterns: pattern_names(&s.monitor),
                active: s.monitor.active,
                alert_count: s.alert_count,
                last_checked: s.monitor.last_checked_at.as_deref().map(pretty_time),
                last_error: s.monitor.last_error.clone(),
            })
            .collect(),
        alerts: alerts.iter().map(AlertView::new).collect(),
        symbols: Symbol::ALL
            .into_iter()
            .map(|s| Choice {
                value: s.slug(),
                label: s.display(),
                selected: s.slug() == chosen_symbol,
            })
            .collect(),
        intervals: Interval::ALL
            .into_iter()
            .map(|i| Choice {
                value: i.as_str(),
                label: i.label(),
                selected: i.as_str() == chosen_interval,
            })
            .collect(),
        patterns: pattern_choices(&chosen_patterns),
        tick_seconds: TICK.as_secs(),
        message,
        error,
    };
    Ok((status, Html(page.render()?)).into_response())
}

/// `GET /monitors`: the user's monitors, recent alerts and the form to add
/// a monitor.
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

/// `POST /monitors`: creates a monitor.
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
    let (Some(symbol), Some(interval)) = (
        Symbol::parse(field(&fields, "symbol")),
        Interval::parse(field(&fields, "interval")),
    ) else {
        return invalid("Choose a trading pair and a timeframe from the lists.".into()).await;
    };
    let kinds = match selected_patterns(&fields) {
        Ok(kinds) => kinds,
        Err(message) => return invalid(message.into()).await,
    };
    match monitor::create(&state.db, user.id, symbol, interval, &kinds).await? {
        Some(created) => {
            tracing::info!(
                user_id = user.id,
                monitor_id = created.id,
                %symbol,
                %interval,
                "monitor created"
            );
            Ok(Redirect::to(&format!("/monitors/{}?msg=created", created.id)).into_response())
        }
        None => {
            invalid(format!(
                "You already monitor {} on {}. Open that monitor to change its patterns.",
                symbol.display(),
                interval.label()
            ))
            .await
        }
    }
}

fn monitor_id(raw: &str) -> Result<i64, AppError> {
    raw.parse::<i64>()
        .ok()
        .filter(|id| *id > 0)
        .ok_or(AppError::NotFound)
}

async fn owned_monitor(state: &AppState, user: &User, raw_id: &str) -> Result<Monitor, AppError> {
    monitor::find_for_user(&state.db, monitor_id(raw_id)?, user.id)
        .await?
        .ok_or(AppError::NotFound)
}

#[derive(Template)]
#[template(path = "monitors/show.html")]
struct ShowTemplate {
    title: String,
    nav: Nav,
    csrf_token: String,
    id: i64,
    market: String,
    market_href: String,
    active: bool,
    created: String,
    last_checked: Option<String>,
    last_error: Option<String>,
    patterns: Vec<PatternChoice>,
    alerts: Vec<AlertView>,
    message: Option<&'static str>,
    error: Option<&'static str>,
}

async fn render_show(
    state: &AppState,
    user: &User,
    csrf: &CsrfToken,
    m: Monitor,
    status: StatusCode,
    message: Option<&'static str>,
    error: Option<&'static str>,
) -> Result<Response, AppError> {
    let alerts = monitor::alerts_for_monitor(&state.db, m.id, user.id, MONITOR_ALERTS).await?;
    let page = ShowTemplate {
        title: format!("Monitor: {}", market_label(&m)),
        nav: Nav::new(Some(user), csrf),
        csrf_token: csrf.as_str().to_owned(),
        id: m.id,
        market: market_label(&m),
        market_href: format!("/markets/{}?interval={}", m.symbol, m.interval),
        active: m.active,
        created: pretty_time(&m.created_at),
        last_checked: m.last_checked_at.as_deref().map(pretty_time),
        last_error: m.last_error.clone(),
        patterns: pattern_choices(&m.pattern_kinds()),
        alerts: alerts.iter().map(AlertView::new).collect(),
        message,
        error,
    };
    Ok((status, Html(page.render()?)).into_response())
}

/// `GET /monitors/{id}`: one monitor and the patterns it detected.
pub async fn show(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
    Path(id): Path<String>,
    Query(query): Query<MessageQuery>,
) -> Result<Response, AppError> {
    let m = owned_monitor(&state, &user, &id).await?;
    render_show(&state, &user, &csrf, m, StatusCode::OK, flash(&query), None).await
}

/// `POST /monitors/{id}/patterns`: changes which patterns are monitored.
pub async fn update_patterns(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
    Path(id): Path<String>,
    Form(fields): Form<Fields>,
) -> Result<Response, AppError> {
    csrf.verify(field(&fields, "csrf_token"))?;
    let m = owned_monitor(&state, &user, &id).await?;
    let kinds = match selected_patterns(&fields) {
        Ok(kinds) => kinds,
        Err(message) => {
            return render_show(
                &state,
                &user,
                &csrf,
                m,
                StatusCode::UNPROCESSABLE_ENTITY,
                None,
                Some(message),
            )
            .await;
        }
    };
    monitor::update_patterns(&state.db, m.id, user.id, &kinds).await?;
    Ok(Redirect::to(&format!("/monitors/{}?msg=updated", m.id)).into_response())
}

#[derive(Deserialize)]
pub struct ToggleForm {
    csrf_token: String,
    /// The state to switch to. Sending the target (rather than "flip")
    /// makes a repeated submission harmless.
    active: String,
}

/// `POST /monitors/{id}/toggle`: activates or deactivates a monitor.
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
    let id = monitor_id(&id)?;
    if !monitor::set_active(&state.db, id, user.id, active).await? {
        return Err(AppError::NotFound);
    }
    let msg = if active { "resumed" } else { "paused" };
    Ok(Redirect::to(&format!("/monitors/{id}?msg={msg}")).into_response())
}

#[derive(Deserialize)]
pub struct DeleteForm {
    csrf_token: String,
}

/// `POST /monitors/{id}/delete`: deletes a monitor and its alerts.
pub async fn delete(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
    Path(id): Path<String>,
    Form(form): Form<DeleteForm>,
) -> Result<Response, AppError> {
    csrf.verify(&form.csrf_token)?;
    if !monitor::delete(&state.db, monitor_id(&id)?, user.id).await? {
        return Err(AppError::NotFound);
    }
    Ok(Redirect::to("/monitors?msg=deleted").into_response())
}
