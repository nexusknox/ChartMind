//! Chart uploads and AI analysis through the full router. OpenAI is
//! replaced by a small local server, so no real API calls are made.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use chartmind::config::Config;
use chartmind::{AppState, db, routes};
use serde_json::{Value, json};
use sqlx::SqlitePool;
use tower::ServiceExt;

const PASSWORD: &str = "correct horse battery";
const API_KEY: &str = "sk-test-secret-key";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR fake png body";
const BOUNDARY: &str = "chartmind-test-boundary";

// ---------------------------------------------------------------------------
// Fake OpenAI server

/// A canned reply: status, JSON body and optional Retry-After header.
type Reply = (u16, Value, Option<&'static str>);

#[derive(Clone, Default)]
struct MockOpenAi {
    /// Replies to send, in order: status, JSON body, Retry-After header.
    replies: Arc<Mutex<VecDeque<Reply>>>,
    /// Every request received: Authorization header and JSON body.
    requests: Arc<Mutex<Vec<(String, Value)>>>,
}

impl MockOpenAi {
    fn reply(&self, status: u16, body: Value, retry_after: Option<&'static str>) {
        self.replies
            .lock()
            .unwrap()
            .push_back((status, body, retry_after));
    }

    fn reply_analysis(&self, analysis: Value) {
        self.reply(200, completion(&analysis.to_string()), None);
    }

    fn requests(&self) -> Vec<(String, Value)> {
        self.requests.lock().unwrap().clone()
    }

    async fn start(&self) -> String {
        async fn handle(
            State(mock): State<MockOpenAi>,
            headers: HeaderMap,
            Json(body): Json<Value>,
        ) -> axum::response::Response {
            let auth = headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned();
            mock.requests.lock().unwrap().push((auth, body));
            let next = mock.replies.lock().unwrap().pop_front();
            let (status, body, retry_after) =
                next.unwrap_or((500, json!({"error": {"code": null}}), Some("0")));
            let mut response = (StatusCode::from_u16(status).unwrap(), Json(body)).into_response();
            if let Some(secs) = retry_after {
                response
                    .headers_mut()
                    .insert(header::RETRY_AFTER, secs.parse().unwrap());
            }
            response
        }

        let app = Router::new()
            .route("/v1/chat/completions", post(handle))
            .with_state(self.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}/v1")
    }
}

fn completion(content: &str) -> Value {
    json!({
        "id": "chatcmpl-test",
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": content, "refusal": null },
            "finish_reason": "stop"
        }]
    })
}

fn analysis_reply() -> Value {
    let finding = json!({
        "label": "Bullish break of structure",
        "status": "confirmed",
        "confidence": "high",
        "location": "right third of the chart",
        "price_label": "64,250",
        "visible_evidence": "A candle closes above the previous swing high.",
        "interpretation": "The uptrend continued."
    });
    let seq = |present: &str| {
        json!({
            "present": present, "confidence": "medium",
            "visible_evidence": "Swing points step upward.",
            "interpretation": "Consistent with an uptrend."
        })
    };
    json!({
        "is_chart": true,
        "image_quality": { "readability": "clear", "notes": "" },
        "summary": "An uptrend with a recent bullish break of structure.",
        "market_direction": {
            "direction": "bullish", "confidence": "medium",
            "visible_evidence": "Rising swing highs and lows.",
            "interpretation": "Buyers have been in control."
        },
        "market_structure": {
            "description": "Bullish structure.", "confidence": "medium",
            "visible_evidence": "Higher swing points.", "interpretation": "Uptrend."
        },
        "higher_highs_higher_lows": seq("yes"),
        "lower_highs_lower_lows": seq("no"),
        "break_of_structure": [finding],
        "change_of_character": [],
        "support_resistance": [],
        "swing_points": [],
        "liquidity_areas": [],
        "chart_patterns": [],
        "uncertainties": ["The time frame is not visible."]
    })
}

// ---------------------------------------------------------------------------
// Test client

struct Response {
    status: StatusCode,
    location: Option<String>,
    content_type: Option<String>,
    bytes: Vec<u8>,
    body: String,
}

struct Client {
    app: Router,
    db: SqlitePool,
    dir: PathBuf,
    cookies: BTreeMap<String, String>,
}

