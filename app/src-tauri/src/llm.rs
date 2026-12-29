//! Chat and vision straight to the user's own OpenAI-compatible endpoint, or through the hosted relay when
//! IGPT_RELAY_URL is set (port of electron/services/llm.ts). Both speak the OpenAI wire format; streaming is
//! server-sent events.

use crate::i18n::{t, tv};
use crate::own_key::{describe_connection_error, describe_own_key_error, failure_detail, log_refusal, no_answer, reasoning_for, same_server, Why};
use crate::secret_box::Slot;
use crate::settings::{OwnKey, Settings, SettingsStore};
use crate::thinking;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub const RELAY_URL: &str = "https://aiprimetech.io/igpt";
/// Not a secret in the cryptographic sense (it ships inside the app): it keeps random traffic off the relay.
pub const APP_TOKEN: &str = "igpt_v1_7Qm3xLk9pZ2vT8nR4wYb6Hd1Fs5Ja0Ce";
/// The wire format needs a model name; the relay ignores it and picks one per task.
const RELAY_MODEL: &str = "relay";

/// The hosted relay, account and plan services are used only when IGPT_RELAY_URL is set.
pub fn hosted_enabled() -> bool {
    std::env::var("IGPT_RELAY_URL").is_ok_and(|s| !s.is_empty())
}

/// Whether there is anywhere to send an AI request.
pub fn ai_ready(settings: &Settings) -> bool {
    settings.own_key.is_some() || hosted_enabled()
}

/// What to say when `ai_ready` is false.
pub fn no_endpoint_message() -> String {
    t("Add your API key or a local model first, at the bottom of the Answers tab.")
}

