//! The second model slot: the only place a meeting kept on this computer may go after it has ended. It has its own
//! address and key, and each job pins them once, so its text can never take the main key's route.

use crate::i18n::t;
use crate::llm::{answer_language, chat_over, policy, vision_over, Chat, LlmError, LlmResult, Message, OnChunk, Route, Task};
use crate::own_key::{self, host_of, normalize_base_url, OwnKeyInput};
use crate::secret_box::{self, Slot};
use crate::settings::{Origin, OwnKey, SettingsStore};
use reqwest::redirect;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use url::{Host, Url};

/// Whether text sent to this model goes beyond this computer and the local network. An address that cannot be read
/// counts as leaving, and so does an Ollama "cloud" model, which runs on Ollama's servers from a local address.
pub fn leaves_this_network(base_url: &str, model: &str) -> bool {
    is_cloud_model(model) || !is_local_address(base_url)
}

/// An Ollama "cloud" model: the server passes the request on to Ollama's own servers.
fn is_cloud_model(model: &str) -> bool {
    model.trim().to_lowercase().ends_with("cloud")
}

/// Where the text ends up, in words for the user: the server's host, except that a cloud model on a server of this
/// network sends it on to Ollama.
pub fn destination(base_url: &str, model: &str) -> String {
    if is_cloud_model(model) && is_local_address(base_url) {
        t("Ollama's cloud")
    } else {
        host_of(base_url)
    }
}

pub(crate) fn is_local_address(base_url: &str) -> bool {
    let Some(url) = Url::parse(base_url).ok().filter(|u| matches!(u.scheme(), "http" | "https")) else { return false };
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        // ::1, link-local fe80::/10 and unique local fc00::/7.
        Some(Host::Ipv6(ip)) => ip.is_loopback() || ip.segments()[0] & 0xffc0 == 0xfe80 || ip.segments()[0] & 0xfe00 == 0xfc00,
        Some(Host::Domain(name)) => {
            let bare = name.trim_end_matches('.');
            // "ai." has a dot: written that way it is a public top-level name, not a machine on this network.
            !name.contains('.') || bare == "localhost" || bare.ends_with(".localhost") || bare.ends_with(".local")
        }
        None => false,
    }
}