impl Client {
    /// A fresh app. `openai_url` of `None` means no API key is configured.
    async fn new(name: &str, openai_url: Option<String>) -> Self {
        let dir =
            std::env::temp_dir().join(format!("chartmind-charts-{}-{name}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&dir).await;
        let database_url = format!("sqlite://{}", dir.join("test.db").display());
        let upload_dir = dir.join("uploads").display().to_string();
        let config = Config::from_lookup(|key| match key {
            "APP_HOST" => Some("127.0.0.1".into()),
            "APP_PORT" => Some("3000".into()),
            "DATABASE_URL" => Some(database_url.clone()),
            "UPLOAD_DIR" => Some(upload_dir.clone()),
            "MAX_UPLOAD_SIZE_MB" => Some("1".into()),
            "OPENAI_API_KEY" => openai_url.as_ref().map(|_| API_KEY.into()),
            "OPENAI_BASE_URL" => openai_url.clone(),
            _ => None,
        })
        .unwrap();
        let db = db::connect(&config.database_url).await.unwrap();
        let state = AppState::new(db.clone(), config).unwrap();
        let static_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("static");
        Client {
            app: routes::router(state, &static_dir),
            db,
            dir,
            cookies: BTreeMap::new(),
        }
    }

    /// A second browser (no cookies) using the same app and database.
    fn other_browser(&self) -> Client {
        Client {
            app: self.app.clone(),
            db: self.db.clone(),
            dir: self.dir.clone(),
            cookies: BTreeMap::new(),
        }
    }

    async fn send(&mut self, mut request: Request<Body>) -> Response {
        if !self.cookies.is_empty() {
            let cookie = self
                .cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; ");
            request
                .headers_mut()
                .insert(header::COOKIE, cookie.parse().unwrap());
        }
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let header_value = |name| {
            response
                .headers()
                .get(name)
                .map(|v: &header::HeaderValue| v.to_str().unwrap().to_owned())
        };
        let location = header_value(header::LOCATION);
        let content_type = header_value(header::CONTENT_TYPE);
        for cookie in response.headers().get_all(header::SET_COOKIE) {
            let cookie = cookie.to_str().unwrap();
            let (name, value) = cookie.split(';').next().unwrap().split_once('=').unwrap();
            self.cookies.insert(name.to_owned(), value.to_owned());
        }
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        Response {
            status,
            location,
            content_type,
            body: String::from_utf8_lossy(&bytes).into_owned(),
            bytes,
        }
    }

    async fn get(&mut self, uri: &str) -> Response {
        self.send(Request::get(uri).body(Body::empty()).unwrap())
            .await
    }

    async fn post_form(&mut self, uri: &str, body: String) -> Response {
        self.send(
            Request::post(uri)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
    }

    async fn csrf(&mut self, uri: &str) -> String {
        let page = self.get(uri).await;
        let marker = r#"name="csrf_token" value=""#;
        let start = page.body.find(marker).expect("page has a CSRF field") + marker.len();
        page.body[start..start + 64].to_owned()
    }

    async fn register(&mut self, email: &str) {
        let token = self.csrf("/register").await;
        let body = format!(
            "email={}&password={pw}&password_confirm={pw}&csrf_token={token}",
            email.replace('@', "%40"),
            pw = PASSWORD.replace(' ', "+"),
        );
        let res = self.post_form("/register", body).await;
        assert_eq!(res.status, StatusCode::SEE_OTHER, "{}", res.body);
    }

    async fn upload_with_token(&mut self, token: &str, file_name: &str, bytes: &[u8]) -> Response {
        let mut body = Vec::new();
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"csrf_token\"\r\n\r\n{token}\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"chart\"; filename=\"{file_name}\"\r\nContent-Type: image/png\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
        self.send(
            Request::post("/charts")
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={BOUNDARY}"),
                )
                .body(Body::from(body))
                .unwrap(),
        )
        .await
    }

    async fn upload(&mut self, file_name: &str, bytes: &[u8]) -> Response {
        let token = self.csrf("/charts/new").await;
        self.upload_with_token(&token, file_name, bytes).await
    }

    async fn analyze(&mut self, chart_id: i64) -> Response {
        let token = self.csrf(&format!("/charts/{chart_id}")).await;
        self.post_form(
            &format!("/charts/{chart_id}/analyze"),
            format!("csrf_token={token}"),
        )
        .await
    }

    async fn chart_count(&self) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM charts")
            .fetch_one(&self.db)
            .await
            .unwrap()
    }

    async fn stored_files(&self) -> Vec<String> {
        let mut names = Vec::new();
        if let Ok(mut entries) = tokio::fs::read_dir(self.dir.join("uploads")).await {
            while let Some(entry) = entries.next_entry().await.unwrap() {
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        names
    }

    async fn cleanup(self) {
        self.db.close().await;
        let _ = tokio::fs::remove_dir_all(self.dir).await;
    }
}

// ---------------------------------------------------------------------------
// Tests

#[tokio::test]
async fn chart_pages_require_login() {
    let mut client = Client::new("login", None).await;
    for uri in ["/charts", "/charts/new", "/charts/1", "/charts/1/image"] {
        let res = client.get(uri).await;
        assert_eq!(res.status, StatusCode::SEE_OTHER, "{uri}");
        assert_eq!(res.location.as_deref(), Some("/login"), "{uri}");
    }
    client.cleanup().await;
}

#[tokio::test]
async fn upload_is_analysed_stored_and_displayed() {
    let mock = MockOpenAi::default();
    let url = mock.start().await;
    mock.reply_analysis(analysis_reply());
    let mut client = Client::new("flow", Some(url)).await;
    client.register("owner@example.com").await;

    let res = client.upload("btc 1h.png", PNG).await;
    assert_eq!(res.status, StatusCode::SEE_OTHER, "{}", res.body);
    assert_eq!(res.location.as_deref(), Some("/charts/1"));

    // The request sent to OpenAI.
    let requests = mock.requests();
    assert_eq!(requests.len(), 1);
    let (auth, body) = &requests[0];
    assert_eq!(auth, &format!("Bearer {API_KEY}"));
    assert_eq!(body["model"], "gpt-4.1-mini");
    assert_eq!(body["response_format"]["json_schema"]["strict"], true);
    let image_url = body["messages"][1]["content"][1]["image_url"]["url"]
        .as_str()
        .unwrap();
    assert!(image_url.starts_with("data:image/png;base64,"));

    // Stored under a generated name, not the uploaded one.
    let files = client.stored_files().await;
    assert_eq!(files.len(), 1);
    assert!(
        files[0].ends_with(".png") && files[0].len() == 68,
        "{files:?}"
    );

    let page = client.get("/charts/1").await;
    assert_eq!(page.status, StatusCode::OK);
    for text in [
        "btc 1h.png",
        "Bullish",
        "An uptrend with a recent bullish break of structure.",
        "A candle closes above the previous swing high.",
        "Confirmed on chart",
        "Price shown on chart: 64,250",
        "The time frame is not visible.",
        "No change of character identified.",
    ] {
        assert!(page.body.contains(text), "page lacks {text:?}");
    }
    assert!(!page.body.contains(API_KEY));

    let image = client.get("/charts/1/image").await;
    assert_eq!(image.status, StatusCode::OK);
    assert_eq!(image.content_type.as_deref(), Some("image/png"));
    assert_eq!(image.bytes, PNG);

    let list = client.get("/charts").await;
    assert!(list.body.contains("btc 1h.png") && list.body.contains("Analysed"));

    client.cleanup().await;
}

#[tokio::test]
async fn users_cannot_see_each_others_charts() {
    let mock = MockOpenAi::default();
    let url = mock.start().await;
    mock.reply_analysis(analysis_reply());
    let mut owner = Client::new("owner", Some(url)).await;
    owner.register("owner@example.com").await;
    assert_eq!(
        owner.upload("mine.png", PNG).await.status,
        StatusCode::SEE_OTHER
    );

    let mut other = owner.other_browser();
    other.register("other@example.com").await;
    assert_eq!(other.get("/charts/1").await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        other.get("/charts/1/image").await.status,
        StatusCode::NOT_FOUND
    );
    let token = other.csrf("/charts/new").await;
    let res = other
        .post_form("/charts/1/analyze", format!("csrf_token={token}"))
        .await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
    let list = other.get("/charts").await;
    assert!(!list.body.contains("mine.png"));
    assert_eq!(other.get("/charts/abc").await.status, StatusCode::NOT_FOUND);

    owner.cleanup().await;
}

#[tokio::test]
async fn rejects_invalid_uploads_without_storing_them() {
    let mock = MockOpenAi::default();
    let url = mock.start().await;
    let mut client = Client::new("invalid", Some(url)).await;
    client.register("owner@example.com").await;

    let res = client
        .upload("chart.png", b"<html>not an image</html>")
        .await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(res.body.contains("Only PNG, JPEG and WebP"));

    let res = client.upload("chart.gif", PNG).await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);

    let res = client.upload("chart.png", b"").await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);

    let mut big = PNG.to_vec();
    big.resize(1024 * 1024 + 1, 0);
    let res = client.upload("big.png", &big).await;
    assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(res.body.contains("maximum size is 1 MB"));

    let res = client
        .upload_with_token(&"0".repeat(64), "chart.png", PNG)
        .await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);