pub fn relay_http_url() -> String {
    std::env::var("IGPT_RELAY_URL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| RELAY_URL.into()).trim_end_matches('/').to_string()
}

pub fn relay_ws_url() -> String {
    let http = relay_http_url();
    format!("ws{}", http.strip_prefix("http").unwrap_or(&http))
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Message {
    pub role: String,
    pub content: String,
}

impl Message {
    pub fn new(role: &str, content: impl Into<String>) -> Message {
        Message { role: role.into(), content: content.into() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Task {
    Answer,
    Auto,
    Suggest,
    Vision,
    Report,
}

impl Task {
    pub fn header(self) -> &'static str {
        match self {
            Task::Answer => "answer",
            Task::Auto => "auto",
            Task::Suggest => "suggest",
            Task::Vision => "vision",
            Task::Report => "report",
        }
    }
}

/// How long a request may take, and whether one that timed out is sent again.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Policy {
    pub timeout: Duration,
    pub repeat_after_timeout: bool,
}

/// A report can take a slow model many minutes; sending it again after a timeout would only double the wait.
pub fn policy(task: Task) -> Policy {
    match task {
        Task::Report => Policy { timeout: Duration::from_secs(600), repeat_after_timeout: false },
        _ => Policy { timeout: Duration::from_secs(90), repeat_after_timeout: true },
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct LlmResult {
    pub text: String,
    pub tokens: u64,
    /// The model had no more room and stopped in the middle.
    pub cut: bool,
}

/// The relay's structured refusal: { error: { code, message, plan, limit, hours } }.
#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
pub struct RelayError {
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub plan: Option<String>,
    #[serde(default)]
    pub limit: Option<f64>,
    #[serde(default)]
    pub hours: Option<Value>,
}

#[derive(Debug, Clone, Default)]
pub struct LlmError {
    pub status: Option<u16>,
    pub relay: Option<RelayError>,
    pub message: String,
    /// Already worded for the user's own endpoint (describe_own_key_error): never reworded as a relay error.
    pub own_key: bool,
    /// Cancelled by the app (a superseded check).
    pub aborted: bool,
    /// Could not connect, timed out, or broke off.
    pub network: bool,
    /// Of these: there was no answer, or not a whole one (no_answer in own_key.rs).
    pub no_answer: bool,
    /// What the server wrote, as `message` repeats it. Empty when it does not.
    pub server_text: String,
    /// Why the server refused, where that is known.
    pub why: Why,
    /// The log has the server's words.
    pub logged: bool,
}

impl LlmError {
    pub fn code(&self) -> &str {
        self.relay.as_ref().map(|r| r.code.as_str()).unwrap_or("")
    }
    pub fn message(msg: impl Into<String>) -> LlmError {
        LlmError { message: msg.into(), ..Default::default() }
    }
    /// What a log line may say about it. The server's words are left out: `send` has logged them where they repeat
    /// nothing of the request.
    pub fn for_log(&self) -> String {
        match self.status {
            Some(status) => format!("HTTP {status}"),
            None => self.message.clone(),
        }
    }
}

impl std::fmt::Display for LlmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// The relay's limit and sign-in errors in the interface language; None for a code that this app does not know.
fn relay_message(e: &RelayError) -> Option<String> {
    let upgrade = match e.plan.as_deref() {
        Some("free") => format!(" {}", t("Upgrade for more.")),
        Some("lite") => format!(" {}", t("Upgrade to Pro for more.")),
        Some("pro") => format!(" {}", t("Upgrade to Unlimited for more.")),
        Some("guest") => format!(" {}", t("Update Meetingly and sign in to keep going.")),
        _ => String::new(),
    };
    let n = e.limit.map(|n| format!("{}", n as i64)).unwrap_or_else(|| "0".into());
    let hours = match &e.hours {
        Some(Value::Number(h)) => h.to_string(),
        Some(Value::String(h)) => h.clone(),
        _ => String::new(),
    };
    Some(match e.code.as_str() {
        "account_required" => t("Create a free Meetingly account to use AI answers: click Sign up free at the bottom of the panel."),
        "account_unavailable" => t("The account service is unavailable. Try again in a minute."),
        "answers_limit" => {
            if e.plan.as_deref() == Some("unlimited") {
                return Some(t("You've reached today's fair-use limit of answers. It resets at midnight UTC."));
            }
            let base = if matches!(e.plan.as_deref(), Some("pro") | Some("lite")) {
                tv("You've used today's {n} answers.", &[("n", n)])
            } else {
                tv("You've used today's {n} free answers.", &[("n", n)])
            };
            base + &upgrade
        }
        "week_answers_limit" => tv("You've used this week's {n} free answers. They come back on Monday (UTC).", &[("n", n)]) + &upgrade,
        "listening_limit" => {
            tv("Live suggestions and auto-answer are paused: today's {hours} hours are used up. Questions you ask still work.", &[("hours", hours)]) + &upgrade
        }
        "vision_limit" => tv("You've used today's {n} screen analyses.", &[("n", n)]) + &upgrade,
        "reports_limit" => tv("You've used today's {n} meeting reports.", &[("n", n)]) + &upgrade,
        "daily_limit" => t("Today's usage limit is reached. It resets at midnight UTC.") + &upgrade,
        "busy" => t("Another request is still running. Try again in a moment."),
        "rate_limit" => t("Too many requests at once. Slow down a little."),
        "network_limit" => t("Too many free answers from this network today. It resets at midnight UTC."),
        _ => return None,
    })
}

/// Turns relay / network failures into something a person can act on.
pub fn describe_relay_error(err: &LlmError) -> String {
    if err.own_key {
        return err.message.clone();
    }
    if let Some(r) = &err.relay {
        if !r.code.is_empty() && !r.message.is_empty() {
            return relay_message(r).unwrap_or_else(|| r.message.clone());
        }
    }
    match err.status {
        Some(401) => return t("This build of Meetingly is no longer accepted by the server. Please update the app."),
        Some(429) => {
            return if err.message.to_lowercase().contains("transcription") {
                t("Daily transcription limit reached. Try again tomorrow.")
            } else {
                t("Daily limit reached. Try again tomorrow.")
            }
        }
        Some(402) => return t("The service is temporarily out of credits. Try again later."),
        Some(s) if s >= 500 => return t("The Meetingly server is having trouble. Try again in a minute."),
        _ => {}
    }
    if err.network {
        return t("Cannot reach the Meetingly server. Check your internet connection.");
    }
    err.message.clone()
}

/// `describe_relay_error` for a message that is kept. What the server wrote stays out, because it can quote the
/// request. The likely reason takes its place, and the log is named only when it has the words.
pub fn describe_without_quotes(err: &LlmError) -> String {
    let text = describe_relay_error(err);
    // The app says a refusal it knows in its own words, also where the relay happens to use the same ones.
    let own_words = err.relay.as_ref().is_some_and(|r| !r.message.is_empty() && relay_message(r).is_some());
    let quotes = !err.server_text.is_empty() && text.contains(&err.server_text);
    let status = match err.status {
        Some(status) if !own_words && (quotes || matches!(err.why, Why::TooLong | Why::MinuteLimit | Why::OverLimit)) => [("status", status.to_string())],
        _ => return text,
    };
    let reason = match err.why {
        Why::TooLong => tv("The text does not fit the model's context size ({status}). Give the model a larger context size.", &status),
        Why::NoModel => tv("The model was not found on the AI server ({status}). Check its name, and whether it is loaded.", &status),
        Why::MinuteLimit => tv("The provider's limit for one minute is used up ({status}). Wait a minute, or use a model with a higher limit.", &status),
        Why::OverLimit => tv("The text is longer than the provider allows in one minute ({status}). Use a model with a higher limit.", &status),
        Why::Unknown => tv("The AI server answered with an error ({status}).", &status),
    };
    if err.logged { format!("{reason} {}", t("The log file has the details.")) } else { reason }
}

/// Receives each streamed piece of the reply (spelled out: async_trait would otherwise pin the lifetime).
pub type OnChunk = Box<dyn for<'a> FnMut(&'a str) + Send>;

/// What `chat` needs from an AI client; the tests use a fake.
#[async_trait::async_trait]
pub trait Chat: Send + Sync {
    /// Streams through `on_chunk` when given. `cancel` stops the request (the relay then stops the model too).
    async fn chat(&self, messages: Vec<Message>, on_chunk: Option<OnChunk>, task: Task, cancel: Option<CancellationToken>) -> Result<LlmResult, LlmError>;
    async fn vision(&self, base64_jpeg: &str, prompt: &str, system: Option<&str>) -> Result<LlmResult, LlmError>;
    /// The sentence that names the language of answers that the user says aloud (spoken_language).
    fn language_instruction(&self, code: Option<&str>) -> String;
}

/// Where one request goes and what it is signed with.
pub(crate) struct Route {
    pub(crate) url: String,
    pub(crate) key: String,
    pub(crate) model: String,
    pub(crate) headers: Vec<(String, String)>,
    /// The user's own endpoint, for wording its errors; None for the relay.
    pub(crate) own: Option<OwnKey>,
}

impl Route {
    /// The user's own endpoint. `key` is the opened one; a local server without keys still wants a header.
    pub(crate) fn own(endpoint: OwnKey, key: String) -> Route {
        crate::logger::hide(&key);
        Route {
            url: format!("{}/chat/completions", endpoint.base_url.trim_end_matches('/')),
            key: if key.is_empty() { "none".into() } else { key },
            model: endpoint.model.clone(),
            headers: vec![],
            own: Some(endpoint),
        }
    }

    /// Which model this is, among all that the app asks.
    fn name(&self) -> String {
        format!("{} {}", self.url, self.model)
    }
}

pub struct Llm {
    settings: Arc<SettingsStore>,
    http: reqwest::Client,
}

/// Headers that tell the relay who is calling: this install, this app version and the linked account.
pub fn relay_identity(settings: &SettingsStore) -> Vec<(String, String)> {
    let mut h = vec![("X-Device-Id".to_string(), settings.device_id()), ("X-Meetingly-Client".to_string(), settings.app_version().to_string())];
    if let Some(c) = settings.get().cloud {
        if !c.token.is_empty() {
            h.push(("X-Meetingly-Account".into(), c.token));
        }
    }
    h
}

impl Llm {
    pub fn new(settings: Arc<SettingsStore>) -> Llm {
        let http = reqwest::Client::builder().connect_timeout(Duration::from_secs(20)).redirect(same_server()).build().expect("http client");
        Llm { settings, http }
    }

    /// Read per request: the own key can be set or removed at any time.
    fn route(&self, task: Task) -> Result<Route, LlmError> {
        match self.settings.get().own_key {
            None if !hosted_enabled() => {
                Err(LlmError { own_key: true, message: no_endpoint_message(), ..Default::default() })
            }
            None => {
                let mut headers = relay_identity(&self.settings);
                headers.push(("X-Meetingly-Task".into(), task.header().into()));
                Ok(Route { url: format!("{}/v1/chat/completions", relay_http_url()), key: APP_TOKEN.into(), model: RELAY_MODEL.into(), headers, own: None })
            }
            Some(own) => {
                let key = if own.key.is_empty() { String::new() } else { crate::secret_box::open(&own.key, Slot::OwnKey).map_err(LlmError::message)? };
                Ok(Route::own(own, key))
            }
        }
    }
}

pub(crate) async fn send(http: &reqwest::Client, route: &Route, body: &Value, policy: Policy, cancel: Option<&CancellationToken>) -> Result<reqwest::Response, LlmError> {
    // Like the OpenAI SDK with maxRetries 1: one retry for connection errors, 408/409/429/5xx, unless the server
    // says not to (the relay's limit refusals carry x-should-retry: false).
    let mut attempt = 0;
    loop {
        let mut req = http.post(&route.url).bearer_auth(&route.key).timeout(policy.timeout).json(body);
        for (k, v) in &route.headers {
            req = req.header(k, v);
        }
        let sent = async { req.send().await };
        let result = match cancel {
            Some(c) => tokio::select! {
                _ = c.cancelled() => return Err(LlmError { aborted: true, message: "Request was aborted.".into(), ..Default::default() }),
                r = sent => r,
            },
            None => sent.await,
        };
        let retry_allowed = |headers: Option<&reqwest::header::HeaderMap>| headers.and_then(|h| h.get("x-should-retry")).and_then(|v| v.to_str().ok()) != Some("false");
        match result {
            Ok(res) if res.status().is_success() => return Ok(res),
            Ok(res) => {
                let status = res.status().as_u16();
                // 524 is what Cloudflare answers when the server behind it took too long.
                let timed_out = matches!(status, 408 | 504 | 524);
                let retryable = (matches!(status, 408 | 409 | 429) || status >= 500) && (policy.repeat_after_timeout || !timed_out);
                if attempt == 0 && retryable && retry_allowed(Some(res.headers())) {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(600)).await;
                    continue;
                }
                let text = res.text().await.unwrap_or_default();
                let parsed: Option<Value> = serde_json::from_str(&text).ok();
                let relay = parsed.as_ref().and_then(|v| v.get("error")).and_then(|e| serde_json::from_value::<RelayError>(e.clone()).ok());
                let refusal = log_refusal(&route.url, status, &text, body);
                // The whole answer, when nobody knows where its words are.
                let server_text = refusal.words.unwrap_or_else(|| text.trim().chars().take(200).collect());
                let message = if server_text.is_empty() { tv("The AI server answered with an error ({status}).", &[("status", status.to_string())]) } else { server_text.clone() };
                return Err(LlmError { status: Some(status), relay, server_text, message, why: refusal.why, logged: refusal.logged, ..Default::default() });
            }
            Err(e) => {
                if attempt == 0 && (policy.repeat_after_timeout || !e.is_timeout()) {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(600)).await;
                    continue;
                }
                return Err(broken(&e));
            }
        }
    }
}

/// A request that got no answer, or not a whole one.
fn broken(e: &reqwest::Error) -> LlmError {
    LlmError { network: true, no_answer: no_answer(e), message: format!("Connection error: {}", failure_detail(e)), ..Default::default() }
}

/// Puts a streamed reply together line by line. A piece can end in the middle of a letter such as ş, so its bytes wait
/// for the rest of the line.
#[derive(Default)]
pub(crate) struct StreamLines(Vec<u8>);

impl StreamLines {
    /// The lines that are whole now.
    pub(crate) fn add(&mut self, piece: &[u8]) -> Vec<String> {
        self.0.extend_from_slice(piece);
        let Some(end) = self.0.iter().rposition(|b| *b == b'\n') else { return vec![] };
        let whole: Vec<u8> = self.0.drain(..=end).collect();
        String::from_utf8_lossy(&whole).lines().map(|line| line.trim().to_string()).collect()
    }
}

fn own_error(route: &Route, err: LlmError) -> LlmError {
    match (&route.own, err.aborted) {
        (Some(own), false) => match err.status {
            Some(status) => LlmError { why: err.why, logged: err.logged, ..describe_own_key_error(status, &err.server_text, &own.base_url, &own.model) },
            None => describe_connection_error(&err.message, err.no_answer, &own.base_url),
        },
        _ => err,
    }
}

/// The answer in a reply that has come as a whole.
fn whole(route: &Route, reply: &Value) -> LlmResult {
    let choice = &reply["choices"][0];
    let cut = choice["finish_reason"] == "length";
    let text = choice["message"]["content"].as_str().unwrap_or("").to_string();
    LlmResult { text: thinking::answer(&route.name(), text, cut), tokens: reply["usage"]["total_tokens"].as_u64().unwrap_or(0), cut }
}

pub(crate) async fn chat_over(
    http: &reqwest::Client,
    route: &Route,
    policy: Policy,
    messages: Vec<Message>,
    mut on_chunk: Option<OnChunk>,
    cancel: Option<CancellationToken>,
) -> Result<LlmResult, LlmError> {
    let mut body = json!({ "model": route.model, "messages": messages });
    if route.own.is_some() {
        if let Some(effort) = reasoning_for(&route.model) {
            body["reasoning_effort"] = json!(effort);
        }
    }
    if on_chunk.is_some() {
        body["stream"] = json!(true);
        body["stream_options"] = json!({ "include_usage": true });
    }
    let res = send(http, route, &body, policy, cancel.as_ref()).await.map_err(|e| own_error(route, e))?;
    let Some(on_chunk) = on_chunk.as_mut() else {
        return res.json().await.map(|reply| whole(route, &reply)).map_err(|e| own_error(route, broken(&e)));
    };
    let mut stream = res.bytes_stream();
    let mut lines = StreamLines::default();
    let mut out = LlmResult::default();
    let mut live = thinking::Live::new(&route.name());
    loop {
        let next = match &cancel {
            Some(c) => tokio::select! {
                _ = c.cancelled() => return Err(LlmError { aborted: true, message: "Request was aborted.".into(), ..Default::default() }),
                n = stream.next() => n,
            },
            None => stream.next().await,
        };
        let Some(chunk) = next else { break };
        let chunk = chunk.map_err(|e| own_error(route, broken(&e)))?;
        for line in lines.add(&chunk) {
            let Some(data) = line.strip_prefix("data:") else { continue };
            let data = data.trim();
            if data == "[DONE]" {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else { continue };
            let delta = v["choices"][0]["delta"]["content"].as_str().unwrap_or("").to_string();
            if !delta.is_empty() {
                out.text.push_str(&delta);
                let shown = live.add(&delta);
                if !shown.is_empty() {
                    on_chunk(&shown);
                }
            }
            out.cut |= v["choices"][0]["finish_reason"] == "length";
            if let Some(total) = v["usage"]["total_tokens"].as_u64() {
                out.tokens = total;
            }
        }
    }
    out.text = thinking::answer(&route.name(), out.text, out.cut);
    Ok(out)
}

pub(crate) async fn vision_over(
    http: &reqwest::Client,
    route: &Route,
    policy: Policy,
    base64_jpeg: &str,
    prompt: &str,
    system: Option<&str>,
) -> Result<LlmResult, LlmError> {
    let mut messages = vec![];
    if let Some(s) = system {
        messages.push(json!({ "role": "system", "content": s }));
    }
    messages.push(json!({ "role": "user", "content": [
        { "type": "text", "text": prompt },
        { "type": "image_url", "image_url": { "url": format!("data:image/jpeg;base64,{base64_jpeg}") } }
    ]}));
    let mut body = json!({ "model": route.model, "messages": messages });
    if route.own.is_some() {
        if let Some(effort) = reasoning_for(&route.model) {
            body["reasoning_effort"] = json!(effort);
        }
    }
    let res = send(http, route, &body, policy, None).await.map_err(|e| own_error(route, e))?;
    res.json().await.map(|reply| whole(route, &reply)).map_err(|e| own_error(route, broken(&e)))
}

/// The sentence that tells the model which language to answer in: the answer language set now. For what is read.
pub(crate) fn answer_language(settings: &SettingsStore) -> String {
    crate::shared::language(&settings.get().output_language).instruction.clone()
}

/// The same for what is said aloud, in the language `code` when there is one.
pub(crate) fn spoken_language(settings: &SettingsStore, code: Option<&str>) -> String {
    let code = code.map(String::from).unwrap_or_else(|| settings.get().output_language);
    crate::shared::language(&code).said_aloud()
}

#[async_trait::async_trait]
impl Chat for Llm {
    fn language_instruction(&self, code: Option<&str>) -> String {
        spoken_language(&self.settings, code)
    }

    async fn chat(&self, messages: Vec<Message>, on_chunk: Option<OnChunk>, task: Task, cancel: Option<CancellationToken>) -> Result<LlmResult, LlmError> {
        chat_over(&self.http, &self.route(task)?, policy(task), messages, on_chunk, cancel).await
    }

    async fn vision(&self, base64_jpeg: &str, prompt: &str, system: Option<&str>) -> Result<LlmResult, LlmError> {
        vision_over(&self.http, &self.route(Task::Vision)?, policy(Task::Vision), base64_jpeg, prompt, system).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Origin;
    use crate::test_server::{Reply, TestServer};

    fn relay(code: &str, plan: Option<&str>, limit: f64) -> LlmError {
        LlmError {
            status: Some(429),
            relay: Some(RelayError { code: code.into(), message: "english".into(), plan: plan.map(String::from), limit: Some(limit), hours: Some(json!(4)) }),
            message: "english".into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_letter_that_arrives_in_two_pieces_stays_whole() {
        let text = "data: Şubat’ta ağır çığ\ndata: 价格\nrest";
        for cut in 1..text.len() {
            let mut lines = StreamLines::default();
            let (first, second) = text.as_bytes().split_at(cut);
            let read: Vec<String> = lines.add(first).into_iter().chain(lines.add(second)).collect();
            assert_eq!(read, ["data: Şubat’ta ağır çığ", "data: 价格"], "cut at {cut}");
        }
    }

    #[test]
    fn words_relay_refusals_with_the_upgrade_hint() {
        assert_eq!(describe_relay_error(&relay("week_answers_limit", Some("free"), 50.0)), "You've used this week's 50 free answers. They come back on Monday (UTC). Upgrade for more.");
        assert_eq!(describe_relay_error(&relay("answers_limit", Some("pro"), 300.0)), "You've used today's 300 answers. Upgrade to Unlimited for more.");
        assert_eq!(describe_relay_error(&relay("listening_limit", Some("lite"), 0.0)), "Live suggestions and auto-answer are paused: today's 4 hours are used up. Questions you ask still work. Upgrade to Pro for more.");
        assert_eq!(describe_relay_error(&relay("busy", None, 0.0)), "Another request is still running. Try again in a moment.");
    }

    #[test]
    fn words_plain_failures() {
        assert_eq!(describe_relay_error(&LlmError { status: Some(503), ..Default::default() }), "The Meetingly server is having trouble. Try again in a minute.");
        assert_eq!(describe_relay_error(&LlmError { network: true, ..Default::default() }), "Cannot reach the Meetingly server. Check your internet connection.");
        let own = LlmError { own_key: true, message: "api.openai.com rejected the API key.".into(), status: Some(401), ..Default::default() };
        assert_eq!(describe_relay_error(&own), "api.openai.com rejected the API key.");
        // From the relay: its own refusals stay, a text it only passes on does not.
        let passed_on = LlmError { status: Some(400), message: "400 your words".into(), server_text: "400 your words".into(), ..Default::default() };
        assert_eq!(describe_relay_error(&passed_on), "400 your words");
        assert_eq!(describe_without_quotes(&passed_on), "The AI server answered with an error (400).");
        assert_eq!(describe_without_quotes(&LlmError { logged: true, ..passed_on }), "The AI server answered with an error (400). The log file has the details.");
        assert_eq!(describe_without_quotes(&relay("busy", None, 0.0)), "Another request is still running. Try again in a moment.");
    }

    fn temp_settings(tag: &str) -> Arc<SettingsStore> {
        let file = crate::test_dir::test_dir(&format!("llm-{tag}")).join("settings.json");
        Arc::new(SettingsStore::new(file, crate::settings::Meta { version: "0".into(), platform: "darwin".into(), locale: "en".into() }))
    }

    #[tokio::test]
    async fn without_an_endpoint_nothing_is_sent() {
        let settings = temp_settings("none");
        assert!(!ai_ready(&settings.get()));
        let llm = Llm::new(settings);
        let refused = "Add your API key or a local model first, at the bottom of the Answers tab.";
        let err = llm.chat(vec![Message::new("user", "hi")], None, Task::Answer, None).await.unwrap_err();
        assert_eq!(describe_relay_error(&err), refused);
        let err = llm.vision("aGk=", "what is this", None).await.unwrap_err();
        assert_eq!(describe_relay_error(&err), refused);
    }

    #[tokio::test]
    async fn an_endpoint_without_a_key_counts_as_saved() {
        let server = TestServer::start(vec![Reply::Text("OK")]);
        let settings = temp_settings("keyless");
        settings.update(&json!({ "ownKey": { "baseUrl": server.url, "model": "m", "key": "" } }), Origin::Local);
        assert!(ai_ready(&settings.get()));
        let llm = Llm::new(settings);
        assert_eq!(llm.chat(vec![Message::new("user", "hi")], None, Task::Answer, None).await.unwrap().text, "OK");
        assert_eq!(server.requests().len(), 1);
    }

    #[test]
    fn a_report_may_take_ten_minutes_and_is_not_repeated() {
        assert_eq!(policy(Task::Report), Policy { timeout: Duration::from_secs(600), repeat_after_timeout: false });
        assert_eq!(policy(Task::Answer), Policy { timeout: Duration::from_secs(90), repeat_after_timeout: true });
    }

    fn own_llm(server: &TestServer, tag: &str) -> Llm {
        let settings = temp_settings(tag);
        settings.update(&json!({ "ownKey": { "baseUrl": server.url, "model": "m", "key": "" } }), Origin::Local);
        Llm::new(settings)
    }

    #[tokio::test]
    async fn a_gateway_timeout_is_repeated_for_answers_only() {
        for (status, task, requests) in [
            (504, Task::Report, 1),
            (408, Task::Report, 1),
            (524, Task::Report, 1),
            (504, Task::Answer, 2),
            (408, Task::Answer, 2),
            (524, Task::Answer, 2),
            (500, Task::Report, 2),
        ] {
            let server = TestServer::start(vec![Reply::Status(status), Reply::Text("late")]);
            let result = own_llm(&server, &format!("retry-{status}-{}", task.header())).chat(vec![Message::new("user", "hi")], None, task, None).await;
            assert_eq!(server.requests().len(), requests, "{status} {task:?}");
            assert_eq!(result.is_ok(), requests == 2, "{status} {task:?}");
        }
    }

    #[tokio::test]
    async fn a_stored_message_never_holds_the_server_s_words_whatever_the_route() {
        let own = OwnKey { base_url: String::new(), model: "m".into(), key: String::new() };
        let check = |own: Option<OwnKey>, status: u16, code: &'static str| async move {
            let server = TestServer::start(vec![Reply::Echo(status, code)]);
            let hosted = own.is_none();
            let route = Route { url: format!("{}/chat/completions", server.url), key: "none".into(), model: "m".into(), headers: vec![], own };
            let err = chat_over(&reqwest::Client::new(), &route, policy(Task::Report), vec![Message::new("user", "SECRET words")], None, None).await.unwrap_err();
            assert!(server.requests()[0].contains("SECRET words"));
            if !hosted && matches!(status, 400 | 402 | 413 | 422 | 500) {
                assert!(describe_relay_error(&err).ends_with("SECRET words"), "the page may see them: {status}");
            }
            let text = describe_without_quotes(&err);
            assert!(!text.contains("SECRET") && !text.is_empty(), "{status} {code}: {text}");
            if hosted && code == "busy" {
                assert_eq!(text, "Another request is still running. Try again in a moment.");
            }
        };
        let mut checks = vec![];
        for own in [None, Some(own)] {
            for status in [400, 401, 402, 403, 404, 413, 422, 429, 500] {
                for code in ["", "context_length_exceeded", "busy"] {
                    checks.push(check(own.clone(), status, code));
                }
            }
        }
        futures_util::future::join_all(checks).await;
        // The relay says it in the same words as the app: those are the app's own.
        let same = "The account service is unavailable. Try again in a minute.";
        let err = LlmError { status: Some(503), relay: Some(RelayError { code: "account_unavailable".into(), message: same.into(), ..Default::default() }), message: same.into(), server_text: same.into(), ..Default::default() };
        assert_eq!(describe_without_quotes(&err), same);
    }

    #[tokio::test]
    async fn the_apps_own_timeout_is_repeated_only_when_the_policy_says_so() {
        for (repeat_after_timeout, connections) in [(false, 1), (true, 2)] {
            // A server that takes the request and never answers.
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/v1/chat/completions", listener.local_addr().unwrap());
            let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let count = seen.clone();
            std::thread::spawn(move || {
                let mut held = vec![];
                for stream in listener.incoming().flatten() {
                    count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    held.push(stream);
                }
            });
            let route = Route { url, key: "none".into(), model: "m".into(), headers: vec![], own: None };
            let quick = Policy { timeout: Duration::from_millis(200), repeat_after_timeout };
            let err = send(&reqwest::Client::new(), &route, &json!({}), quick, None).await.unwrap_err();
            assert!(err.network);
            assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), connections);
        }
    }

    /// What a stream has shown, and the answer that is kept.
    async fn streamed(llm: &Llm) -> (String, LlmResult) {
        let shown = Arc::new(std::sync::Mutex::new(String::new()));
        let onto = shown.clone();
        let on_chunk: OnChunk = Box::new(move |piece: &str| onto.lock().unwrap().push_str(piece));
        let result = llm.chat(vec![Message::new("user", "hi")], Some(on_chunk), Task::Answer, None).await.unwrap();
        let shown = shown.lock().unwrap().clone();
        (shown, result)
    }

    #[tokio::test]
    async fn the_thinking_of_a_model_is_neither_shown_nor_kept() {
        for (n, (pieces, answer)) in [
            (&["\n<thi", "nk>The user ", "wants < </thi", "nk>", "\n\n", "Bu hafta", " bitiyor."][..], "Bu hafta bitiyor."),
            (&["<think></think>Evet"], "Evet"),
            (&["<think>It was cut off while şöyle", " düşünürken"], ""),
            (&["<", "b>Evet</b>, <think> is", " a tag"], "<b>Evet</b>, <think> is a tag"),
            (&[" Evet", ""], " Evet"),
        ].into_iter().enumerate() {
            let server = TestServer::start(vec![Reply::Pieces(pieces)]);
            let llm = own_llm(&server, &format!("thinking-{n}"));
            let (shown, result) = streamed(&llm).await;
            assert_eq!((shown.as_str(), result.text.as_str()), (answer, answer));
            assert_eq!(llm.chat(vec![Message::new("user", "hi")], None, Task::Report, None).await.unwrap().text, answer);
            assert_eq!(llm.vision("aGk=", "what is this", None).await.unwrap().text, answer);
        }
    }

    /// The template of some models has written the opening mark already, so nothing at the beginning tells the thinking from
    /// an answer.
    #[tokio::test]
    async fn a_model_that_begins_inside_its_thinking_is_known_from_its_second_reply_on() {
        let thinks = &["The user ", "wants…</think>", "\n\nEvet."];
        let server = TestServer::start(vec![Reply::Pieces(thinks), Reply::Pieces(thinks), Reply::Cut("The user wants"), Reply::Text("Hayır."), Reply::Text("Olur.")]);
        let llm = own_llm(&server, "begins-inside");
        assert_eq!(streamed(&llm).await.1.text, "Evet.", "the first one is mended when it is whole");
        let (shown, result) = streamed(&llm).await;
        assert_eq!((shown.as_str(), result.text.as_str()), ("Evet.", "Evet."));
        assert_eq!(streamed(&llm).await.1.text, "", "it never came to the answer");
        // Somebody has turned the thinking off. The reply is shown when it is whole, and the next one as it comes.
        assert_eq!(streamed(&llm).await.1.text, "Hayır.");
        let (shown, result) = streamed(&llm).await;
        assert_eq!((shown.as_str(), result.text.as_str()), ("Olur.", "Olur."));
    }

    #[tokio::test]
    async fn a_reply_that_ran_out_of_room_says_so() {
        for (n, reply, cut) in [(0, Reply::Cut("Bu hafta"), true), (1, Reply::Text("Bu hafta"), false)] {
            let server = TestServer::start(vec![reply]);
            let llm = own_llm(&server, &format!("cut-{n}"));
            let whole = llm.chat(vec![Message::new("user", "hi")], None, Task::Report, None).await.unwrap();
            let picture = llm.vision("aGk=", "what is this", None).await.unwrap();
            assert_eq!([whole.cut, streamed(&llm).await.1.cut, picture.cut], [cut; 3]);
        }
    }

    #[test]
    fn relay_ws_url_swaps_the_scheme() {
        assert_eq!(relay_ws_url(), "wss://aiprimetech.io/igpt");
    }
}
