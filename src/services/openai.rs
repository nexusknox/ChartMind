//! Client for the OpenAI Chat Completions API, used to analyse chart
//! screenshots with a vision-capable model.
//!
//! All calls happen on the server; the API key never reaches the browser
//! and is never logged. Failures are mapped to [`AiError`], whose
//! [`AiError::user_message`] is safe to show on a page.

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use reqwest::StatusCode;
use reqwest::header::RETRY_AFTER;
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

use crate::config::{Config, Secret};
use crate::models::conversation::ChatMessage;
use crate::services::analysis::{self, ChartAnalysis};
use crate::services::conversation;

/// Vision requests with a large image can take a while.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Enough room for a full structured analysis.
const MAX_COMPLETION_TOKENS: u32 = 4000;
/// Room for a conversational answer (the prompt asks for ~250 words).
const MAX_ANSWER_TOKENS: u32 = 1500;
/// Rate-limited or temporarily failing requests are retried once.
const MAX_ATTEMPTS: u32 = 2;
const DEFAULT_RETRY_DELAY: Duration = Duration::from_secs(2);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum AiError {
    #[error("OPENAI_API_KEY is not configured")]
    NotConfigured,
    #[error("OpenAI rejected the API key")]
    Unauthorized,
    #[error("OpenAI quota exhausted")]
    QuotaExceeded,
    #[error("OpenAI rate limit reached")]
    RateLimited,
    #[error("OpenAI rejected the request (status {0})")]
    BadRequest(u16),
    #[error("OpenAI unavailable (status {0})")]
    Unavailable(u16),
    #[error("request to OpenAI timed out")]
    Timeout,
    #[error("could not reach OpenAI: {0}")]
    Network(String),
    #[error("the model declined to analyse the image")]
    Refused,
    #[error("the model reply was cut off")]
    Truncated,
    #[error("invalid reply from OpenAI: {0}")]
    InvalidReply(String),
}

impl AiError {
    /// A message for the user. It never contains the API key or raw
    /// responses.
    pub fn user_message(&self) -> &'static str {
        match self {
            AiError::NotConfigured => {
                "AI analysis is not available because no OpenAI API key is configured."
            }
            AiError::Unauthorized => {
                "The OpenAI API key was rejected. Check OPENAI_API_KEY in the server configuration."
            }
            AiError::QuotaExceeded => {
                "The OpenAI account has run out of credit or quota. Check its billing settings."
            }
            AiError::RateLimited => "OpenAI is receiving too many requests. Try again in a minute.",
            AiError::BadRequest(_) => {
                "OpenAI could not process this image. Try a clearer PNG or JPEG screenshot."
            }
            AiError::Unavailable(_) | AiError::Network(_) => {
                "OpenAI could not be reached. Try again shortly."
            }
            AiError::Timeout => "The analysis took too long. Try again shortly.",
            AiError::Refused => "The AI model declined to analyse this image.",
            AiError::Truncated | AiError::InvalidReply(_) => {
                "The AI returned an incomplete analysis. Try again."
            }
        }
    }

    /// Like [`AiError::user_message`], worded for a follow-up question.
    pub fn question_message(&self) -> &'static str {
        match self {
            AiError::NotConfigured => {
                "Questions are not available because no OpenAI API key is configured."
            }
            AiError::BadRequest(_) => "OpenAI could not process this question. Try rephrasing it.",
            AiError::Timeout => "The answer took too long. Try again shortly.",
            AiError::Refused => "The AI model declined to answer this question.",
            AiError::Truncated | AiError::InvalidReply(_) => {
                "The AI returned an incomplete answer. Try asking again."
            }
            other => other.user_message(),
        }
    }
}

/// Everything needed to answer one follow-up question about a chart.
pub struct QuestionRequest<'a> {
    pub image: &'a [u8],
    pub content_type: &'a str,
    /// The stored, validated initial analysis as JSON.
    pub analysis_json: &'a str,
    /// Recent messages, oldest first (see [`conversation::recent_history`]).
    pub history: &'a [ChatMessage],
    /// How many older messages were left out of `history`.
    pub omitted: usize,
    pub question: &'a str,
}

fn data_url(image: &[u8], content_type: &str) -> String {
    format!("data:{content_type};base64,{}", BASE64.encode(image))
}

/// Talks to OpenAI. Cheap to clone (`reqwest::Client` is reference
/// counted).
#[derive(Clone)]
pub struct OpenAiClient {
    http: reqwest::Client,
    endpoint: Url,
    api_key: Option<Secret>,
    model: String,
}

#[derive(Deserialize)]
struct ChatResponse {
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    message: Message,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct Message {
    content: Option<String>,
    refusal: Option<String>,
}

#[derive(Deserialize)]
struct ErrorBody {
    error: ErrorDetail,
}

#[derive(Deserialize)]
struct ErrorDetail {
    code: Option<String>,
}

impl OpenAiClient {
    pub fn new(config: &Config) -> Result<Self, reqwest::Error> {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .connect_timeout(CONNECT_TIMEOUT)
            .build()?;
        let base = config.openai_base_url.as_str().trim_end_matches('/');
        let endpoint = Url::parse(&format!("{base}/chat/completions"))
            .expect("a valid base URL plus a path is a valid URL");
        Ok(OpenAiClient {
            http,
            endpoint,
            api_key: config.openai_api_key.clone(),
            model: config.openai_model.clone(),
        })
    }