    assert_eq!(client.chart_count().await, 0);
    assert!(client.stored_files().await.is_empty());
    assert!(mock.requests().is_empty());
    client.cleanup().await;
}

#[tokio::test]
async fn failed_analysis_is_shown_and_can_be_retried() {
    let mock = MockOpenAi::default();
    let url = mock.start().await;
    // Both attempts (first try and one retry) fail.
    mock.reply(503, json!({"error": {"code": null}}), Some("0"));
    mock.reply(503, json!({"error": {"code": null}}), Some("0"));
    let mut client = Client::new("retry", Some(url)).await;
    client.register("owner@example.com").await;

    assert_eq!(
        client.upload("c.png", PNG).await.status,
        StatusCode::SEE_OTHER
    );
    assert_eq!(mock.requests().len(), 2);
    let page = client.get("/charts/1").await;
    assert!(
        page.body
            .contains("The analysis failed: OpenAI could not be reached")
    );
    assert!(page.body.contains("Try again"));

    mock.reply_analysis(analysis_reply());
    let res = client.analyze(1).await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    let page = client.get("/charts/1").await;
    assert!(page.body.contains("Bullish break of structure"));
    assert!(!page.body.contains("The analysis failed"));

    // A completed analysis is not re-run.
    client.analyze(1).await;
    assert_eq!(mock.requests().len(), 3);
    client.cleanup().await;
}

