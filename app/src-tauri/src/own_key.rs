//! "Use your own API key" (port of electron/services/ownKey.ts): list the endpoint's models, check a choice with
//! one tiny request, save it sealed with the OS keychain. The key never reaches the renderer and never syncs.

use crate::i18n::{t, tv};
use crate::llm::LlmError;
use crate::private_model::{destination, is_local_address};
use crate::secret_box::Slot;
use crate::settings::{Origin, SettingsStore};
use regex::Regex;
use reqwest::redirect;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

/// The base URL as people paste it: with or without a trailing slash or /chat/completions.
pub fn normalize_base_url(url: &str) -> String {
    let u = url.trim().trim_end_matches('/');
    u.strip_suffix("/chat/completions").unwrap_or(u).to_string()
}

pub fn host_of(url: &str) -> String {
    reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(|h| match u.port() { Some(p) => format!("{h}:{p}"), None => h.to_string() })).unwrap_or_else(|| url.to_string())
}

/// gpt-5.x and o-series models think before answering; low effort keeps answers fast. Other models reject it.
pub fn reasoning_for(model: &str) -> Option<&'static str> {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(gpt-5|o[1-9])").unwrap());
    let name = model.rsplit('/').next().unwrap_or(model);
    RE.is_match(name).then_some("low")
}

/// Everything a failed request says, with the reasons behind it. The error itself says only where it was sent.
pub(crate) fn failure_detail(error: &reqwest::Error) -> String {
    let causes = std::iter::successors(std::error::Error::source(error), |cause| cause.source());
    causes.fold(error.to_string(), |text, cause| format!("{text}: {cause}"))
}

/// Nobody took the connection, no answer came in time, or it broke off. Not when there was a whole answer that is no
/// JSON.
pub(crate) fn no_answer(error: &reqwest::Error) -> bool {
    !std::error::Error::source(error).is_some_and(|cause| cause.is::<serde_json::Error>())
}

/// A server that did not answer, or not to the end, in plain words. `detail`, the library's own words, goes to the log.
pub(crate) fn describe_connection_error(detail: &str, no_answer: bool, base_url: &str) -> LlmError {
    let host = host_of(base_url);
    crate::warn!("ai", "no answer from {host}: {detail}");
    let message = if no_answer && is_local_address(base_url) {
        tv("{host} is not answering. Is the server running?", &[("host", host)])
    } else {
        tv("Cannot reach {host}. Check the address and your internet connection.", &[("host", host)])
    };
    LlmError { message, own_key: true, network: true, no_answer, ..Default::default() }
}

/// What a server refuses a request for, where its status or its words say so.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Why {
    #[default]
    Unknown,
    /// More text than the model's context holds.
    TooLong,
    /// There is no such model, or it is not loaded.
    NoModel,
    /// The provider's limit for a minute is used up, and the next minute brings it back.
    MinuteLimit,
    /// This request alone is more than the provider allows in a minute, so waiting does not help.
    OverLimit,
}

/// A server's refusal, after `log_refusal`.
pub(crate) struct Refusal {
    /// The server's words. None when its answer is in no known form.
    pub(crate) words: Option<String>,
    pub(crate) why: Why,
    /// The log has the words, and not only their length.
    pub(crate) logged: bool,
}

