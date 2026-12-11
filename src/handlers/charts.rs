//! Chart uploads, their AI analyses and the images themselves.
//!
//! Every handler here requires a signed-in user and loads charts with
//! [`chart::find_for_user`], so another user's chart id behaves exactly like
//! a chart that does not exist (404).

use askama::Template;
use axum::Form;
use axum::extract::multipart::MultipartError;
use axum::extract::{Multipart, Path, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::AppState;
use crate::auth::{CsrfToken, RequireUser};
use crate::error::AppError;
use crate::handlers::chart_markers::{self, FindingSection};
use crate::handlers::{Nav, pretty_time};
use crate::models::ai_usage;
use crate::models::chart::{self, Chart, ChartSummary, NewChart};
use crate::models::conversation::{self, ChatMessage, Role};
use crate::models::user::User;
use crate::services::analysis::ChartAnalysis;
use crate::services::conversation::{MAX_QUESTION_CHARS, clean_question, recent_history};
use crate::services::openai::QuestionRequest;
use crate::services::upload::{self, UploadError};

/// Field name of the file input in the upload form.
const FILE_FIELD: &str = "chart";

#[derive(Template)]
#[template(path = "charts/new.html")]
struct UploadTemplate {
    title: &'static str,
    nav: Nav,
    csrf_token: String,
    max_mb: u64,
    ai_available: bool,
    error: Option<String>,
}

fn render_upload(
    state: &AppState,
    user: &User,
    csrf: &CsrfToken,
    status: StatusCode,
    error: Option<String>,
) -> Result<Response, AppError> {
    let page = UploadTemplate {
        title: "Analyse a chart",
        nav: Nav::new(Some(user), csrf),
        csrf_token: csrf.as_str().to_owned(),
        max_mb: state.config.max_upload_size_mb,
        ai_available: state.openai.is_configured(),
        error,
    };
    Ok((status, Html(page.render()?)).into_response())
}

pub async fn new_form(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
) -> Result<Response, AppError> {
    render_upload(&state, &user, &csrf, StatusCode::OK, None)
}

struct ListItem {
    id: i64,
    name: String,
    uploaded: String,
    status: &'static str,
    status_class: &'static str,
    /// Questions asked about the chart so far.
    questions: i64,
}

impl From<ChartSummary> for ListItem {
    fn from(c: ChartSummary) -> Self {
        let (status, status_class) = match c.status.as_deref() {
            Some("completed") => ("Analysed", "ok"),
            Some("failed") => ("Analysis failed", "bad"),
            _ => ("Not analysed", "muted"),
        };
        ListItem {
            id: c.id,
            name: c.original_name,
            uploaded: pretty_time(&c.created_at),
            status,
            status_class,
            questions: c.message_count / 2,
        }
    }
}

#[derive(Template)]
#[template(path = "charts/list.html")]
struct ListTemplate {
    title: &'static str,
    nav: Nav,
    charts: Vec<ListItem>,
}

pub async fn list(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
) -> Result<Html<String>, AppError> {
    let charts = chart::list_for_user(&state.db, user.id).await?;
    let page = ListTemplate {
        title: "Your charts",
        nav: Nav::new(Some(&user), &csrf),
        charts: charts.into_iter().map(ListItem::from).collect(),
    };
    Ok(Html(page.render()?))
}

/// What the upload form sent.
struct Upload {
    csrf_token: String,
    file_name: String,
    bytes: Vec<u8>,
}

/// Reads the multipart form, stopping as soon as the file exceeds the
/// limit. The route's body limit is the hard cap; this check gives a
/// friendly message for files just over it.
async fn read_upload(multipart: &mut Multipart, max_bytes: usize) -> Result<Upload, UploadFailure> {
    let mut upload = Upload {
        csrf_token: String::new(),
        file_name: String::new(),
        bytes: Vec::new(),
    };
    while let Some(mut field) = multipart.next_field().await? {
        match field.name() {
            Some("csrf_token") => upload.csrf_token = field.text().await?,
            Some(FILE_FIELD) => {
                upload.file_name = field.file_name().unwrap_or_default().to_owned();
                while let Some(chunk) = field.chunk().await? {
                    if upload.bytes.len() + chunk.len() > max_bytes {
                        return Err(UploadFailure::TooLarge);
                    }
                    upload.bytes.extend_from_slice(&chunk);
                }
            }
            // Unknown fields are ignored.
            _ => {}
        }
    }
    Ok(upload)
}

enum UploadFailure {
    TooLarge,
    Malformed,
}

impl From<MultipartError> for UploadFailure {
    fn from(err: MultipartError) -> Self {
        if err.status() == StatusCode::PAYLOAD_TOO_LARGE {
            UploadFailure::TooLarge
        } else {
            tracing::info!(error = %err, "malformed upload");
            UploadFailure::Malformed
        }
    }
}

/// Receives an upload, stores it and (when OpenAI is configured) analyses
/// it straight away, then shows the chart page.
pub async fn upload(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
    mut multipart: Multipart,
) -> Result<Response, AppError> {
    let max_bytes = state.config.max_upload_bytes();
    let max_mb = state.config.max_upload_size_mb;
    let form = match read_upload(&mut multipart, max_bytes).await {
        Ok(form) => form,
        Err(UploadFailure::TooLarge) => {
            // The form token is unread when the body is cut off, so it
            // cannot be checked here; nothing is stored either way.
            let msg = UploadError::TooLarge { max_mb }.message();
            return render_upload(
                &state,
                &user,
                &csrf,
                StatusCode::PAYLOAD_TOO_LARGE,
                Some(msg),
            );
        }
        Err(UploadFailure::Malformed) => {
            return render_upload(
                &state,
                &user,
                &csrf,
                StatusCode::BAD_REQUEST,
                Some("The upload could not be read. Please try again.".into()),
            );
        }
    };
    csrf.verify(&form.csrf_token)?;

    let kind = match upload::validate(&form.file_name, &form.bytes, max_bytes, max_mb) {
        Ok(kind) => kind,
        Err(err) => {
            return render_upload(
                &state,
                &user,
                &csrf,
                StatusCode::UNPROCESSABLE_ENTITY,
                Some(err.message()),
            );
        }
    };

    let dir = &state.config.upload_dir;
    let stored_name = upload::store(dir, &form.bytes, kind)
        .await
        .map_err(|err| AppError::Internal(format!("failed to store upload: {err}")))?;
    let original_name = upload::display_name(&form.file_name);
    let new_chart = NewChart {
        user_id: user.id,
        stored_name: &stored_name,
        original_name: &original_name,
        content_type: kind.content_type(),
        size_bytes: form.bytes.len() as i64,
    };
    let chart = match chart::create(&state.db, &new_chart).await {
        Ok(chart) => chart,
        Err(err) => {
            // Do not leave an orphaned file behind.
            let _ = upload::remove(dir, &stored_name).await;
            return Err(err.into());
        }
    };
    tracing::info!(
        user_id = user.id,
        chart_id = chart.id,
        size = chart.size_bytes,
        "chart uploaded"
    );

    if state.openai.is_configured() {
        run_analysis(&state, &chart, &form.bytes).await?;
    }
    Ok(Redirect::to(&format!("/charts/{}", chart.id)).into_response())
}

/// Shown when a user has used up their OpenAI requests for the day.
const AI_LIMIT_REACHED: &str = "You have reached today's limit of AI requests. Try again later.";

/// Calls the vision model and stores the outcome, success or failure. A
/// user over the daily AI limit gets a failed analysis saying so, which
/// they can retry later from the chart's page.
async fn run_analysis(state: &AppState, chart: &Chart, image: &[u8]) -> Result<(), AppError> {
    let model = state.openai.model();
    let allowed = ai_usage::try_reserve(
        &state.db,
        chart.user_id,
        ai_usage::Kind::Analysis,
        state.config.ai_daily_limit,
    )
    .await?;
    if !allowed {
        tracing::warn!(
            user_id = chart.user_id,
            chart_id = chart.id,
            "daily AI limit reached"
        );
        chart::save_analysis_failure(&state.db, chart.id, model, AI_LIMIT_REACHED).await?;
        return Ok(());
    }
    match state.openai.analyze_chart(image, &chart.content_type).await {
        Ok(analysis) => {
            let json = serde_json::to_string(&analysis)
                .map_err(|err| AppError::Internal(err.to_string()))?;
            chart::save_analysis(&state.db, chart.id, model, &json).await?;
            tracing::info!(chart_id = chart.id, "chart analysed");
        }
        Err(err) => {
            tracing::warn!(chart_id = chart.id, error = %err, "chart analysis failed");
            chart::save_analysis_failure(&state.db, chart.id, model, err.user_message()).await?;
        }
    }
    Ok(())
}

/// One message in the chart's conversation, ready for the template.
struct MessageView {
    id: i64,
    from_user: bool,
    content: String,
    sent: String,
}

impl From<ChatMessage> for MessageView {
    fn from(m: ChatMessage) -> Self {
        MessageView {
            id: m.id,
            from_user: m.role == Role::User,
            sent: pretty_time(&m.created_at),
            content: m.content,
        }
    }
}

#[derive(Template)]
#[template(path = "charts/show.html")]
struct ShowTemplate {
    title: &'static str,
    nav: Nav,
    csrf_token: String,
    chart: Chart,
    uploaded: String,
    size_kb: i64,
    ai_available: bool,
    analysis: Option<ChartAnalysis>,
    sections: Vec<FindingSection>,
    /// Markers to draw on the chart, as JSON (see `chart_markers`).
    annotations_json: String,
    marker_count: usize,
    analysed: Option<String>,
    model: Option<String>,
    failure: Option<String>,
    messages: Vec<MessageView>,
    question_value: String,
    question_error: Option<String>,
    max_question_chars: usize,
}

/// Parses a chart id from the URL; anything else is "not found".
fn chart_id(raw: &str) -> Result<i64, AppError> {
    raw.parse::<i64>().map_err(|_| AppError::NotFound)
}

async fn owned_chart(state: &AppState, user: &User, raw_id: &str) -> Result<Chart, AppError> {
    chart::find_for_user(&state.db, chart_id(raw_id)?, user.id)
        .await?
        .ok_or(AppError::NotFound)
}

/// The chart's analysis as shown on the page, plus its JSON when it
/// completed (needed to answer questions).
struct LoadedAnalysis {
    analysis: Option<ChartAnalysis>,
    json: Option<String>,
    failure: Option<String>,
    analysed: Option<String>,
    model: Option<String>,
}

async fn load_analysis(state: &AppState, chart: &Chart) -> Result<LoadedAnalysis, AppError> {
    let mut loaded = LoadedAnalysis {
        analysis: None,
        json: None,
        failure: None,
        analysed: None,
        model: None,
    };
    let Some(record) = chart::find_analysis(&state.db, chart.id).await? else {
        return Ok(loaded);
    };
    loaded.analysed = Some(pretty_time(&record.updated_at));
    loaded.model = Some(record.model);
    match (record.status.as_str(), record.result_json) {
        ("completed", Some(json)) => match serde_json::from_str::<ChartAnalysis>(&json) {
            Ok(a) => {
                loaded.analysis = Some(a);
                loaded.json = Some(json);
            }
            Err(err) => {
                tracing::error!(chart_id = chart.id, %err, "stored analysis is unreadable");
                loaded.failure = Some("The stored analysis could not be read.".to_owned());
            }
        },
        _ => loaded.failure = record.error,
    }
    Ok(loaded)
}

/// What the question form should show when the page is re-rendered after a
/// failed question.
#[derive(Default)]
struct QuestionState {
    value: String,
    error: Option<String>,
}

async fn render_show(
    state: &AppState,
    user: &User,
    csrf: &CsrfToken,
    chart: Chart,
    status: StatusCode,
    question: QuestionState,
) -> Result<Response, AppError> {
    let loaded = load_analysis(state, &chart).await?;
    let messages = conversation::messages_for_chart(&state.db, chart.id, user.id).await?;
    let markers = loaded.analysis.as_ref().map(chart_markers::build);
    let annotations_json = markers
        .as_ref()
        .map_or_else(|| "[]".to_owned(), |m| m.json());
    let marker_count = markers.as_ref().map_or(0, |m| m.markers.len());

    let page = ShowTemplate {
        title: "Chart analysis",
        nav: Nav::new(Some(user), csrf),
        csrf_token: csrf.as_str().to_owned(),
        uploaded: pretty_time(&chart.created_at),
        size_kb: (chart.size_bytes + 1023) / 1024,
        ai_available: state.openai.is_configured(),
        sections: markers.map(|m| m.sections).unwrap_or_default(),
        annotations_json,
        marker_count,
        analysis: loaded.analysis,
        analysed: loaded.analysed,
        model: loaded.model,
        failure: loaded.failure,
        messages: messages.into_iter().map(MessageView::from).collect(),
        question_value: question.value,
        question_error: question.error,
        max_question_chars: MAX_QUESTION_CHARS,
        chart,
    };
    Ok((status, Html(page.render()?)).into_response())
}

pub async fn show(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    let chart = owned_chart(&state, &user, &id).await?;
    render_show(
        &state,
        &user,
        &csrf,
        chart,
        StatusCode::OK,
        QuestionState::default(),
    )
    .await
}

/// Sends the chart image, only to its owner.
pub async fn image(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    let chart = owned_chart(&state, &user, &id).await?;
    let bytes = upload::read(&state.config.upload_dir, &chart.stored_name)
        .await
        .map_err(|err| {
            tracing::error!(chart_id = chart.id, %err, "chart image missing");
            AppError::NotFound
        })?;
    Ok((
        [
            (header::CONTENT_TYPE, chart.content_type),
            // Private: shared caches must not keep one user's chart.
            (header::CACHE_CONTROL, "private, max-age=3600".to_owned()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
        ],
        bytes,
    )
        .into_response())
}

#[derive(Deserialize)]
pub struct AnalyzeForm {
    #[serde(default)]
    csrf_token: String,
}

/// Runs (or retries) the analysis of a chart that has none yet.
pub async fn analyze(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
    Path(id): Path<String>,
    Form(form): Form<AnalyzeForm>,
) -> Result<Response, AppError> {
    csrf.verify(&form.csrf_token)?;
    let chart = owned_chart(&state, &user, &id).await?;
    let location = format!("/charts/{}", chart.id);

    let existing = chart::find_analysis(&state.db, chart.id).await?;
    let completed = existing.is_some_and(|r| r.status == "completed");
    if completed || !state.openai.is_configured() {
        return Ok(Redirect::to(&location).into_response());
    }

    let bytes = upload::read(&state.config.upload_dir, &chart.stored_name)
        .await
        .map_err(|err| AppError::Internal(format!("chart image unreadable: {err}")))?;
    run_analysis(&state, &chart, &bytes).await?;
    Ok(Redirect::to(&location).into_response())
}

#[derive(Deserialize)]
pub struct QuestionForm {
    #[serde(default)]
    csrf_token: String,
    #[serde(default)]
    question: String,
}

/// Answers a follow-up question about a chart and stores both in the
/// chart's conversation. On failure the page is shown again with the
/// question still in the form, and nothing is stored.
pub async fn ask(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
    Path(id): Path<String>,
    Form(form): Form<QuestionForm>,
) -> Result<Response, AppError> {
    csrf.verify(&form.csrf_token)?;
    let chart = owned_chart(&state, &user, &id).await?;
    let fail = |status: StatusCode, message: String, chart: Chart| {
        let question = QuestionState {
            value: form.question.clone(),
            error: Some(message),
        };
        render_show(&state, &user, &csrf, chart, status, question)
    };

    let question = match clean_question(&form.question) {
        Ok(q) => q,
        Err(err) => return fail(StatusCode::UNPROCESSABLE_ENTITY, err.message(), chart).await,
    };
    if !state.openai.is_configured() {
        let msg = "Questions are not available because no OpenAI API key is configured.";
        return fail(StatusCode::SERVICE_UNAVAILABLE, msg.into(), chart).await;
    }
    let Some(analysis_json) = load_analysis(&state, &chart).await?.json else {
        let msg = "Questions can be asked once the chart has been analysed.";
        return fail(StatusCode::CONFLICT, msg.into(), chart).await;
    };

    let allowed = ai_usage::try_reserve(
        &state.db,
        user.id,
        ai_usage::Kind::Question,
        state.config.ai_daily_limit,
    )
    .await?;
    if !allowed {
        tracing::warn!(
            user_id = user.id,
            chart_id = chart.id,
            "daily AI limit reached"
        );
        return fail(
            StatusCode::TOO_MANY_REQUESTS,
            AI_LIMIT_REACHED.into(),
            chart,
        )
        .await;
    }

    let image = upload::read(&state.config.upload_dir, &chart.stored_name)
        .await
        .map_err(|err| AppError::Internal(format!("chart image unreadable: {err}")))?;
    let messages = conversation::messages_for_chart(&state.db, chart.id, user.id).await?;
    let (history, omitted) = recent_history(&messages);

    let request = QuestionRequest {
        image: &image,
        content_type: &chart.content_type,
        analysis_json: &analysis_json,
        history,
        omitted,
        question: &question,
    };
    // Only sizes are logged: questions and answers may be personal.
    tracing::info!(
        chart_id = chart.id,
        question_chars = question.chars().count(),
        history = history.len(),
        omitted,
        "answering chart question"
    );
    match state.openai.answer_question(&request).await {
        Ok(answer) => {
            conversation::add_exchange(&state.db, user.id, chart.id, &question, &answer).await?;
            Ok(Redirect::to(&format!("/charts/{}#conversation-end", chart.id)).into_response())
        }
        Err(err) => {
            tracing::warn!(chart_id = chart.id, error = %err, "chart question failed");
            fail(
                StatusCode::BAD_GATEWAY,
                err.question_message().into(),
                chart,
            )
            .await
        }
    }
}