#[tokio::test]
async fn rate_limits_are_retried_but_quota_errors_are_not() {
    let mock = MockOpenAi::default();
    let url = mock.start().await;
    mock.reply(
        429,
        json!({"error": {"code": "rate_limit_exceeded"}}),
        Some("0"),
    );
    mock.reply_analysis(analysis_reply());
    let mut client = Client::new("ratelimit", Some(url)).await;
    client.register("owner@example.com").await;

    client.upload("a.png", PNG).await;
    assert_eq!(mock.requests().len(), 2);
    assert!(client.get("/charts/1").await.body.contains("Bullish break"));

    mock.reply(
        429,
        json!({"error": {"code": "insufficient_quota"}}),
        Some("0"),
    );
    client.upload("b.png", PNG).await;
    assert_eq!(mock.requests().len(), 3, "quota errors are not retried");
    let page = client.get("/charts/2").await;
    assert!(page.body.contains("run out of credit"), "{}", page.body);
    client.cleanup().await;
}

#[tokio::test]
async fn invalid_ai_replies_are_not_saved() {
    let mock = MockOpenAi::default();
    let url = mock.start().await;
    let mut extra = analysis_reply();
    extra["trade_signal"] = json!("buy");
    mock.reply_analysis(extra);
    mock.reply(200, completion("I think it goes up"), None);
    let mut client = Client::new("badreply", Some(url)).await;
    client.register("owner@example.com").await;

    client.upload("a.png", PNG).await;
    client.upload("b.png", PNG).await;
    for id in [1, 2] {
        let page = client.get(&format!("/charts/{id}")).await;
        assert!(page.body.contains("incomplete analysis"), "{}", page.body);
    }
    let saved: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM chart_analyses WHERE result_json IS NOT NULL")
            .fetch_one(&client.db)
            .await
            .unwrap();
    assert_eq!(saved, 0);
    client.cleanup().await;
}

#[tokio::test]
async fn ai_text_is_html_escaped() {
    let mock = MockOpenAi::default();
    let url = mock.start().await;
    let mut reply = analysis_reply();
    reply["summary"] = json!("<script>alert(1)</script>");
    mock.reply_analysis(reply);
    let mut client = Client::new("escape", Some(url)).await;
    client.register("owner@example.com").await;

    client.upload("<b>x</b>.png", PNG).await;
    let page = client.get("/charts/1").await;
    assert!(!page.body.contains("<script>alert(1)</script>"));
    assert!(!page.body.contains("<b>x</b>"));
    // The text is still shown, just escaped.
    assert!(page.body.contains("alert(1)"));
    client.cleanup().await;
}