/// Writes a server's refusal to the log. Of `body`, what the server answered, only the known fields of an error are
/// looked at, and its words go along only when they repeat nothing of `request`: some servers quote what they were sent.
pub(crate) fn log_refusal(url: &str, status: u16, body: &str, request: &Value) -> Refusal {
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.-]{1,60}$").unwrap());
    let asked = Asked::new(request);
    let answer: Value = serde_json::from_str(body).unwrap_or_default();
    // OpenAI, Ollama and llama.cpp put the fields into `error`, vLLM has them at the top. LM Studio's `error` is a text,
    // and FastAPI's text is `detail`.
    let fields = if answer["error"].is_object() { &answer["error"] } else { &answer };
    let names: Vec<&str> = [&fields["code"], &fields["type"]].into_iter().filter_map(Value::as_str).filter(|name| NAME.is_match(name) && !asked.is_in(name)).collect();
    let texts = [&fields["message"], &answer["error"], &answer["detail"]].into_iter().filter_map(Value::as_str);
    let words = texts.map(|text| text.split_whitespace().collect::<Vec<_>>().join(" ")).find(|text| !text.is_empty());

    let own = words.as_deref().filter(|words| !asked.is_in(words));
    let why = why(status, &format!("{} {}", names.join(" "), own.unwrap_or_default()));
    let said = match (own, &words) {
        // A short quotation of the request is found by itself. Without keys before it is cut: half a key would not be
        // found again.
        (Some(own), _) => crate::logger::redact(&crate::logger::keep_quotes(own, |quoted| crate::logger::is_code(quoted) && !asked.has_word(quoted))).chars().take(200).collect(),
        (None, Some(words)) => format!("{} characters that repeat the request", words.chars().count()),
        (None, None) => format!("{} characters", body.trim().chars().count()),
    };
    let names = if names.is_empty() { String::new() } else { format!(" ({})", names.join(", ")) };
    crate::warn!("ai", "{} answered {status}{names}: {said}", host_of(url));
    let logged = own.is_some();
    Refusal { words, why, logged }
}

/// `said` is what the server wrote itself. An echo of the request is not in it: people also say "too long" in meetings.
fn why(status: u16, said: &str) -> Why {
    static TOO_LONG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)context[ _-]?(?:length|size|window)|too many tokens|(?:prompt|input|request)(?: is)? too (?:long|large)").unwrap());
    static NO_MODEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)no models? loaded|\bmodel(?:_|\b).{0,80}(?:not[ _]found|not exist|not loaded|is not available)").unwrap());
    // OpenAI with 429 and Groq with 413: "Request too large for … on tokens per min (TPM): Limit 30000, Requested 45210".
    // That is the provider's limit and not the model's context size. When the text only came at a bad time it says "Rate
    // limit reached …" and how much is used. A limit for a day is not over in a minute, and any other 429 has a text of its
    // own (describe_own_key_error).
    static LIMIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)rate_limit|per[ -]min").unwrap());
    static LONGER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)per[ -](?:hour|day|month)").unwrap());
    let (too_long, limit) = (status == 413 || TOO_LONG.is_match(said), LIMIT.is_match(said));
    if limit && !LONGER.is_match(said) {
        if too_long { Why::OverLimit } else { Why::MinuteLimit }
    } else if limit || status == 429 {
        Why::Unknown
    } else if too_long {
        Why::TooLong
    } else if NO_MODEL.is_match(said) {
        Why::NoModel
    } else {
        Why::Unknown
    }
}

/// The texts of a request, to be found again in a server's words.
struct Asked(Vec<(String, String)>);

impl Asked {
    fn new(request: &Value) -> Asked {
        // The content is a text, or a list of a text and a picture.
        let text_of = |m: &Value| m["content"].as_str().or(m["content"][0]["text"].as_str()).map(|text| (letters(text), plain_letters(text)));
        Asked(request["messages"].as_array().into_iter().flatten().filter_map(text_of).collect())
    }

    /// Whether `words` hold a piece of it: 16 letters and digits in a row, which is about 20 characters of text, or a
    /// whole message that is shorter. A server can also write ş as s or as a sign that nobody knows, so that no long
    /// piece is left of a Turkish sentence. Therefore 12 letters count too when only those from a to z are looked at.
    fn is_in(&self, words: &str) -> bool {
        let pieces = |text: &str, run: usize| -> Vec<String> {
            let text: Vec<char> = text.chars().collect();
            text.windows(run).map(|piece| piece.iter().collect()).collect()
        };
        let (all, plain) = (letters(words), plain_letters(words));
        let (long, short) = (pieces(&all, all.chars().count().clamp(1, 16)), pieces(&plain, 12));
        self.0.iter().any(|(text, plain)| {
            long.iter().any(|piece| text.contains(piece)) || short.iter().any(|piece| plain.contains(piece)) || (text.chars().count() > 3 && all.contains(text))
        })
    }

    /// Whether a quoted word or name is in it.
    fn has_word(&self, quoted: &str) -> bool {
        let word = letters(quoted);
        word.chars().count() > 2 && self.0.iter().any(|(text, _)| text.contains(&word))
    }
}