/// A client for one private address: it follows redirects on the same server only, and never takes a proxy to an
/// address on this computer or network.
fn client_for(base_url: &str) -> Result<reqwest::Client, String> {
    let origin = |u: &Url| (u.scheme().to_string(), u.host_str().map(String::from), u.port_or_known_default());
    let pinned = Url::parse(base_url).ok().map(|u| origin(&u));
    let same_server = redirect::Policy::custom(move |attempt| {
        // Stopping hands back the redirect itself, which is then an error like any other status.
        if pinned.as_ref() == Some(&origin(attempt.url())) && attempt.previous().len() < 5 {
            attempt.follow()
        } else {
            attempt.stop()
        }
    });
    let mut builder = reqwest::Client::builder().connect_timeout(Duration::from_secs(20)).redirect(same_server);
    if is_local_address(base_url) {
        builder = builder.no_proxy();
    }
    builder.build().map_err(|e| e.to_string())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivateModelInput {
    pub base_url: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub context_tokens: Option<f64>,
    /// The user has agreed that text goes to an address outside this computer and network.
    #[serde(default)]
    pub confirmed: bool,
}

#[derive(Debug, PartialEq)]
pub enum Saved {
    Done,
    /// Nothing was sent or saved: ask the user first. `host` is the destination; `unencrypted` says the text would
    /// cross other networks as plain HTTP.
    Confirm { host: String, unencrypted: bool },
}

pub struct PrivateModelService {
    settings: Arc<SettingsStore>,
}

impl PrivateModelService {
    pub fn new(settings: Arc<SettingsStore>) -> Arc<Self> {
        Arc::new(PrivateModelService { settings })
    }

    /// The private slot's own key only: the main key never goes to this address.
    fn key_for(&self, typed: &str, url: &str) -> Result<String, String> {
        let saved = self.settings.get().private_model;
        own_key::key_for(typed, url, Slot::PrivateModel, saved.as_ref().map(|s| (s.base_url.as_str(), s.key.as_str())))
    }

    pub async fn models(&self, input: OwnKeyInput) -> Result<Vec<String>, String> {
        let base = normalize_base_url(&input.base_url);
        own_key::list_models(&client_for(&base)?, &base, &self.key_for(&input.key, &base)?).await
    }

    pub async fn save(&self, input: PrivateModelInput) -> Result<Saved, String> {
        let (base_url, model) = own_key::address_and_model(&input.base_url, input.model.as_deref())?;
        if !input.confirmed && leaves_this_network(&base_url, &model) {
            let plain = base_url.to_lowercase().starts_with("http://");
            return Ok(Saved::Confirm { host: destination(&base_url, &model), unencrypted: plain && !is_local_address(&base_url) });
        }
        let key = self.key_for(&input.key, &base_url)?;
        // A local model may have to load before its first answer.
        let stored = own_key::check(&client_for(&base_url)?, &base_url, &model, &key, Duration::from_secs(120)).await?;
        let setting = json!({ "baseUrl": base_url, "model": model, "key": stored, "contextTokens": input.context_tokens });
        self.settings.update(&json!({ "privateModel": setting }), Origin::Local);
        Ok(Saved::Done)
    }

    pub fn clear(&self) {
        self.settings.update(&json!({ "privateModel": null }), Origin::Local);
    }

    /// The model as set now, for one job: later changes to the setting do not reach it.
    pub fn pin(&self) -> Result<Arc<PinnedModel>, String> {
        let saved = self.settings.get().private_model.ok_or_else(|| t("Set a private model in Settings first."))?;
        let key = if saved.key.is_empty() { String::new() } else { secret_box::open(&saved.key, Slot::PrivateModel)? };
        Ok(Arc::new(PinnedModel {
            settings: self.settings.clone(),
            http: client_for(&saved.base_url)?,
            route: Route::own(OwnKey { base_url: saved.base_url, model: saved.model, key: String::new() }, key),
            context_tokens: saved.context_tokens,
        }))
    }
}

/// The private model for one job. Every request follows the report policy, whatever its task: these models are slow.
pub struct PinnedModel {
    /// Read for the answer language only, never for where to send.
    settings: Arc<SettingsStore>,
    http: reqwest::Client,
    route: Route,
    context_tokens: u32,
}

impl PinnedModel {
    /// Where this model's text goes, as `destination` names it.
    pub fn host(&self) -> String {
        destination(&self.route.url, &self.route.model)
    }

    pub fn context_tokens(&self) -> u32 {
        self.context_tokens
    }
}

/// Local models may write their thinking into the reply, in front of the answer, and some servers leave out its
/// opening tag. A reply that ends before the thinking does holds no answer.
pub(crate) fn without_thinking(mut result: LlmResult) -> LlmResult {
    let text = result.text.trim_start();
    let opened = text.strip_prefix("<think>");
    let answer = match opened.unwrap_or(text).split_once("</think>") {
        Some((thinking, answer)) if opened.is_some() || !thinking.contains("<think>") => answer.trim_start(),
        None if opened.is_some() => "",
        _ => return result,
    };
    result.text = answer.to_string();
    result
}

#[async_trait::async_trait]
impl Chat for PinnedModel {
    async fn chat(&self, messages: Vec<Message>, on_chunk: Option<OnChunk>, _task: Task, cancel: Option<CancellationToken>) -> Result<LlmResult, LlmError> {
        chat_over(&self.http, &self.route, policy(Task::Report), messages, on_chunk, cancel).await.map(without_thinking)
    }

    async fn vision(&self, base64_jpeg: &str, prompt: &str, system: Option<&str>) -> Result<LlmResult, LlmError> {
        vision_over(&self.http, &self.route, policy(Task::Report), base64_jpeg, prompt, system).await.map(without_thinking)
    }

    fn language_instruction(&self, code: Option<&str>) -> String {
        answer_language(&self.settings, code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{Chat, Message, Task};
    use crate::settings::{Meta, Origin, SettingsStore};
    use crate::test_server::{Reply, TestServer};
    use serde_json::{json, Value};
    use std::sync::Arc;

    fn temp_settings(tag: &str) -> Arc<SettingsStore> {
        let file = std::env::temp_dir().join(format!("meetingly-private-{tag}-{}", std::process::id())).join("settings.json");
        let _ = std::fs::remove_file(&file);
        Arc::new(SettingsStore::new(file, Meta { version: "0".into(), platform: "darwin".into(), locale: "en".into() }))
    }

    /// A key that is not "enc:" is read as it is, so these tests never touch the keychain.
    fn set(settings: &SettingsStore, slot: &str, url: &str, key: &str) {
        settings.update(&json!({ slot: { "baseUrl": url, "model": "m", "key": key } }), Origin::Local);
    }

    fn input(url: &str, model: &str, confirmed: bool) -> PrivateModelInput {
        serde_json::from_value(json!({ "baseUrl": url, "key": "", "model": model, "confirmed": confirmed })).unwrap()
    }

    fn list_input(url: &str) -> crate::own_key::OwnKeyInput {
        serde_json::from_value(json!({ "baseUrl": url, "key": "" })).unwrap()
    }

    async fn ask(model: &PinnedModel) -> Result<String, crate::llm::LlmError> {
        model.chat(vec![Message::new("user", "private words")], None, Task::Answer, None).await.map(|r| r.text)
    }

    #[test]
    fn addresses_on_this_computer_or_network_stay() {
        for local in [
            "http://localhost:11434/v1", "http://127.0.0.1:8080/v1", "http://[::1]:1/v1", "http://192.168.1.20:8080/v1", "http://homeserver:8080/v1",
            "http://mac.local/v1", "http://LOCALHOST/v1", "http://ollama.localhost/v1", "http://localhost./v1", "http://127.8.9.10/v1",
            "http://10.1.2.3/v1", "http://172.16.0.1/v1", "http://172.31.255.254/v1", "http://169.254.1.2/v1", "http://[fe80::1]/v1",
            "http://[febf::1]/v1", "http://[fd12:3456::1]/v1", "http://[fc00::1]/v1", "http://192.168.1.20./v1",
        ] {
            assert!(!leaves_this_network(local, "llama3.1"), "{local}");
        }
    }

    #[test]
    fn everything_else_leaves() {
        for remote in [
            "https://llm.example.com/v1", "http://localhost.example.com/v1", "http://127.0.0.1@example.com/v1", "http://192.168.1.20.example.com/v1",
            "http://example.com./v1", "http://ai./v1", "http://localhost:80@example.com/v1", "http://example.com\\@localhost/v1", "http://8.8.8.8/v1",
            "http://172.32.0.1/v1", "http://172.15.0.1/v1", "http://192.169.0.1/v1", "http://[2001:db8::1]/v1", "http://[fec0::1]/v1",
            "http://[::ffff:8.8.8.8]/v1", "http://mylocal.com/v1", "http://local.example.com/v1", "not an address", "localhost:11434/v1", "",
        ] {
            assert!(leaves_this_network(remote, "llama3.1"), "{remote}");
        }
        for cloud in ["gpt-oss:120b-cloud", "qwen3-coder:480b-Cloud", "kimi:cloud "] {
            assert!(leaves_this_network("http://localhost:11434/v1", cloud), "{cloud}");
        }
    }

    #[test]
    fn pinning_needs_a_private_model_with_a_readable_key() {
        let settings = temp_settings("pin");
        let service = PrivateModelService::new(settings.clone());
        set(&settings, "ownKey", "http://localhost:1/v1", "");
        assert_eq!(service.pin().err().unwrap(), "Set a private model in Settings first.");
        set(&settings, "privateModel", "http://localhost:1/v1", "enc:AAAA");
        assert_eq!(service.pin().err().unwrap(), REENTER);
    }

    const REENTER: &str = "The saved API key cannot be opened on this computer. Re-enter it in Settings, under Private model.";

    #[tokio::test]
    async fn an_unreadable_private_key_sends_the_user_to_the_private_form() {
        let server = TestServer::start(vec![Reply::Text("OK")]);
        let settings = temp_settings("locked");
        for slot in ["ownKey", "privateModel"] {
            set(&settings, slot, &server.url, "enc:AAAA");
        }
        let service = PrivateModelService::new(settings.clone());
        assert_eq!(service.models(list_input(&server.url)).await.unwrap_err(), REENTER);
        assert_eq!(service.save(input(&server.url, "m", false)).await.unwrap_err(), REENTER);

        // The main key's own messages still name its form.
        let main = "The saved API key cannot be opened on this computer. Re-enter it in Use your own API key.";
        assert_eq!(crate::own_key::OwnKeyService::new(settings.clone()).models(list_input(&server.url)).await.unwrap_err(), main);
        let err = crate::llm::Llm::new(settings).chat(vec![Message::new("user", "hi")], None, Task::Answer, None).await.unwrap_err();
        assert_eq!(err.message, main);
        assert!(server.requests().is_empty());
    }

    #[tokio::test]
    async fn a_pinned_model_keeps_its_address_key_and_size_when_the_setting_changes() {
        let (first, second) = (TestServer::start(vec![Reply::Text("first")]), TestServer::start(vec![Reply::Text("second")]));
        let settings = temp_settings("changed");
        set(&settings, "privateModel", &first.url, "old-key");
        let pinned = PrivateModelService::new(settings.clone()).pin().unwrap();
        settings.update(&json!({ "privateModel": { "baseUrl": second.url, "model": "other", "key": "new-key", "contextTokens": 9000 } }), Origin::Local);
        assert_eq!(ask(&pinned).await.unwrap(), "first");
        settings.update(&json!({ "privateModel": null }), Origin::Local);
        assert_eq!(ask(&pinned).await.unwrap(), "first");
        assert_eq!(first.authorizations(), vec!["Bearer old-key", "Bearer old-key"]);
        assert!(first.requests()[1].contains(r#""model":"m""#));
        assert!(second.requests().is_empty());
        assert_eq!(pinned.context_tokens(), 4096);
        assert_eq!(pinned.host(), crate::own_key::host_of(&first.url));
    }

    #[tokio::test]
    async fn thinking_in_front_of_the_answer_is_left_out() {
        for (reply, text) in [
            ("<think>\nThe user wants…\n</think>\n\n**TITLE:**\nPlan", "**TITLE:**\nPlan"),
            ("\n<think></think>Yes", "Yes"),
            ("<think>It was cut off while thin", ""),
            // Some servers leave out the opening tag.
            ("The user wants…\n</think>\n\nYes, <think> is a tag", "Yes, <think> is a tag"),
            ("The tag <think> is part </think> of this answer", "The tag <think> is part </think> of this answer"),
        ] {
            let server = TestServer::start(vec![Reply::Text(reply)]);
            let settings = temp_settings("think");
            set(&settings, "privateModel", &server.url, "");
            let model = PrivateModelService::new(settings).pin().unwrap();
            assert_eq!(ask(&model).await.unwrap(), text);
            assert_eq!(model.vision("aGk=", "what is this", None).await.unwrap().text, text);
        }
    }

    #[tokio::test]
    async fn a_redirect_to_another_server_is_refused() {
        let other = TestServer::start(vec![Reply::Text("stolen")]);
        let server = TestServer::start(vec![Reply::Redirect(format!("{}/chat/completions", other.url))]);
        let settings = temp_settings("redirect");
        set(&settings, "privateModel", &server.url, "");
        let service = PrivateModelService::new(settings);
        let err = ask(&service.pin().unwrap()).await.unwrap_err();
        assert!(err.own_key && err.status == Some(307), "{err:?}");
        assert!(service.save(input(&server.url, "m", false)).await.is_err());
        assert!(other.requests().is_empty());
    }

    #[tokio::test]
    async fn a_redirect_on_the_same_server_is_followed() {
        let server = TestServer::start(vec![Reply::Redirect("/v2/chat/completions".into()), Reply::Text("moved")]);
        let settings = temp_settings("moved");
        set(&settings, "privateModel", &server.url, "");
        assert_eq!(ask(&PrivateModelService::new(settings).pin().unwrap()).await.unwrap(), "moved");
    }

    #[tokio::test]
    async fn a_timed_out_request_is_not_repeated_whatever_the_task() {
        let server = TestServer::start(vec![Reply::Status(504), Reply::Text("late")]);
        let settings = temp_settings("timeout");
        set(&settings, "privateModel", &server.url, "");
        assert!(ask(&PrivateModelService::new(settings).pin().unwrap()).await.is_err());
        assert_eq!(server.requests().len(), 1);
    }

    #[tokio::test]
    async fn the_two_keys_never_cross_even_at_one_address() {
        let server = TestServer::start(vec![Reply::Text("OK")]);
        let settings = temp_settings("keys");
        set(&settings, "ownKey", &server.url, "main-key");
        let service = PrivateModelService::new(settings.clone());
        service.models(list_input(&server.url)).await.unwrap();
        assert_eq!(service.save(input(&server.url, "m", false)).await.unwrap(), Saved::Done);
        ask(&service.pin().unwrap()).await.unwrap();
        assert_eq!(server.authorizations(), vec!["", "Bearer none", "Bearer none"]);
        assert_eq!(settings.get().private_model.unwrap().key, "");

        set(&settings, "ownKey", &server.url, "");
        set(&settings, "privateModel", &server.url, "private-key");
        crate::own_key::OwnKeyService::new(settings.clone()).models(list_input(&server.url)).await.unwrap();
        crate::llm::Llm::new(settings).chat(vec![Message::new("user", "hi")], None, Task::Answer, None).await.unwrap();
        assert_eq!(server.authorizations()[3..], ["".to_string(), "Bearer none".to_string()]);
    }

    #[tokio::test]
    async fn the_saved_private_key_is_used_only_for_the_saved_address() {
        let (saved, typed) = (TestServer::start(vec![Reply::Text("OK")]), TestServer::start(vec![Reply::Text("OK")]));
        let settings = temp_settings("address");
        set(&settings, "privateModel", &saved.url, "private-key");
        let service = PrivateModelService::new(settings);
        for url in [format!("{}/", saved.url), typed.url.clone()] {
            service.models(list_input(&url)).await.unwrap();
        }
        assert_eq!(saved.authorizations(), vec!["Bearer private-key"]);
        assert_eq!(typed.authorizations(), vec![""]);
    }

    #[tokio::test]
    async fn text_leaving_the_network_is_confirmed_before_anything_is_sent() {
        let server = TestServer::start(vec![Reply::Text("OK")]);
        let settings = temp_settings("confirm");
        let service = PrivateModelService::new(settings.clone());
        // An Ollama "cloud" model on this computer still runs somewhere else.
        let confirm = Saved::Confirm { host: "Ollama's cloud".into(), unencrypted: false };
        assert_eq!(service.save(input(&server.url, "big-cloud", false)).await.unwrap(), confirm);
        assert!(server.requests().is_empty() && settings.get().private_model.is_none());
        assert_eq!(service.save(input(&server.url, "big-cloud", true)).await.unwrap(), Saved::Done);
        assert_eq!(server.requests().len(), 1);
        assert_eq!(settings.view()["privateModel"]["model"], "big-cloud");
        assert_eq!(settings.view()["privateModel"]["destination"], "Ollama's cloud");
        assert_eq!(service.pin().unwrap().host(), "Ollama's cloud");
        service.clear();
        assert_eq!(settings.view()["privateModel"], Value::Null);
    }

    #[test]
    fn the_destination_is_where_the_text_ends_up() {
        assert_eq!(destination("http://localhost:11434/v1", "gpt-oss:120b-cloud"), "Ollama's cloud");
        assert_eq!(destination("http://192.168.1.20:8080/v1", "llama3.1"), "192.168.1.20:8080");
        assert_eq!(destination("https://llm.example.com/v1", "llama3.1"), "llm.example.com");
        // The text reaches that server first, whatever it calls its model.
        assert_eq!(destination("https://llm.example.com/v1", "my-cloud"), "llm.example.com");
    }

    #[tokio::test]
    async fn an_unencrypted_connection_out_of_the_network_is_said() {
        let service = PrivateModelService::new(temp_settings("plain"));
        for (url, unencrypted) in [("http://llm.example.com/v1", true), ("HTTP://llm.example.com/v1", true), ("https://llm.example.com/v1", false)] {
            let confirm = Saved::Confirm { host: "llm.example.com".into(), unencrypted };
            assert_eq!(service.save(input(url, "m", false)).await.unwrap(), confirm, "{url}");
        }
    }

    #[tokio::test]
    async fn a_failing_check_saves_nothing() {
        let server = TestServer::start(vec![Reply::Status(401)]);
        let settings = temp_settings("fail");
        let service = PrivateModelService::new(settings.clone());
        assert!(service.save(input(&server.url, "m", false)).await.unwrap_err().contains("rejected the API key"));
        assert_eq!(service.save(input("localhost:11434", "m", false)).await.unwrap_err(), "Enter the API address, starting with https://");
        assert_eq!(service.save(input(&server.url, " ", false)).await.unwrap_err(), "Choose a model.");
        assert!(settings.get().private_model.is_none());
        assert_eq!(server.requests().len(), 1);
    }
}