#[tokio::test]
async fn uploads_work_without_an_api_key() {
    let mut client = Client::new("nokey", None).await;
    client.register("owner@example.com").await;

    let form = client.get("/charts/new").await;
    assert!(form.body.contains("no OpenAI API key is configured"));

    let res = client.upload("a.png", PNG).await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    let page = client.get("/charts/1").await;
    assert!(page.body.contains("has not been analysed yet"));
    assert!(page.body.contains("no OpenAI API key is configured"));
    assert!(!page.body.contains("Analyse chart"));
    client.cleanup().await;
}

// ---------------------------------------------------------------------------
// Follow-up conversation

impl Client {
    async fn ask_with_token(&mut self, chart_id: i64, token: &str, question: &str) -> Response {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("csrf_token", token)
            .append_pair("question", question)
            .finish();
        self.post_form(&format!("/charts/{chart_id}/messages"), body)
            .await
    }

    async fn ask(&mut self, chart_id: i64, question: &str) -> Response {
        let token = self.csrf(&format!("/charts/{chart_id}")).await;
        self.ask_with_token(chart_id, &token, question).await
    }

    async fn message_count(&self) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM chart_messages")
            .fetch_one(&self.db)
            .await
            .unwrap()
    }
}

/// A fresh app with one analysed chart (id 1) owned by owner@example.com.
async fn analysed_chart(name: &str) -> (MockOpenAi, Client) {
    let mock = MockOpenAi::default();
    let url = mock.start().await;
    mock.reply_analysis(analysis_reply());
    let mut client = Client::new(name, Some(url)).await;
    client.register("owner@example.com").await;
    assert_eq!(
        client.upload("chart.png", PNG).await.status,
        StatusCode::SEE_OTHER
    );
    (mock, client)
}

#[tokio::test]
async fn follow_up_questions_use_the_chart_and_are_saved() {
    let (mock, mut client) = analysed_chart("chat").await;

    let page = client.get("/charts/1").await;
    assert!(page.body.contains("Ask about this chart"));
    assert!(page.body.contains("Could this be a double top instead?"));

    mock.reply(
        200,
        completion("The swing highs step up:\n- first\n- second"),
        None,
    );
    let res = client.ask(1, "Why is this bullish?").await;
    assert_eq!(res.status, StatusCode::SEE_OTHER, "{}", res.body);
    assert_eq!(res.location.as_deref(), Some("/charts/1#conversation-end"));

    // The question was sent with the image, the initial analysis and the
    // tutor instructions, as plain text (no structured output).
    let requests = mock.requests();
    assert_eq!(requests.len(), 2);
    let (auth, body) = &requests[1];
    assert_eq!(auth, &format!("Bearer {API_KEY}"));
    assert!(body.get("response_format").is_none());
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3);
    assert!(
        messages[0]["content"]
            .as_str()
            .unwrap()
            .contains("technical analysis tutor")
    );
    let context = &messages[1]["content"];
    assert!(
        context[0]["text"]
            .as_str()
            .unwrap()
            .contains("An uptrend with a recent bullish break of structure.")
    );
    assert!(
        context[1]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
    assert_eq!(messages[2]["role"], "user");
    assert_eq!(messages[2]["content"], "Why is this bullish?");

    let page = client.get("/charts/1").await;
    assert!(page.body.contains("Why is this bullish?"));
    assert!(
        page.body
            .contains("The swing highs step up:\n- first\n- second")
    );
    let list = client.get("/charts").await;
    assert!(list.body.contains("1 question asked"), "{}", list.body);

    // The second question carries the first exchange as history.
    mock.reply(200, completion("Look at the right third."), None);
    let res = client.ask(1, "Where is the break of structure?").await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    let requests = mock.requests();
    let messages = requests[2].1["messages"].as_array().unwrap().clone();
    let roles: Vec<_> = messages.iter().map(|m| m["role"].clone()).collect();
    assert_eq!(roles, ["system", "user", "user", "assistant", "user"]);
    assert_eq!(
        messages[3]["content"],
        "The swing highs step up:\n- first\n- second"
    );
    assert_eq!(messages[4]["content"], "Where is the break of structure?");

    assert_eq!(client.message_count().await, 4);
    let list = client.get("/charts").await;
    assert!(list.body.contains("2 questions asked"));
    client.cleanup().await;
}