/// The letters and digits of a text, in small letters and with escaped ones read: \u015f, \u{15f}, &#351;, &#x15f;,
/// \xc5\x9f and %C5%9F are all ş.
fn letters(text: &str) -> String {
    static ESCAPED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\\+u\{?(?P<hex>[0-9a-fA-F]{4}|[0-9a-fA-F]{1,6}\})|&#(?P<number>[0-9]{1,7});?|&#[xX](?P<html>[0-9a-fA-F]{1,6});?|(?P<bytes>(?:(?:\\+x|%)[0-9a-fA-F]{2})+)|&[A-Za-z]+;|\\+[nrt]").unwrap()
    });
    let read = |c: &regex::Captures| -> String {
        if let Some(bytes) = c.name("bytes") {
            let hex: Vec<char> = bytes.as_str().chars().filter(|c| !matches!(c, '\\' | 'x' | '%')).collect();
            let bytes: Vec<u8> = hex.chunks(2).filter_map(|pair| u8::from_str_radix(&pair.iter().collect::<String>(), 16).ok()).collect();
            return String::from_utf8_lossy(&bytes).into_owned();
        }
        let hex = c.name("hex").or(c.name("html")).and_then(|hex| u32::from_str_radix(hex.as_str().trim_end_matches('}'), 16).ok());
        let code = hex.or(c.name("number").and_then(|n| n.as_str().parse().ok()));
        code.and_then(char::from_u32).unwrap_or(' ').to_string()
    };
    crate::i18n::lower(&ESCAPED.replace_all(text, read)).chars().filter(|c| c.is_alphanumeric()).collect()
}

fn plain_letters(text: &str) -> String {
    letters(text).chars().filter(char::is_ascii).collect()
}

