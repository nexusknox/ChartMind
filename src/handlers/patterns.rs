//! The pattern scanner: upload OHLC candles (or pick a built-in sample)
//! and see which patterns the deterministic engine finds.
//!
//! The handlers only read the form and shape the results for display;
//! all detection happens in [`crate::patterns`]. Nothing is stored.

use askama::Template;
use axum::extract::multipart::MultipartError;
use axum::extract::{Multipart, Path};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Response};

use crate::auth::{CsrfToken, RequireUser};
use crate::error::AppError;
use crate::handlers::Nav;
use crate::handlers::candle_chart::{self, CandleChart};
use crate::models::user::User;
use crate::patterns::{self, Bias, Candle, DetectedPattern, PatternKind, Status, samples};
use crate::services::candle_csv::{self, MAX_CSV_BYTES, MAX_ROWS};
use crate::services::upload;

/// Field name of the CSV file input.
const FILE_FIELD: &str = "candles";

/// Body limit for the scanner form: the largest CSV plus room for the
/// other fields and multipart framing.
pub const BODY_LIMIT: usize = MAX_CSV_BYTES + 64 * 1024;

/// Formats a price with sensible precision for its size.
pub fn fmt_price(price: f64) -> String {
    let abs = price.abs();
    if abs >= 1.0 {
        format!("{price:.2}")
    } else if abs >= 0.01 {
        format!("{price:.4}")
    } else {
        format!("{price:.8}")
    }
}

struct SampleOption {
    slug: &'static str,
    name: &'static str,
}

struct KindInfo {
    name: &'static str,
    rule: &'static str,
}

#[derive(Template)]
#[template(path = "patterns/form.html")]
struct FormTemplate {
    title: &'static str,
    nav: Nav,
    csrf_token: String,
    samples: Vec<SampleOption>,
    kinds: Vec<KindInfo>,
    max_kb: usize,
    max_rows: usize,
    min_rows: usize,
    error: Option<String>,
}

fn render_form(
    user: &User,
    csrf: &CsrfToken,
    status: StatusCode,
    error: Option<String>,
) -> Result<Response, AppError> {
    let page = FormTemplate {
        title: "Pattern scanner",
        nav: Nav::new(Some(user), csrf),
        csrf_token: csrf.as_str().to_owned(),
        samples: samples::SAMPLES
            .iter()
            .map(|s| SampleOption {
                slug: s.slug,
                name: s.name,
            })
            .collect(),
        kinds: PatternKind::ALL
            .iter()
            .map(|k| KindInfo {
                name: k.name(),
                rule: k.rule(),
            })
            .collect(),
        max_kb: MAX_CSV_BYTES / 1024,
        max_rows: MAX_ROWS,
        min_rows: patterns::candle::MIN_CANDLES,
        error,
    };
    Ok((status, Html(page.render()?)).into_response())
}

pub async fn form(RequireUser(user): RequireUser, csrf: CsrfToken) -> Result<Response, AppError> {
    render_form(&user, &csrf, StatusCode::OK, None)
}

/// What the scanner form sent.
#[derive(Default)]
struct ScanForm {
    csrf_token: String,
    sample: String,
    file_name: String,
    bytes: Vec<u8>,
}

enum FormFailure {
    TooLarge,
    Malformed,
}

impl From<MultipartError> for FormFailure {
    fn from(err: MultipartError) -> Self {
        if err.status() == StatusCode::PAYLOAD_TOO_LARGE {
            FormFailure::TooLarge
        } else {
            tracing::info!(error = %err, "malformed scanner form");
            FormFailure::Malformed
        }
    }
}

async fn read_form(multipart: &mut Multipart) -> Result<ScanForm, FormFailure> {
    let mut form = ScanForm::default();
    while let Some(mut field) = multipart.next_field().await? {
        match field.name() {
            Some("csrf_token") => form.csrf_token = field.text().await?,
            Some("sample") => {
                let text = field.text().await?;
                form.sample = text.chars().take(64).collect();
            }
            Some(FILE_FIELD) => {
                form.file_name = field.file_name().unwrap_or_default().to_owned();
                while let Some(chunk) = field.chunk().await? {
                    if form.bytes.len() + chunk.len() > MAX_CSV_BYTES {
                        return Err(FormFailure::TooLarge);
                    }
                    form.bytes.extend_from_slice(&chunk);
                }
            }
            _ => {}
        }
    }
    Ok(form)
}

struct PointRow {
    label: &'static str,
    candle: usize,
    time: String,
    price: String,
}

struct LineRow {
    label: &'static str,
    from: String,
    to: String,
}

struct CriterionRow {
    name: &'static str,
    weight: u32,
    points: String,
    percent: u32,
    detail: String,
}

struct PatternView {
    number: usize,
    name: &'static str,
    rule: &'static str,
    confirmed: bool,
    status: &'static str,
    bias: &'static str,
    score: u8,
    quality: &'static str,
    first_candle: usize,
    last_candle: usize,
    first_time: String,
    last_time: String,
    points: Vec<PointRow>,
    lines: Vec<LineRow>,
    breakout: Option<PointRow>,
    criteria: Vec<CriterionRow>,
    chart: CandleChart,
}