#[tokio::test]
async fn conversations_are_private_to_the_chart_owner() {
    let (mock, mut owner) = analysed_chart("chat-owner").await;
    mock.reply(200, completion("Private answer."), None);
    owner.ask(1, "Private question?").await;

    let mut other = owner.other_browser();
    other.register("other@example.com").await;
    let token = other.csrf("/charts/new").await;
    let res = other.ask_with_token(1, &token, "Let me in?").await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
    let page = other.get("/charts/1").await;
    assert_eq!(page.status, StatusCode::NOT_FOUND);
    assert!(!page.body.contains("Private answer."));

    assert_eq!(mock.requests().len(), 2, "no request for the other user");
    assert_eq!(owner.message_count().await, 2);
    owner.cleanup().await;
}

#[tokio::test]
async fn invalid_questions_are_rejected_before_calling_openai() {
    let (mock, mut client) = analysed_chart("chat-invalid").await;

    let res = client.ask(1, "   ").await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(res.body.contains("Type a question about the chart."));

    let res = client.ask(1, &"a".repeat(2001)).await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(res.body.contains("at most 2000 characters"));

    let res = client.ask_with_token(1, &"0".repeat(64), "Why?").await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);

    let token = client.csrf("/charts/1").await;
    let res = client.ask_with_token(2, &token, "Unknown chart?").await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);

    assert_eq!(mock.requests().len(), 1, "only the initial analysis");
    assert_eq!(client.message_count().await, 0);
    client.cleanup().await;
}

#[tokio::test]
async fn questions_need_an_analysed_chart_and_an_api_key() {
    // Analysis fails (both attempts), so there is nothing to discuss yet.
    let mock = MockOpenAi::default();
    let url = mock.start().await;
    mock.reply(400, json!({"error": {"code": null}}), None);
    let mut client = Client::new("chat-unanalysed", Some(url)).await;
    client.register("owner@example.com").await;
    client.upload("c.png", PNG).await;
    let page = client.get("/charts/1").await;
    assert!(page.body.contains("once the chart has been analysed"));
    let res = client.ask(1, "Why?").await;
    assert_eq!(res.status, StatusCode::CONFLICT);
    assert_eq!(mock.requests().len(), 1);
    client.cleanup().await;

    let mut client = Client::new("chat-nokey", None).await;
    client.register("owner@example.com").await;
    client.upload("c.png", PNG).await;
    let page = client.get("/charts/1").await;
    assert!(page.body.contains("Questions are unavailable"));
    let res = client.ask(1, "Why?").await;
    assert_eq!(res.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(client.message_count().await, 0);
    client.cleanup().await;
}

#[tokio::test]
async fn failed_answers_keep_the_question_and_store_nothing() {
    let (mock, mut client) = analysed_chart("chat-fail").await;
    mock.reply(400, json!({"error": {"code": "invalid_request"}}), None);

    let res = client.ask(1, "Is <this> a double top?").await;
    assert_eq!(res.status, StatusCode::BAD_GATEWAY);
    assert!(res.body.contains("could not process this question"));
    // The question is put back in the form, escaped.
    assert!(
        res.body.contains("Is &#60;this&#62; a double top?")
            || res.body.contains("Is &lt;this&gt; a double top?"),
        "{}",
        res.body
    );
    assert!(!res.body.contains(API_KEY));
    assert_eq!(client.message_count().await, 0);

    // A cut-off answer is not stored either.
    let mut truncated = completion("Partial");
    truncated["choices"][0]["finish_reason"] = json!("length");
    mock.reply(200, truncated, None);
    let res = client.ask(1, "Explain again?").await;
    assert_eq!(res.status, StatusCode::BAD_GATEWAY);
    assert!(res.body.contains("incomplete answer"));
    assert_eq!(client.message_count().await, 0);
    client.cleanup().await;
}

#[tokio::test]
async fn answers_are_html_escaped() {
    let (mock, mut client) = analysed_chart("chat-escape").await;
    mock.reply(200, completion("<script>alert(1)</script>"), None);
    client.ask(1, "<img src=x onerror=alert(2)>").await;

    let page = client.get("/charts/1").await;
    assert!(!page.body.contains("<script>alert(1)</script>"));
    assert!(!page.body.contains("<img src=x"));
    assert!(page.body.contains("alert(1)"));
    client.cleanup().await;
}

#[tokio::test]
async fn long_conversations_send_only_recent_history() {
    let (mock, mut client) = analysed_chart("chat-history").await;
    for i in 0..20 {
        chartmind::models::conversation::add_exchange(
            &client.db,
            1,
            1,
            &format!("question {i}"),
            &format!("answer {i}"),
        )
        .await
        .unwrap();
    }

    mock.reply(200, completion("Recent answer."), None);
    let res = client.ask(1, "And now?").await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);

    let requests = mock.requests();
    let messages = requests[1].1["messages"].as_array().unwrap().clone();
    // System, chart context, 12 recent messages, the new question.
    assert_eq!(messages.len(), 15);
    let context = messages[1]["content"][0]["text"].as_str().unwrap();
    assert!(context.contains("28 earlier messages"), "{context}");
    assert_eq!(messages[2]["content"], "question 14");
    assert_eq!(messages[13]["content"], "answer 19");
    assert_eq!(messages[14]["content"], "And now?");

    // Everything is still stored and shown.
    assert_eq!(client.message_count().await, 42);
    let page = client.get("/charts/1").await;
    assert!(page.body.contains("question 0") && page.body.contains("Recent answer."));
    client.cleanup().await;
}

