//! "Use your own API key" (port of electron/services/ownKey.ts): list the endpoint's models, check a choice with
//! one tiny request, save it sealed with the OS keychain. The key never reaches the renderer and never syncs.

use crate::i18n::{t, tv};
use crate::llm::LlmError;
use crate::private_model::is_local_address;
use crate::secret_box::Slot;
use crate::settings::{Origin, SettingsStore};
use regex::Regex;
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

/// A provider error in words a person can act on; marked so the relay's wording is never applied to it.
pub fn describe_own_key_error(status: u16, raw: &str, base_url: &str, model: &str) -> LlmError {
    let host = host_of(base_url);
    let detail: String = raw.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect();
    let message = match status {
        401 | 403 => tv("{host} rejected the API key. Check the key and try again.", &[("host", host)]),
        404 => tv("{host} answered 404: check the API address and the model name ({model}).", &[("host", host), ("model", model.into())]),
        429 => tv("{host} says you are over your rate limit or out of credits.", &[("host", host)]),
        s => tv("{host} answered with an error ({status}): {detail}", &[("host", host), ("status", s.to_string()), ("detail", detail.clone())]),
    };
    LlmError { status: Some(status), message, own_key: true, server_text: detail, ..Default::default() }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnKeyInput {
    pub base_url: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub model: Option<String>,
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

/// The model names the endpoint offers.
pub(crate) async fn list_models(http: &reqwest::Client, base: &str, key: &str) -> Result<Vec<String>, String> {
    let mut req = http.get(format!("{base}/models")).timeout(Duration::from_secs(15));
    if !key.is_empty() {
        req = req.bearer_auth(key);
    }
    let res = req.send().await.map_err(|e| describe_connection_error(&failure_detail(&e), no_answer(&e), base).message)?;
    if !res.status().is_success() {
        let status = res.status().as_u16();
        let text = res.text().await.unwrap_or_default();
        return Err(describe_own_key_error(status, &text, base, "").message);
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
        let detail = serde_json::from_str::<Value>(&text).ok().and_then(|v| v["error"]["message"].as_str().map(String::from)).unwrap_or(text);
        return Err(describe_own_key_error(status, &detail, base_url, model).message);
    }
    Ok(stored)
}

pub struct OwnKeyService {
    settings: Arc<SettingsStore>,
    http: reqwest::Client,
}

impl OwnKeyService {
    pub fn new(settings: Arc<SettingsStore>) -> OwnKeyService {
        OwnKeyService { settings, http: reqwest::Client::new() }
    }

    fn key_for(&self, input: &OwnKeyInput) -> Result<String, String> {
        let saved = self.settings.get().own_key;
        key_for(&input.key, &input.base_url, Slot::OwnKey, saved.as_ref().map(|s| (s.base_url.as_str(), s.key.as_str())))
    }

    pub async fn models(&self, input: OwnKeyInput) -> Result<Vec<String>, String> {
        list_models(&self.http, &normalize_base_url(&input.base_url), &self.key_for(&input)?).await
    }

    /// Checks the address, key and model, then saves them.
    pub async fn save(&self, input: OwnKeyInput) -> Result<(), String> {
        let (base_url, model) = address_and_model(&input.base_url, input.model.as_deref())?;
        let stored = check(&self.http, &base_url, &model, &self.key_for(&input)?, Duration::from_secs(30)).await?;
        self.settings.update(&json!({ "ownKey": { "baseUrl": base_url, "model": model, "key": stored } }), Origin::Local);
        Ok(())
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

    #[test]
    fn provider_errors_in_plain_words() {
        let e = describe_own_key_error(404, "nope", "https://openrouter.ai/api/v1", "x/y");
        assert_eq!(e.message, "openrouter.ai answered 404: check the API address and the model name (x/y).");
        assert!(e.own_key);
    }
}