fn pattern_view(
    number: usize,
    p: &DetectedPattern,
    candles: &[Candle],
    times: &[String],
) -> PatternView {
    let row = |label, index: usize, price: f64| PointRow {
        label,
        candle: index + 1,
        time: times[index].clone(),
        price: fmt_price(price),
    };
    PatternView {
        number,
        name: p.kind.name(),
        rule: p.kind.rule(),
        confirmed: p.status == Status::Confirmed,
        status: p.status.label(),
        bias: match p.bias {
            Bias::Bullish => "Traditionally read as bullish",
            Bias::Bearish => "Traditionally read as bearish",
            Bias::Neutral => "Direction undecided until a breakout",
        },
        score: p.score,
        quality: p.quality(),
        first_candle: p.start_index + 1,
        last_candle: p.end_index + 1,
        first_time: times[p.start_index].clone(),
        last_time: times[p.end_index].clone(),
        points: p
            .points
            .iter()
            .map(|k| row(k.label, k.index, k.price))
            .collect(),
        lines: p
            .lines
            .iter()
            .map(|l| LineRow {
                label: l.label,
                from: format!(
                    "{} at candle {}",
                    fmt_price(l.start_price),
                    l.start_index + 1
                ),
                to: format!("{} at candle {}", fmt_price(l.end_price), l.end_index + 1),
            })
            .collect(),
        breakout: p.breakout.map(|b| row(b.label, b.index, b.price)),
        criteria: p
            .criteria
            .iter()
            .map(|c| CriterionRow {
                name: c.name,
                weight: c.weight,
                points: format!("{:.1}", c.points()),
                percent: (c.value * 100.0).round() as u32,
                detail: c.detail.clone(),
            })
            .collect(),
        chart: candle_chart::pattern_detail(candles, p, number, &fmt_price),
    }
}

#[derive(Template)]
#[template(path = "patterns/result.html")]
struct ResultTemplate {
    title: &'static str,
    nav: Nav,
    source: String,
    candle_count: usize,
    first_time: String,
    last_time: String,
    swing_count: usize,
    confirmed_count: usize,
    developing_count: usize,
    overview: CandleChart,
    patterns: Vec<PatternView>,
}

/// Runs the engine on an uploaded file or a chosen sample.
pub async fn scan(
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
    mut multipart: Multipart,
) -> Result<Response, AppError> {
    let form = match read_form(&mut multipart).await {
        Ok(form) => form,
        Err(FormFailure::TooLarge) => {
            return render_form(
                &user,
                &csrf,
                StatusCode::PAYLOAD_TOO_LARGE,
                Some(candle_csv::CsvError::TooLarge.to_string()),
            );
        }
        Err(FormFailure::Malformed) => {
            return render_form(
                &user,
                &csrf,
                StatusCode::BAD_REQUEST,
                Some("The form could not be read. Please try again.".into()),
            );
        }
    };
    csrf.verify(&form.csrf_token)?;

    let invalid = |message: String| {
        render_form(
            &user,
            &csrf,
            StatusCode::UNPROCESSABLE_ENTITY,
            Some(message),
        )
    };
    let (source, times, candles) = if !form.bytes.is_empty() {
        match candle_csv::parse(&form.bytes) {
            Ok(series) => (
                upload::display_name(&form.file_name),
                series.times,
                series.candles,
            ),
            Err(err) => return invalid(err.to_string()),
        }
    } else if !form.sample.is_empty() {
        match samples::find(&form.sample) {
            Some(sample) => (
                format!("Sample: {}", sample.name),
                sample.times(),
                sample.candles(),
            ),
            None => return invalid("Choose one of the listed samples.".into()),
        }
    } else {
        return invalid("Choose a CSV file or one of the samples.".into());
    };

    // Detection is pure CPU work; keep it off the async worker threads.
    let (analysis, candles) = tokio::task::spawn_blocking(move || {
        let analysis = patterns::detect(&candles);
        (analysis, candles)
    })
    .await
    .map_err(|err| AppError::Internal(format!("pattern detection task failed: {err}")))?;
    let analysis = match analysis {
        Ok(analysis) => analysis,
        Err(err) => return invalid(format!("The candles could not be analysed: {err}.")),
    };
    tracing::info!(
        user_id = user.id,
        candles = candles.len(),
        patterns = analysis.patterns.len(),
        "pattern scan"
    );

    let confirmed_count = analysis
        .patterns
        .iter()
        .filter(|p| p.status == Status::Confirmed)
        .count();
    let page = ResultTemplate {
        title: "Pattern scan results",
        nav: Nav::new(Some(&user), &csrf),
        source,
        candle_count: candles.len(),
        first_time: times[0].clone(),
        last_time: times[times.len() - 1].clone(),
        swing_count: analysis.swings.len(),
        confirmed_count,
        developing_count: analysis.patterns.len() - confirmed_count,
        overview: candle_chart::overview(&candles, &analysis.patterns, &fmt_price),
        patterns: analysis
            .patterns
            .iter()
            .enumerate()
            .map(|(i, p)| pattern_view(i + 1, p, &candles, &times))
            .collect(),
    };
    Ok(Html(page.render()?).into_response())
}

/// Downloads a built-in sample as CSV, e.g. `/patterns/samples/double-top.csv`.
pub async fn sample_csv(
    RequireUser(_user): RequireUser,
    Path(file): Path<String>,
) -> Result<Response, AppError> {
    let sample = file
        .strip_suffix(".csv")
        .and_then(samples::find)
        .ok_or(AppError::NotFound)?;
    let body = candle_csv::to_csv(&sample.times(), &sample.candles());
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}.csv\"", sample.slug),
            ),
        ],
        body,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_keep_meaningful_digits() {
        assert_eq!(fmt_price(42150.456), "42150.46");
        assert_eq!(fmt_price(1.5), "1.50");
        assert_eq!(fmt_price(0.123456), "0.1235");
        assert_eq!(fmt_price(0.00001234), "0.00001234");
    }
}