// ---------------------------------------------------------------------------
// Annotations drawn on the chart

/// The markers JSON from the page's `data-annotations` attribute, with the
/// HTML escaping the template applied undone (as the browser would).
fn annotations(body: &str) -> Value {
    let start = body
        .find("data-annotations=\"")
        .expect("no annotations attribute")
        + "data-annotations=\"".len();
    let end = start + body[start..].find('"').unwrap();
    let decoded = body[start..end]
        .replace("&#34;", "\"")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&#60;", "<")
        .replace("&gt;", ">")
        .replace("&#62;", ">")
        .replace("&amp;", "&")
        .replace("&#38;", "&");
    serde_json::from_str(&decoded).unwrap()
}

/// An analysis reply with positions for the BOS level, a pattern box and
/// the HH/HL points.
fn annotated_reply() -> Value {
    let mut reply = analysis_reply();
    reply["break_of_structure"][0]["annotation"] =
        json!({ "shape": "level", "x1": 0.45, "y1": 0.32, "x2": 0.9, "y2": null });
    let mut pattern = reply["break_of_structure"][0].clone();
    pattern["label"] = json!("Bull flag");
    pattern["status"] = json!("possible");
    pattern["confidence"] = json!("medium");
    pattern["annotation"] = json!({ "shape": "box", "x1": 0.6, "y1": 0.2, "x2": 0.85, "y2": 0.45 });
    reply["chart_patterns"] = json!([pattern]);
    reply["higher_highs_higher_lows"]["points"] = json!([
        { "label": "HL", "x": 0.2, "y": 0.7 },
        { "label": "HH", "x": 0.4, "y": 0.35 }
    ]);
    reply["lower_highs_lower_lows"]["points"] = json!([]);
    reply
}