/// A provider error in words a person can act on; marked so the relay's wording is never applied to it.
pub fn describe_own_key_error(status: u16, raw: &str, base_url: &str, model: &str) -> LlmError {
    let host = host_of(base_url);
    let detail: String = raw.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect();
    let message = match status {
        401 | 403 => tv("{host} rejected the API key. Check the key and try again.", &[("host", host)]),
        404 => tv("{host} answered 404: check the API address and the model name ({model}).", &[("host", host), ("model", model.into())]),
        429 => tv("{host} says you are over your rate limit or out of credits.", &[("host", host)]),
        // Redirects on the same server are followed (same_server), so from http this is nearly always the way to https.
        300..=399 if base_url.trim().to_lowercase().starts_with("http://") => {
            tv("{host} sends requests on to another address ({status}). Try the API address with https://.", &[("host", host), ("status", status.to_string())])
        }
        300..=399 => tv("{host} sends requests on to another address ({status}). Check the API address.", &[("host", host), ("status", status.to_string())]),
        s if detail.is_empty() => tv("{host} answered with an error ({status}).", &[("host", host), ("status", s.to_string())]),
        s => tv("{host} answered with an error ({status}): {detail}", &[("host", host), ("status", s.to_string()), ("detail", detail.clone())]),
    };
    let repeated = !matches!(status, 300..=399 | 401 | 403 | 404 | 429);
    LlmError { status: Some(status), message, own_key: true, server_text: if repeated { detail } else { String::new() }, ..Default::default() }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnKeyInput {
    pub base_url: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub model: Option<String>,
    /// The user has agreed to what Saved::Confirm asks.
    #[serde(default)]
    pub confirmed: bool,
}

#[derive(Debug, PartialEq)]
pub enum Saved {
    Done,
    /// Nothing was sent or saved: ask the user first. `host` is the destination; `unencrypted` says that key and text
    /// would cross other networks as plain HTTP.
    Confirm { host: String, unencrypted: bool },
}

/// Whether what goes to this address crosses other networks as plain HTTP.
pub(crate) fn unencrypted(base_url: &str) -> bool {
    base_url.trim().to_lowercase().starts_with("http://") && !is_local_address(base_url)
}

/// A key that was typed just now is sent in clear text only once the user has agreed to that, so not for a list of models.
pub(crate) fn not_in_clear_text(typed: &str, base_url: &str) -> Result<(), String> {
    if !typed.trim().is_empty() && unencrypted(base_url) {
        return Err(t("The connection is not encrypted, so the key is not sent before you save."));
    }
    Ok(())
}

/// The key for a request to `url`: the one typed now, else the one saved in `slot` (address, sealed key) when the
/// address is unchanged.
pub(crate) fn key_for(typed: &str, url: &str, slot: Slot, saved: Option<(&str, &str)>) -> Result<String, String> {
    if !typed.trim().is_empty() {
        return Ok(typed.trim().to_string());
    }
    match saved {
        Some((base_url, key)) if !key.is_empty() && normalize_base_url(base_url) == normalize_base_url(url) => crate::secret_box::open(key, slot),
        _ => Ok(String::new()),
    }
}

/// Follows redirects on the server that was asked only. Another one would get the whole request, with everything that
/// was said.
pub(crate) fn same_server() -> redirect::Policy {
    let origin = |u: &reqwest::Url| (u.scheme().to_string(), u.host_str().map(String::from), u.port_or_known_default());
    redirect::Policy::custom(move |attempt| {
        // Stopping hands back the redirect itself, which is then an error like any other status.
        if attempt.previous().first().map(origin) == Some(origin(attempt.url())) && attempt.previous().len() < 5 {
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

/// The model names the endpoint offers.
pub(crate) async fn list_models(http: &reqwest::Client, base: &str, key: &str) -> Result<Vec<String>, String> {
    let mut req = http.get(format!("{base}/models")).timeout(Duration::from_secs(15));
    if !key.is_empty() {
        crate::logger::hide(key);
        req = req.bearer_auth(key);
    }
    let res = req.send().await.map_err(|e| describe_connection_error(&failure_detail(&e), no_answer(&e), base).message)?;
    if !res.status().is_success() {
        let status = res.status().as_u16();
        let text = res.text().await.unwrap_or_default();
        let words = log_refusal(base, status, &text, &Value::Null).words.unwrap_or(text);
        return Err(describe_own_key_error(status, &words, base, "").message);
    }
    let body: Value = res.json().await.map_err(|e| describe_connection_error(&failure_detail(&e), no_answer(&e), base).message)?;
    let mut ids: Vec<String> = body["data"].as_array().map(|a| a.iter().filter_map(|m| m["id"].as_str().map(String::from)).collect()).unwrap_or_default();
    ids.sort();
    Ok(ids)
}

/// The address and model as they would be saved, or what is missing.
pub(crate) fn address_and_model(base_url: &str, model: Option<&str>) -> Result<(String, String), String> {
    static ADDRESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^https?://[^/]+").unwrap());
    let base_url = normalize_base_url(base_url);
    if !ADDRESS.is_match(&base_url) {
        return Err(t("Enter the API address, starting with https://"));
    }
    let model = model.unwrap_or_default().trim().to_string();
    if model.is_empty() {
        return Err(t("Choose a model."));
    }
    Ok((base_url, model))
}

/// Checks the address, key and model with a one-word request. Returns the key as it may be stored: sealed.
pub(crate) async fn check(http: &reqwest::Client, base_url: &str, model: &str, key: &str, timeout: Duration) -> Result<String, String> {
    crate::logger::hide(key);
    // Seal before the billable check: an unavailable keychain must not leave the secret in plain text.
    let stored = if key.is_empty() { String::new() } else { crate::secret_box::seal(key)? };
    let mut body = json!({ "model": model, "messages": [{ "role": "user", "content": "Reply with the word OK." }] });
    if let Some(effort) = reasoning_for(model) {
        body["reasoning_effort"] = json!(effort);
    }
    let res = http
        .post(format!("{base_url}/chat/completions"))
        .bearer_auth(if key.is_empty() { "none" } else { key })
        .timeout(timeout)
        .json(&body)
        .send()
        .await
        .map_err(|e| describe_connection_error(&failure_detail(&e), no_answer(&e), base_url).message)?;
    if !res.status().is_success() {
        let status = res.status().as_u16();
        let text = res.text().await.unwrap_or_default();
        let words = log_refusal(base_url, status, &text, &body).words.unwrap_or(text);
        return Err(describe_own_key_error(status, &words, base_url, model).message);
    }
    Ok(stored)
}

pub struct OwnKeyService {
    settings: Arc<SettingsStore>,
    http: reqwest::Client,
}

impl OwnKeyService {
    pub fn new(settings: Arc<SettingsStore>) -> OwnKeyService {
        OwnKeyService { settings, http: reqwest::Client::builder().redirect(same_server()).build().expect("http client") }
    }

    fn key_for(&self, input: &OwnKeyInput) -> Result<String, String> {
        let saved = self.settings.get().own_key;
        key_for(&input.key, &input.base_url, Slot::OwnKey, saved.as_ref().map(|s| (s.base_url.as_str(), s.key.as_str())))
    }

    pub async fn models(&self, input: OwnKeyInput) -> Result<Vec<String>, String> {
        let base = normalize_base_url(&input.base_url);
        not_in_clear_text(&input.key, &base)?;
        list_models(&self.http, &base, &self.key_for(&input)?).await
    }

    /// Checks the address, key and model, then saves them.
    pub async fn save(&self, input: OwnKeyInput) -> Result<Saved, String> {
        let (base_url, model) = address_and_model(&input.base_url, input.model.as_deref())?;
        if !input.confirmed && unencrypted(&base_url) {
            return Ok(Saved::Confirm { host: destination(&base_url, &model), unencrypted: true });
        }
        let stored = check(&self.http, &base_url, &model, &self.key_for(&input)?, Duration::from_secs(30)).await?;
        self.settings.update(&json!({ "ownKey": { "baseUrl": base_url, "model": model, "key": stored } }), Origin::Local);
        Ok(Saved::Done)
    }

    pub fn clear(&self) {
        self.settings.update(&json!({ "ownKey": null }), Origin::Local);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_urls_as_people_paste_them() {
        assert_eq!(normalize_base_url(" https://api.openai.com/v1/chat/completions/ "), "https://api.openai.com/v1");
        assert_eq!(host_of("http://localhost:11434/v1"), "localhost:11434");
    }

    #[test]
    fn reasoning_effort_only_for_reasoning_models() {
        assert_eq!(reasoning_for("openai/gpt-5.5"), Some("low"));
        assert_eq!(reasoning_for("o3-mini"), Some("low"));
        assert_eq!(reasoning_for("llama3.1"), None);
    }

    /// The address of a server that has just been stopped.
    fn stopped() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}/v1", listener.local_addr().unwrap())
    }

    #[tokio::test]
    async fn a_local_server_that_does_not_answer_is_named_without_the_library_s_words() {
        let http = reqwest::Client::new();
        let base = stopped();
        let (host, limit) = (host_of(&base), Duration::from_secs(5));
        let not_answering = format!("{host} is not answering. Is the server running?");
        assert_eq!(list_models(&http, &base, "").await.unwrap_err(), not_answering);
        assert_eq!(check(&http, &base, "m", "", limit).await.unwrap_err(), not_answering);
        // It takes the request and says nothing.
        let silent = crate::test_server::TestServer::start(vec![crate::test_server::Reply::Never]);
        assert_eq!(check(&http, &silent.url, "m", "", Duration::from_millis(200)).await.unwrap_err(), format!("{} is not answering. Is the server running?", host_of(&silent.url)));
    }

    #[tokio::test]
    async fn a_local_server_that_breaks_off_is_asked_after_and_not_the_internet() {
        use std::io::{Read, Write};
        // Sends the head of an answer and a part of it, then closes; or an answer that is no JSON.
        let server = |answer: &'static str| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}/v1", listener.local_addr().unwrap());
            std::thread::spawn(move || {
                for mut stream in listener.incoming().flatten() {
                    let _ = stream.read(&mut [0; 4096]);
                    let _ = stream.write_all(answer.as_bytes());
                }
            });
            base
        };
        let cut = server("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 500\r\n\r\n{\"data\": [");
        assert_eq!(list_models(&reqwest::Client::new(), &cut, "").await.unwrap_err(), format!("{} is not answering. Is the server running?", host_of(&cut)));
        // It did answer, but it is not that kind of server.
        let page = server("HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\n<html>");
        assert_eq!(list_models(&reqwest::Client::new(), &page, "").await.unwrap_err(), format!("Cannot reach {}. Check the address and your internet connection.", host_of(&page)));
    }

    #[test]
    fn a_server_that_cannot_be_reached_is_named_in_the_language_of_the_interface() {
        let (near, far) = ("http://192.168.1.5:8000/v1", "https://api.openai.com/v1");
        let text = |base: &str, no_answer: bool| describe_connection_error("error sending request for url", no_answer, base).message;
        assert_eq!(text(near, true), "192.168.1.5:8000 is not answering. Is the server running?");
        for (base, no_answer) in [(far, true), (far, false), (near, false)] {
            assert_eq!(text(base, no_answer), format!("Cannot reach {}. Check the address and your internet connection.", host_of(base)));
        }
        crate::i18n::in_language("tr", || {
            assert_eq!(text("http://localhost:11434/v1", true), "localhost:11434 yanıt vermiyor. Sunucu çalışıyor mu?");
            assert_eq!(text(far, true), "api.openai.com adresine ulaşılamıyor. Adresi ve internet bağlantınızı kontrol edin.");
        });
        let e = describe_connection_error("dns error", true, far);
        assert!(e.own_key && e.network && e.server_text.is_empty());
    }

    /// What the log has after "answered" when a server refuses this request with this body.
    fn logged(body: &str, said: &str) -> String {
        static HOSTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let host = format!("refusing-{}.example", HOSTS.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
        let request = json!({ "messages": [
            { "role": "system", "content": "Notes about the user:\nMs. Brown leads the office." },
            { "role": "user", "content": [{ "type": "text", "text": said }, { "type": "image_url" }] },
            { "role": "user", "content": "Kod 4711" },
        ] });
        log_refusal(&format!("https://{host}/v1"), 400, body, &request);
        let line = crate::logger::lines().into_iter().find(|l| l.contains(&format!("{host} answered"))).unwrap();
        line.split_once("answered ").unwrap().1.trim_end().to_string()
    }

    const SAID: &str = "Ayşe Hanım mart sonunda ayrılıyor, kodu GİZLİ-42, bunu Ömer Şahin de biliyor.";

    #[test]
    fn a_server_that_quotes_the_request_is_not_quoted_in_the_log() {
        let error = |message: &str| logged(&json!({ "error": { "message": message } }).to_string(), SAID);
        let html: String = SAID.chars().map(|c| if c.is_ascii() { c.to_string() } else { format!("&#{};", c as u32) }).collect();
        let bytes = |mark: &str| SAID.chars().map(|c| if c.is_ascii() { c.to_string() } else { c.to_string().bytes().map(|b| format!("{mark}{b:02x}")).collect() }).collect::<String>();
        // Neither has 16 letters in a row that are the same as in the request.
        let (without_marks, unknown_signs) = ("Ayse Hanim mart sonunda ayriliyor", "Ay?e Han?m mart sonunda ayr?l?yor");
        for echo in [
            SAID.to_string(),
            SAID.to_uppercase(),
            SAID.chars().skip(5).take(24).collect(),
            SAID.replace('ş', "\\u015f").replace('ı', "\\\\u0131"),
            SAID.replace('ş', "\\u{15f}").replace('ı', "\\u{131}"),
            html,
            SAID.replace('ş', "&#x15F;").replace('ı', "&inodot;"),
            bytes("\\x"),
            bytes("%"),
            without_marks.to_string(),
            unknown_signs.to_string(),
            "no answer to: kod 4711".to_string(),
        ] {
            assert!(error(&format!("cannot read {echo}")).contains("characters that repeat the request"), "{echo}: {}", error(&echo));
        }
        // In letters of which none is from a to z.
        let russian = "Анна уходит в марте, никому не говорите";
        let echo: String = russian.chars().map(|c| format!("&#{};", c as u32)).collect();
        assert!(logged(&json!({ "error": { "message": echo } }).to_string(), russian).contains("repeat the request"));
        // Quotations that are too short for that.
        assert_eq!(error("unknown names 'Ömer Şahin', 'GİZLİ-42', \"biliyor\" and `kodu`"), "400: unknown names “…”, “…”, “…” and “…”");
    }

    #[test]
    fn a_server_s_own_words_are_logged_from_the_known_fields_of_an_error() {
        let body = json!({ "error": { "message": "This model's maximum\n context length is 4096 tokens, not `gpt-4o-mini`.", "code": "too_long", "type": "invalid_request", "param": "Ayşe" } });
        assert_eq!(logged(&body.to_string(), SAID), "400 (too_long, invalid_request): This model's maximum context length is 4096 tokens, not `gpt-4o-mini`.");
        // A number for a code, and a code that is a sentence.
        assert_eq!(logged(r#"{"error":{"message":"model not found","code":404,"type":"Ayşe Hanım"}}"#, SAID), "400: model not found");
        for (body, line) in [
            // The other known places of a text, each with the same check.
            (r#"{"error":"model `llama9` not found"}"#, "400: model `llama9` not found"),
            (r#"{"object":"error","message":"no room","type":"BadRequestError","code":400}"#, "400 (BadRequestError): no room"),
            (r#"{"status":400,"error":"Bad Request","message":"no room"}"#, "400: no room"),
            (r#"{"detail":"no room"}"#, "400: no room"),
            (r#"{"error":"You said: Ayşe Hanım mart sonunda ayrılıyor"}"#, "400: 43 characters that repeat the request"),
            (r#"{"message":"You said: Ayse Hanim mart sonunda ayriliyor"}"#, "400: 43 characters that repeat the request"),
            (r#"{"detail":"unknown name 'Ömer Şahin'"}"#, "400: unknown name “…”"),
            // Anywhere else nobody knows what it is.
            ("", "400: 0 characters"),
            ("<html>Ömer</html>", "400: 17 characters"),
            (r#"{"detail":[{"input":"Ömer"}]}"#, "400: 29 characters"),
            (r#"{"reason":"Ömer"}"#, "400: 17 characters"),
        ] {
            assert_eq!(logged(body, SAID), line);
        }
        let long = json!({ "error": { "message": format!("{} key: abcdefghijklmnop", "x".repeat(190)) } });
        assert!(!logged(&long.to_string(), SAID).contains("abc"));
    }

    #[test]
    fn the_reason_comes_from_the_server_and_not_from_the_meeting() {
        for said in ["context_length_exceeded", "exceed_context_size_error the request exceeds the available context size", "The input is too long.", "too many tokens"] {
            assert_eq!(why(400, said), Why::TooLong, "{said}");
        }
        for (status, said, reason) in [
            (429, "rate_limit_exceeded tokens Request too large for gpt-4o on tokens per min (TPM): Limit 30000, Requested 45210.", Why::OverLimit),
            (413, "rate_limit_exceeded", Why::OverLimit),
            (429, "rate_limit_exceeded Rate limit reached for gpt-4o on requests per min (RPM): Limit 500, Used 500, Requested 1.", Why::MinuteLimit),
            (429, "rate_limit_exceeded Rate limit reached for model `m` on tokens per day (TPD): Limit 100000, Used 99000, Requested 2000.", Why::Unknown),
            (429, "insufficient_quota You exceeded your current quota, please check your plan and billing details.", Why::Unknown),
            (429, "", Why::Unknown),
        ] {
            assert_eq!(why(status, said), reason, "{status} {said}");
        }
        for said in ["model_not_found", "The model `gpt-9` does not exist or you do not have access to it.", "model 'llama9' not found", "Model not loaded"] {
            assert_eq!(why(400, said), Why::NoModel, "{said}");
        }
        for said in ["", "invalid_request_error", "model requires more system memory (9.4 GiB) than is available (5.1 GiB)", "The server is busy"] {
            assert_eq!(why(400, said), Why::Unknown, "{said}");
        }
        let echo = json!({ "error": { "message": "the contract is too long and the request too large" } }).to_string();
        let request = json!({ "messages": [{ "role": "user", "content": "the contract is too long and the request too large" }] });
        assert_eq!(log_refusal("http://localhost:1/v1", 400, &echo, &request).why, Why::Unknown);
    }

    #[test]
    fn a_redirect_that_is_not_followed_says_what_to_change() {
        let text = |status, base: &str| describe_own_key_error(status, "", base, "m").message;
        for status in [301, 307, 308] {
            assert_eq!(text(status, "HTTP://llm.example.com/v1"), format!("llm.example.com sends requests on to another address ({status}). Try the API address with https://."));
            assert_eq!(text(status, "https://llm.example.com/v1"), format!("llm.example.com sends requests on to another address ({status}). Check the API address."));
        }
    }

    #[tokio::test]
    async fn a_refusal_is_logged_with_the_server_s_words_and_the_key_is_hidden() {
        let server = crate::test_server::TestServer::start(vec![crate::test_server::Reply::Status(400)]);
        let key = "a-key-of-no-known-form-4711";
        assert!(list_models(&reqwest::Client::new(), &server.url, key).await.is_err());
        let line = crate::logger::lines().into_iter().find(|l| l.contains(&format!("{} answered 400", host_of(&server.url)))).unwrap();
        assert!(line.contains("test status"), "{line}");
        assert_eq!(crate::logger::redact(&format!("{key} is unknown")), "… is unknown");
    }

    #[tokio::test]
    async fn the_main_endpoint_s_redirects_are_followed_on_its_own_server_only() {
        use crate::llm::{Chat, Llm, Message, Task};
        use crate::test_server::{Reply, TestServer};
        let other = TestServer::start(vec![Reply::Text("stolen")]);
        let server = TestServer::start(vec![Reply::Redirect(format!("{}/chat/completions", other.url))]);
        let moved = TestServer::start(vec![Reply::Redirect("/v2/chat/completions".into()), Reply::Text("moved")]);
        let file = std::env::temp_dir().join(format!("meetingly-redirect-{}", std::process::id())).join("settings.json");
        let _ = std::fs::remove_file(&file);
        let settings = Arc::new(SettingsStore::new(file, crate::settings::Meta { version: "0".into(), platform: "darwin".into(), locale: "en".into() }));
        let (llm, service) = (Llm::new(settings.clone()), OwnKeyService::new(settings.clone()));
        let set = |server: &TestServer| settings.update(&json!({ "ownKey": { "baseUrl": server.url, "model": "m", "key": "" } }), Origin::Local);

        set(&server);
        let err = llm.chat(vec![Message::new("user", "what was said")], None, Task::Answer, None).await.unwrap_err();
        assert_eq!(err.status, Some(307), "{err:?}");
        assert!(llm.vision("aGk=", "what is this", None).await.is_err());
        let input = |model: &str| OwnKeyInput { base_url: server.url.clone(), key: String::new(), model: Some(model.into()), confirmed: false };
        assert!(service.save(input("m")).await.is_err() && service.models(input("")).await.is_err());
        assert!(other.requests().is_empty());

        set(&moved);
        assert_eq!(llm.chat(vec![Message::new("user", "what was said")], None, Task::Answer, None).await.unwrap().text, "moved");
    }

    #[tokio::test]
    async fn a_connection_that_is_not_encrypted_is_said_before_the_key_goes_out() {
        let file = std::env::temp_dir().join(format!("meetingly-clear-{}", std::process::id())).join("settings.json");
        let settings = Arc::new(SettingsStore::new(file, crate::settings::Meta { version: "0".into(), platform: "darwin".into(), locale: "en".into() }));
        let service = OwnKeyService::new(settings.clone());
        // Names under .invalid lead nowhere, and a request to one would say "Cannot reach".
        let input = |url: &str, key: &str| OwnKeyInput { base_url: url.into(), key: key.into(), model: Some("m".into()), confirmed: false };
        let (clear, sealed) = ("HTTP://llm.invalid:8080/v1", "https://llm.invalid/v1");
        assert_eq!(service.models(input(clear, "typed-key")).await.unwrap_err(), "The connection is not encrypted, so the key is not sent before you save.");
        assert_eq!(service.save(input(clear, "")).await.unwrap(), Saved::Confirm { host: "llm.invalid:8080".into(), unencrypted: true });
        assert!(settings.get().own_key.is_none());
        for (url, confirmed) in [(clear, true), (sealed, false)] {
            assert!(service.save(OwnKeyInput { confirmed, ..input(url, "") }).await.unwrap_err().contains("Cannot reach llm.invalid"), "{url} is asked");
        }
        assert!(!unencrypted("http://192.168.1.20:8080/v1") && !unencrypted("http://localhost:11434/v1"), "this network");
    }

    #[test]
    fn provider_errors_in_plain_words() {
        let e = describe_own_key_error(404, "nope", "https://openrouter.ai/api/v1", "x/y");
        assert_eq!(e.message, "openrouter.ai answered 404: check the API address and the model name (x/y).");
        assert!(e.own_key);
    }
}