    pub fn is_configured(&self) -> bool {
        self.api_key.is_some()
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    /// Sends a chart image to the vision model and returns the validated
    /// analysis.
    pub async fn analyze_chart(
        &self,
        image: &[u8],
        content_type: &str,
    ) -> Result<ChartAnalysis, AiError> {
        let body = self.analysis_request(image, content_type);
        let content = self.complete(&body).await?;
        analysis::parse_and_validate(&content).map_err(|err| AiError::InvalidReply(err.to_string()))
    }

    /// Answers a follow-up question about a chart, using the image, the
    /// initial analysis and the recent conversation. Returns plain text.
    pub async fn answer_question(&self, request: &QuestionRequest<'_>) -> Result<String, AiError> {
        let messages = conversation::request_messages(
            &data_url(request.image, request.content_type),
            request.analysis_json,
            request.history,
            request.omitted,
            request.question,
        );
        let body = json!({
            "model": self.model,
            "max_completion_tokens": MAX_ANSWER_TOKENS,
            "messages": messages,
        });
        let answer = self.complete(&body).await?;
        let answer = answer.trim();
        if answer.is_empty() {
            return Err(AiError::InvalidReply("empty answer".into()));
        }
        if answer.chars().count() > conversation::MAX_ANSWER_CHARS {
            return Err(AiError::InvalidReply("answer too long".into()));
        }
        Ok(answer.to_owned())
    }

    /// Sends a request (retrying once when that can help) and returns the
    /// text of the first choice.
    async fn complete(&self, body: &Value) -> Result<String, AiError> {
        let key = self.api_key.as_ref().ok_or(AiError::NotConfigured)?;

        let mut attempt = 1;
        let response = loop {
            match self.send(key, body).await {
                Ok(response) => break response,
                Err((err, Some(delay))) if attempt < MAX_ATTEMPTS => {
                    tracing::warn!(error = %err, ?delay, "retrying OpenAI request");
                    tokio::time::sleep(delay).await;
                    attempt += 1;
                }
                Err((err, _)) => return Err(err),
            }
        };

        let choice = response
            .choices
            .into_iter()
            .next()
            .ok_or_else(|| AiError::InvalidReply("no choices".into()))?;
        if choice.message.refusal.is_some() {
            return Err(AiError::Refused);
        }
        if choice.finish_reason.as_deref() == Some("length") {
            return Err(AiError::Truncated);
        }
        choice
            .message
            .content
            .ok_or_else(|| AiError::InvalidReply("empty content".into()))
    }

    fn analysis_request(&self, image: &[u8], content_type: &str) -> Value {
        let data_url = data_url(image, content_type);
        json!({
            "model": self.model,
            "max_completion_tokens": MAX_COMPLETION_TOKENS,
            "messages": [
                { "role": "system", "content": analysis::system_prompt() },
                { "role": "user", "content": [
                    { "type": "text", "text": analysis::USER_PROMPT },
                    // "high" detail keeps axis labels and small candles legible.
                    { "type": "image_url", "image_url": { "url": data_url, "detail": "high" } }
                ]}
            ],
            "response_format": {
                "type": "json_schema",
                "json_schema": {
                    "name": "chart_analysis",
                    "strict": true,
                    "schema": analysis::json_schema()
                }
            }
        })
    }

    /// One HTTP attempt. On failure, also returns how long to wait before
    /// retrying, or `None` when retrying cannot help.
    async fn send(
        &self,
        key: &Secret,
        body: &Value,
    ) -> Result<ChatResponse, (AiError, Option<Duration>)> {
        let response = self
            .http
            .post(self.endpoint.clone())
            .bearer_auth(key.expose())
            .json(body)
            .send()
            .await
            .map_err(|err| {
                if err.is_timeout() {
                    (AiError::Timeout, None)
                } else {
                    // `without_url` keeps the error text free of request details.
                    let err = err.without_url();
                    (AiError::Network(err.to_string()), Some(DEFAULT_RETRY_DELAY))
                }
            })?;

        let status = response.status();
        if status.is_success() {
            return response.json::<ChatResponse>().await.map_err(|err| {
                if err.is_timeout() {
                    (AiError::Timeout, None)
                } else {
                    (AiError::InvalidReply(err.without_url().to_string()), None)
                }
            });
        }

        let retry_after = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(|secs| Duration::from_secs(secs).min(MAX_RETRY_DELAY));
        // Only the error code is read; OpenAI's messages can echo part of
        // the key, so they are neither logged nor shown.
        let code = response
            .json::<ErrorBody>()
            .await
            .ok()
            .and_then(|b| b.error.code);
        tracing::warn!(status = status.as_u16(), code = ?code, "OpenAI request failed");

        let retry = retry_after.unwrap_or(DEFAULT_RETRY_DELAY);
        Err(match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => (AiError::Unauthorized, None),
            StatusCode::TOO_MANY_REQUESTS if code.as_deref() == Some("insufficient_quota") => {
                (AiError::QuotaExceeded, None)
            }
            StatusCode::TOO_MANY_REQUESTS => (AiError::RateLimited, Some(retry)),
            s if s.is_server_error() => (AiError::Unavailable(s.as_u16()), Some(retry)),
            s => (AiError::BadRequest(s.as_u16()), None),
        })
    }
}