#[tokio::test]
async fn analysis_positions_are_drawn_on_the_chart() {
    let mock = MockOpenAi::default();
    let url = mock.start().await;
    mock.reply_analysis(annotated_reply());
    let mut client = Client::new("annotated", Some(url)).await;
    client.register("owner@example.com").await;
    client.upload("chart.png", PNG).await;

    // The model is asked for positions in the strict schema.
    let (_, body) = &mock.requests()[0];
    let schema = &body["response_format"]["json_schema"]["schema"];
    let finding = &schema["properties"]["chart_patterns"]["items"];
    assert!(
        finding["required"]
            .as_array()
            .unwrap()
            .contains(&json!("annotation"))
    );
    assert!(
        body["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("fractions of the WHOLE image")
    );

    let page = client.get("/charts/1").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains(r#"src="/static/js/annotations.js""#));
    assert!(page.body.contains("2 points marked on chart"));
    // Findings are numbered to match their markers.
    assert!(page.body.contains(r#"id="finding-1" data-marker="1""#));
    assert!(page.body.contains(r#"id="finding-2" data-marker="2""#));

    let markers = annotations(&page.body);
    let markers = markers.as_array().unwrap();
    assert_eq!(markers.len(), 4);
    assert_eq!(markers[0]["label"], "HL");
    assert_eq!(markers[1]["label"], "HH");
    assert_eq!(markers[2]["n"], 1);
    assert_eq!(markers[2]["shape"], "level");
    assert_eq!(markers[2]["category"], "bos");
    assert_eq!(markers[2]["confirmed"], true);
    assert_eq!(markers[3]["n"], 2);
    assert_eq!(markers[3]["shape"], "box");
    assert_eq!(markers[3]["confirmed"], false);
    assert_eq!(markers[3]["x1"], 0.6);

    let script = client.get("/static/js/annotations.js").await;
    assert_eq!(script.status, StatusCode::OK);
    assert!(script.body.contains("naturalWidth"));
    client.cleanup().await;
}

#[tokio::test]
async fn untrustworthy_positions_are_not_drawn() {
    let mock = MockOpenAi::default();
    let url = mock.start().await;
    let mut reply = annotated_reply();
    // Pixel coordinates instead of fractions.
    reply["break_of_structure"][0]["annotation"] =
        json!({ "shape": "point", "x1": 640, "y1": 210, "x2": null, "y2": null });
    // A low-confidence pattern keeps its text but loses its marker.
    reply["chart_patterns"][0]["confidence"] = json!("low");
    // HH/HL points on a sequence the model is unsure of.
    reply["higher_highs_higher_lows"]["confidence"] = json!("low");
    mock.reply_analysis(reply);
    let mut client = Client::new("unreliable", Some(url)).await;
    client.register("owner@example.com").await;
    client.upload("chart.png", PNG).await;

    let page = client.get("/charts/1").await;
    assert_eq!(annotations(&page.body), json!([]));
    assert!(page.body.contains("Bull flag"));
    assert!(page.body.contains("Not drawn on the chart"));
    assert!(
        page.body
            .contains("No finding could be located precisely enough")
    );
    assert!(!page.body.contains("data-marker="));
    assert!(!page.body.contains("points marked on chart"));
    client.cleanup().await;
}

#[tokio::test]
async fn marker_labels_cannot_inject_html() {
    let mock = MockOpenAi::default();
    let url = mock.start().await;
    let mut reply = annotated_reply();
    let hostile = r#""><script>alert(1)</script>"#;
    reply["chart_patterns"][0]["label"] = json!(hostile);
    mock.reply_analysis(reply);
    let mut client = Client::new("annotation-escape", Some(url)).await;
    client.register("owner@example.com").await;
    client.upload("chart.png", PNG).await;

    let page = client.get("/charts/1").await;
    assert!(!page.body.contains("<script>alert(1)</script>"));
    // The label survives intact as data for the script, which inserts it
    // with textContent.
    let markers = annotations(&page.body);
    assert_eq!(markers[3]["label"], hostile);
    client.cleanup().await;
}

/// Uses up owner@example.com's (user 1) daily AI requests.
async fn use_up_ai_requests(db: &SqlitePool) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    for _ in 0..chartmind::config::DEFAULT_AI_DAILY_LIMIT {
        sqlx::query(
            "INSERT INTO ai_requests (user_id, kind, created_at) VALUES (1, 'question', ?)",
        )
        .bind(now)
        .execute(db)
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn the_daily_ai_limit_stops_paid_requests() {
    let (mock, mut client) = analysed_chart("ai-limit").await;
    use_up_ai_requests(&client.db).await;
    let before = mock.requests().len();

    // Questions are refused without calling OpenAI, keeping the text.
    let res = client.ask(1, "Why is this bullish?").await;
    assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(
        res.body.contains("today&#39;s limit of AI requests"),
        "{}",
        res.body
    );
    assert!(res.body.contains("Why is this bullish?"));
    assert_eq!(client.message_count().await, 0);

    // A new upload is stored, and its analysis says why it did not run.
    let res = client.upload("second.png", PNG).await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    let page = client.get("/charts/2").await;
    assert!(page.body.contains("today&#39;s limit of AI requests"));
    assert_eq!(mock.requests().len(), before, "OpenAI was not called");

    // Requests older than a day no longer count.
    sqlx::query("UPDATE ai_requests SET created_at = created_at - 86400")
        .execute(&client.db)
        .await
        .unwrap();
    mock.reply(200, completion("Because the highs rise."), None);
    let res = client.ask(1, "Why is this bullish?").await;
    assert_eq!(res.status, StatusCode::SEE_OTHER, "{}", res.body);
    client.cleanup().await;
}
