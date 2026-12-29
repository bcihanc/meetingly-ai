//! Persistent JSON settings (port of electron/services/settings.ts). The same file the Electron app writes
//! (<userData>/settings.json, "__v": 3), read and normalised the same way, so an install keeps everything.

use crate::disk::JsonFile;
use crate::shared::{self, SHARED};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

const SETTINGS_VERSION: i64 = 4;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Prompt {
    pub id: String,
    #[serde(default)]
    pub title: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct CloudAccount {
    #[serde(default)]
    pub url: String,
    pub token: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub email: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub linked_at: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OwnKey {
    pub base_url: String,
    pub model: String,
    /// "enc:<base64>" sealed with the OS keychain, or empty for local endpoints without keys.
    pub key: String,
}

/// The model for meetings kept on this computer, after they end (private_model.rs). Never synced.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PrivateModelSetting {
    pub base_url: String,
    pub model: String,
    /// Sealed like the own key, or empty.
    pub key: String,
    pub context_tokens: u32,
}

/// A calendar whose events are no meetings (`follow` in calendar.rs).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LeftOutCalendar {
    /// The one it has, and those that it had before: with them it can come back.
    pub ids: Vec<String>,
    pub title: String,
    pub account: String,
    /// Other calendars with this title and account, which the user has left on beside it.
    pub beside: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub device_id: String,
    pub output_language: String,
    pub audio_language: String,
    pub audio_source: String,
    pub transcription_engine: String,
    pub audio_device_id: String,
    pub auto_answer: String,
    pub answer_length: String,
    pub answer_memory_minutes: u32,
    pub user_name: String,
    pub suggestions: bool,
    pub keep_meetings_local: bool,
    pub remove_echo: bool,
    pub keep_recordings: bool,
    pub record_screen: bool,
    pub calendars_left_out: Vec<LeftOutCalendar>,
    /// The app could read the calendar once. So when it cannot any more, a permission was lost.
    pub calendar_connected: bool,
    pub notice_calls: bool,
    pub ignored_programs: Vec<String>,
    pub remind_events: bool,
    pub stealth: bool,
    pub auto_launch: bool,
    pub prompts: Vec<Prompt>,
    pub active_prompt_id: Option<String>,
    pub shortcuts: std::collections::BTreeMap<String, String>,
    pub cloud: Option<CloudAccount>,
    pub own_key: Option<OwnKey>,
    pub private_model: Option<PrivateModelSetting>,
    /// Anything else in the file is kept as it was.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Origin {
    Local,
    Cloud,
}

fn default_prompt() -> Prompt {
    serde_json::from_value(SHARED.default_prompt.clone()).expect("default prompt")
}

fn squash(t: &str) -> String {
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn string_or(v: &Value, key: &str, fallback: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or(fallback).to_string()
}

/// Same rules as normalize() in settings.ts, applied to whatever JSON was saved or sent.
pub fn normalize(s: &Value) -> Settings {
    static DEVICE_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9_-]{8,64}$").unwrap());
    static HTTP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^https?://").unwrap());
    let defaults = &SHARED.default_settings;

    let saved: Vec<Value> = match s.get("prompts").and_then(Value::as_array) {
        Some(list) if !list.is_empty() => list
            .iter()
            .filter(|p| p.get("id").map_or(false, Value::is_string) && p.get("content").map_or(false, Value::is_string))
            .cloned()
            .collect(),
        _ => vec![SHARED.default_prompt.clone()],
    };
    let legacy: Vec<String> = SHARED.legacy_default_system_prompts.iter().map(|p| squash(p)).collect();
    let mut prompts: Vec<Prompt> = saved
        .into_iter()
        .filter_map(|p| {
            let mut p: Prompt = serde_json::from_value(json!({
                "id": p["id"], "title": p.get("title").and_then(Value::as_str).unwrap_or(""),
                "content": p["content"], "notes": p.get("notes").and_then(Value::as_str)
            }))
            .ok()?;
            // A prompt still on an earlier default follows the current one; edited prompts stay as they are.
            if legacy.contains(&squash(&p.content)) {
                p.content = SHARED.default_system_prompt.clone();
            }
            Some(p)
        })
        .collect();
    if prompts.is_empty() {
        prompts.push(default_prompt());
    }
    let wanted = s.get("activePromptId").and_then(Value::as_str);
    let active_prompt_id = match wanted {
        Some(id) if prompts.iter().any(|p| p.id == id) => id.to_string(),
        _ => prompts[0].id.clone(),
    };

    let mut shortcuts = SHARED.default_shortcuts().clone();
    for (action, keys) in shortcuts.iter_mut() {
        if let Some(chosen) = s.get("shortcuts").and_then(|x| x.get(action)).and_then(Value::as_str) {
            *keys = chosen.trim().to_string();
        }
    }

    let device_id = s.get("deviceId").and_then(Value::as_str).filter(|d| DEVICE_ID.is_match(d)).unwrap_or("").to_string();
    let cloud = s
        .get("cloud")
        .filter(|c| c.get("token").and_then(Value::as_str).map_or(false, |t| !t.is_empty()))
        .and_then(|c| serde_json::from_value::<CloudAccount>(c.clone()).ok());
    let own_key = s.get("ownKey").and_then(|k| {
        let base = k.get("baseUrl")?.as_str()?;
        let model = k.get("model")?.as_str()?;
        if !HTTP.is_match(base) || model.is_empty() {
            return None;
        }
        Some(OwnKey { base_url: base.into(), model: model.into(), key: k.get("key").and_then(Value::as_str).unwrap_or("").into() })
    });
    let private_model = s.get("privateModel").and_then(|k| {
        let base = k.get("baseUrl")?.as_str()?;
        let model = k.get("model")?.as_str()?;
        if !HTTP.is_match(base) || model.is_empty() {
            return None;
        }
        let context_tokens = k.get("contextTokens").and_then(Value::as_f64).unwrap_or(4096.0).clamp(2048.0, 1_000_000.0) as u32;
        Some(PrivateModelSetting { base_url: base.into(), model: model.into(), key: k.get("key").and_then(Value::as_str).unwrap_or("").into(), context_tokens })
    });
    let calendars_left_out = s.get("calendarsLeftOut").and_then(Value::as_array).into_iter().flatten().filter_map(|c| LeftOutCalendar::deserialize(c).ok()).collect();
    let lang = |key: &str| {
        let v = string_or(s, key, "en");
        if shared::is_language(&v) {
            v
        } else {
            "en".into()
        }
    };

    let known = [
        "deviceId", "outputLanguage", "audioLanguage", "audioSource", "transcriptionEngine", "audioDeviceId", "autoAnswer", "answerLength",
        "answerMemoryMinutes",
        "userName", "suggestions", "keepMeetingsLocal", "removeEcho", "keepRecordings", "stealth", "autoLaunch", "prompts", "activePromptId", "shortcuts", "cloud", "ownKey", "privateModel", "__v",
        "calendarsLeftOut", "calendarConnected", "noticeCalls", "ignoredPrograms", "remindEvents", "recordScreen",
    ];
    let extra = s.as_object().map(|o| o.iter().filter(|(k, _)| !known.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();

    Settings {
        device_id,
        output_language: lang("outputLanguage"),
        audio_language: lang("audioLanguage"),
        audio_source: string_or(s, "audioSource", defaults["audioSource"].as_str().unwrap_or("both")),
        transcription_engine: if s.get("transcriptionEngine").and_then(Value::as_str) == Some("cloud") { "cloud".into() } else { "local".into() },
        audio_device_id: string_or(s, "audioDeviceId", ""),
        auto_answer: string_or(s, "autoAnswer", "off"),
        answer_length: string_or(s, "answerLength", "auto"),
        answer_memory_minutes: s
            .get("answerMemoryMinutes")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| SHARED.answer_memory_minutes.contains(n))
            .unwrap_or_else(|| defaults["answerMemoryMinutes"].as_u64().unwrap_or(15) as u32),
        user_name: s.get("userName").and_then(Value::as_str).and_then(crate::speakers::clean_name).unwrap_or_default(),
        suggestions: !matches!(s.get("suggestions"), Some(Value::Bool(false))),
        keep_meetings_local: matches!(s.get("keepMeetingsLocal"), Some(Value::Bool(true))),
        remove_echo: !matches!(s.get("removeEcho"), Some(Value::Bool(false))),
        keep_recordings: !matches!(s.get("keepRecordings"), Some(Value::Bool(false))),
        record_screen: matches!(s.get("recordScreen"), Some(Value::Bool(true))),
        calendars_left_out,
        calendar_connected: matches!(s.get("calendarConnected"), Some(Value::Bool(true))),
        notice_calls: !matches!(s.get("noticeCalls"), Some(Value::Bool(false))),
        ignored_programs: s.get("ignoredPrograms").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(String::from).collect(),
        remind_events: !matches!(s.get("remindEvents"), Some(Value::Bool(false))),
        stealth: !matches!(s.get("stealth"), Some(Value::Bool(false))),
        auto_launch: matches!(s.get("autoLaunch"), Some(Value::Bool(true))),
        prompts,
        active_prompt_id: Some(active_prompt_id),
        shortcuts,
        cloud,
        own_key,
        private_model,
        extra,
    }
}

/// Leaves out the shortcuts for which `is_default` says that the user has not chosen them: those follow
/// DEFAULT_SHORTCUTS.
fn keep_chosen_shortcuts(settings: &mut Value, is_default: impl Fn(&str, &str) -> bool) {
    if let Some(shortcuts) = settings.get_mut("shortcuts").and_then(Value::as_object_mut) {
        shortcuts.retain(|action, keys| !is_default(action, keys.as_str().unwrap_or_default().trim()));
    }
}

/// `{ ...a, ...b }` for two JSON objects.
pub fn merge(a: &Value, b: &Value) -> Value {
    let mut out = a.as_object().cloned().unwrap_or_default();
    if let Some(b) = b.as_object() {
        for (k, v) in b {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

pub struct Meta {
    pub version: String,
    pub platform: String,
    /// The system language (e.g. "en-US").
    pub locale: String,
}

type Listener = Arc<dyn Fn(&Settings, Origin) + Send + Sync>;

pub struct SettingsStore {
    meta: Meta,
    data: Mutex<Settings>,
    /// Locked before the settings are read for a write, so that the last write has the newest ones.
    file: Mutex<JsonFile>,
    conflicts: Mutex<Vec<String>>,
    listeners: Mutex<Vec<Listener>>,
}

impl SettingsStore {
    pub fn new(file: PathBuf, meta: Meta) -> SettingsStore {
        let store = SettingsStore { meta, data: Mutex::new(normalize(&SHARED.default_settings)), file: Mutex::new(JsonFile::new(file)), conflicts: Default::default(), listeners: Default::default() };
        let mut data = store.load();
        let fresh = data.device_id.is_empty();
        if fresh {
            data.device_id = uuid::Uuid::new_v4().simple().to_string();
        }
        *store.data.lock().unwrap() = data;
        if fresh {
            store.persist();
        }
        store
    }

    pub fn get(&self) -> Settings {
        self.data.lock().unwrap().clone()
    }

    /// Applies a partial update (the renderer's JSON patch, or one built here). `origin` tells listeners where a
    /// change came from so sync never echoes its own writes. It counts even when the disk does not take it (`unsaved`).
    pub fn update(&self, patch: &Value, origin: Origin) -> Settings {
        let next = {
            let mut data = self.data.lock().unwrap();
            let current = serde_json::to_value(&*data).unwrap_or_default();
            *data = normalize(&merge(&current, patch));
            data.clone()
        };
        self.persist();
        let listeners: Vec<Listener> = self.listeners.lock().unwrap().clone();
        for l in listeners {
            l(&next, origin);
        }
        next
    }

    pub fn on_change(&self, listener: impl Fn(&Settings, Origin) + Send + Sync + 'static) {
        self.listeners.lock().unwrap().push(Arc::new(listener));
    }

    pub fn device_id(&self) -> String {
        self.data.lock().unwrap().device_id.clone()
    }

    /// Asked 25 times a second while the app listens, so without a copy of all the others.
    pub fn remove_echo(&self) -> bool {
        self.data.lock().unwrap().remove_echo
    }

    pub fn ui_locale(&self) -> String {
        crate::i18n::resolve_locale("auto", &self.meta.locale)
    }

    pub fn app_version(&self) -> &str {
        &self.meta.version
    }

    pub fn active_prompt(&self) -> Prompt {
        let data = self.data.lock().unwrap();
        data.prompts
            .iter()
            .find(|p| Some(&p.id) == data.active_prompt_id.as_ref())
            .or_else(|| data.prompts.first())
            .cloned()
            .unwrap_or_else(default_prompt)
    }

    pub fn set_shortcut_conflicts(&self, actions: Vec<String>) {
        *self.conflicts.lock().unwrap() = actions;
    }

    /// What the renderer sees: never the device token or an API key.
    pub fn view(&self) -> Value {
        let s = self.get();
        let mut v = serde_json::to_value(&s).unwrap_or_default();
        if let Some(cloud) = v.get_mut("cloud").filter(|c| c.is_object()) {
            cloud["token"] = json!("");
        }
        v["ownKey"] = match &s.own_key {
            Some(k) => json!({ "baseUrl": k.base_url, "model": k.model, "hasKey": !k.key.is_empty(), "destination": crate::private_model::destination(&k.base_url, &k.model) }),
            None => Value::Null,
        };
        v["privateModel"] = match &s.private_model {
            Some(m) => json!({ "baseUrl": m.base_url, "model": m.model, "hasKey": !m.key.is_empty(), "contextTokens": m.context_tokens,
                "destination": crate::private_model::destination(&m.base_url, &m.model) }),
            None => Value::Null,
        };
        v["version"] = json!(self.meta.version);
        v["platform"] = json!(self.meta.platform);
        v["uiLocale"] = json!(self.ui_locale());
        v["shortcutConflicts"] = json!(*self.conflicts.lock().unwrap());
        v
    }

    fn load(&self) -> Settings {
        // Damaged ones are set aside, and the app starts like a new one.
        if let Some(raw) = self.file.lock().unwrap().read::<Map<String, Value>>() {
            let mut raw = Value::Object(raw);
            let v = raw.get("__v").and_then(Value::as_i64).unwrap_or(1);
            // v2: "microphone" used to be the silent default; nobody chose it. Move to mic + system.
            if v < 2 && raw.get("audioSource").and_then(Value::as_str) == Some("microphone") {
                raw["audioSource"] = json!("both");
            }
            // v3 (1.2.5): auto-answer became a paid feature, off until turned on.
            if v < 3 {
                raw["autoAnswer"] = json!("off");
            }
            // v4: until then every shortcut was saved, also those that nobody had changed.
            if v < 4 {
                keep_chosen_shortcuts(&mut raw, |action, keys| SHARED.retired_default_shortcuts.get(action).is_some_and(|old| old.iter().any(|d| d == keys)));
            }
            return normalize(&merge(&SHARED.default_settings, &raw));
        }
        // A new install hears and answers in the system language, like the interface.
        normalize(&merge(&SHARED.default_settings, &json!({ "audioLanguage": self.ui_locale(), "outputLanguage": self.ui_locale() })))
    }

    fn persist(&self) {
        let mut file = self.file.lock().unwrap();
        let mut v = serde_json::to_value(&*self.data.lock().unwrap()).unwrap_or_default();
        v["__v"] = json!(SETTINGS_VERSION);
        keep_chosen_shortcuts(&mut v, |action, keys| SHARED.default_shortcuts().get(action).is_some_and(|d| d == keys));
        let _ = file.write(&v);
    }

    /// Why the disk does not have the newest settings. None when it has.
    pub fn unsaved(&self) -> Option<String> {
        self.file.lock().unwrap().unsaved()
    }

    /// Writes again what could not be written.
    pub fn retry(&self) {
        if self.unsaved().is_some() {
            self.persist();
        }
    }

    /// Where the file went when it could not be read, for the one time that the user is told.
    pub fn take_set_aside(&self) -> Option<PathBuf> {
        self.file.lock().unwrap().take_set_aside()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let dir = crate::test_dir::test_dir(&format!("settings-{name}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("settings.json")
    }

    fn meta() -> Meta {
        Meta { version: "9.9.9".into(), platform: "win32".into(), locale: "ru-RU".into() }
    }

    #[test]
    fn starts_from_defaults_persists_updates_and_creates_a_stable_device_id() {
        let file = tmp("defaults");
        let store = SettingsStore::new(file.clone(), meta());
        let id = store.device_id();
        assert_eq!(id.len(), 32);
        assert_eq!(store.get().audio_language, "ru", "a new install transcribes the system language");
        assert_eq!(store.get().auto_answer, "off");
        assert!(!store.get().suggestions);
        store.update(&json!({ "answerLength": "short" }), Origin::Local);
        let again = SettingsStore::new(file.clone(), meta());
        assert_eq!(again.device_id(), id);
        assert_eq!(again.get().answer_length, "short");
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(raw["__v"], 4);
    }

    #[test]
    fn a_new_profile_hears_and_answers_in_the_system_language_and_an_old_one_keeps_its_choice() {
        let languages = |file: &PathBuf, locale: &str| {
            let s = SettingsStore::new(file.clone(), Meta { locale: locale.into(), ..meta() }).get();
            (s.audio_language, s.output_language)
        };
        let is = |a: &str, b: &str| (a.to_string(), b.to_string());
        let file = tmp("turkish");
        assert_eq!(languages(&file, "tr-TR"), is("tr", "tr"));
        assert_eq!(languages(&file, "de-DE"), is("tr", "tr"), "it was new only once");
        assert_eq!(languages(&tmp("unknown"), "xx-YY"), is("en", "en"));
        // Also a file that never named the answer language keeps the one it had.
        for (saved, kept) in [(r#"{"__v":3,"audioLanguage":"tr","outputLanguage":"en"}"#, is("tr", "en")), (r#"{"__v":3,"audioLanguage":"de"}"#, is("de", "en"))] {
            let file = tmp("old");
            std::fs::write(&file, saved).unwrap();
            assert_eq!(languages(&file, "tr-TR"), kept);
        }
    }

    #[test]
    fn a_damaged_file_is_set_aside_with_the_users_texts_and_keys() {
        let whole = r#"{"__v":3,"keepMeetingsLocal":true,"prompts":[{"id":"a","title":"A","content":"Answer like Ada."}]}"#;
        for damaged in [&whole[..whole.len() - 2], "[1]", ""] {
            let file = tmp("damaged");
            std::fs::write(&file, damaged).unwrap();
            let store = SettingsStore::new(file.clone(), meta());
            assert!(!store.get().keep_meetings_local, "what it was is not known any more, so the user must be told");
            let aside = store.take_set_aside().unwrap();
            assert_eq!(std::fs::read_to_string(&aside).unwrap(), damaged);
            store.update(&json!({ "answerLength": "short" }), Origin::Local);
            let again = SettingsStore::new(file, meta());
            assert_eq!((again.get().answer_length.as_str(), again.take_set_aside()), ("short", Some(aside)));
        }
    }

    #[test]
    fn of_two_changes_at_once_the_file_has_both() {
        let file = tmp("both");
        let store = Arc::new(SettingsStore::new(file.clone(), meta()));
        let change = |patch: fn(usize) -> Value| {
            let store = store.clone();
            std::thread::spawn(move || (0..60).for_each(|i| drop(store.update(&patch(i), Origin::Local))))
        };
        for _ in 0..3 {
            let (a, b) = (change(|i| json!({ "audioDeviceId": format!("mic {i}") })), change(|i| json!({ "answerLength": if i % 2 == 0 { "short" } else { "long" } })));
            a.join().unwrap();
            b.join().unwrap();
            assert_eq!(SettingsStore::new(file.clone(), meta()).view(), store.view());
        }
    }

    #[test]
    fn a_write_that_had_to_wait_writes_the_newest_settings() {
        let file = tmp("waits");
        let store = Arc::new(SettingsStore::new(file.clone(), meta()));
        let other = store.file.lock().unwrap(); // another write is at work
        let s = store.clone();
        let waits = std::thread::spawn(move || s.persist());
        std::thread::sleep(std::time::Duration::from_millis(50));
        store.data.lock().unwrap().answer_length = "short".into();
        drop(other);
        waits.join().unwrap();
        assert_eq!(SettingsStore::new(file, meta()).get().answer_length, "short");
    }

    #[test]
    fn a_change_that_the_disk_does_not_take_is_known_and_tried_again() {
        let file = tmp("full");
        let store = SettingsStore::new(file.clone(), meta());
        let in_the_way = file.with_extension("json.tmp");
        std::fs::create_dir(&in_the_way).unwrap();
        store.update(&json!({ "answerLength": "short" }), Origin::Local);
        assert!(store.unsaved().is_some());
        assert_eq!((store.get().answer_length.as_str(), SettingsStore::new(file.clone(), meta()).get().answer_length.as_str()), ("short", "auto"));
        std::fs::remove_dir(&in_the_way).unwrap();
        store.retry();
        assert_eq!((store.unsaved(), SettingsStore::new(file, meta()).get().answer_length.as_str()), (None, "short"));
    }

    #[test]
    fn survives_a_corrupt_file_and_malformed_prompts() {
        let file = tmp("corrupt");
        std::fs::write(&file, "{not json").unwrap();
        assert_eq!(SettingsStore::new(file.clone(), meta()).get().prompts.len(), 1);
        std::fs::write(&file, r#"{"__v":3,"prompts":[{"id":1},{"title":"x"}],"activePromptId":"gone"}"#).unwrap();
        let s = SettingsStore::new(file, meta()).get();
        assert_eq!(s.prompts[0].id, "default");
        assert_eq!(s.active_prompt_id.as_deref(), Some("default"));
    }

    #[test]
    fn upgrades_any_earlier_default_prompt_even_with_crlf_and_keeps_custom_ones() {
        for old in &SHARED.legacy_default_system_prompts {
            let s = normalize(&json!({
                "prompts": [
                    { "id": "default", "title": "Meeting assistant", "content": old.replace('\n', "\r\n"), "notes": "My CV" },
                    { "id": "mine", "title": "Mine", "content": "Answer like a pirate." }
                ],
                "activePromptId": "mine"
            }));
            assert_eq!(s.prompts[0].content, SHARED.default_system_prompt);
            assert_eq!(s.prompts[0].notes.as_deref(), Some("My CV"));
            assert_eq!(s.prompts[1].content, "Answer like a pirate.");
            assert_eq!(s.active_prompt_id.as_deref(), Some("mine"));
        }
    }

    #[test]
    fn a_shortcut_of_an_older_profile_follows_the_defaults_unless_somebody_has_chosen_it() {
        let now = SHARED.default_shortcuts();
        let file = tmp("shortcuts");
        // The defaults of three earlier versions, a choice, and one that is off.
        let saved = json!({ "__v": 3, "shortcuts": { "listen": "CommandOrControl+Alt+L", "chat": "CommandOrControl+C", "screenshot": "CommandOrControl+Enter", "toggleAll": " F9 ", "moveUp": "" } });
        std::fs::write(&file, saved.to_string()).unwrap();
        let s = SettingsStore::new(file, meta()).get().shortcuts;
        for action in ["listen", "chat", "screenshot", "moveDown"] {
            assert_eq!(s[action], now[action], "{action}");
        }
        assert_eq!((s["toggleAll"].as_str(), s["moveUp"].as_str()), ("F9", ""));
        // Every default that there ever was, one after the other.
        let most = SHARED.retired_default_shortcuts.values().map(Vec::len).max().unwrap();
        for i in 0..most {
            let saved: std::collections::BTreeMap<_, _> = SHARED.retired_default_shortcuts.iter().map(|(action, old)| (action, &old[i.min(old.len() - 1)])).collect();
            let file = tmp("every-default");
            std::fs::write(&file, json!({ "__v": 3, "shortcuts": saved }).to_string()).unwrap();
            assert_eq!(&SettingsStore::new(file, meta()).get().shortcuts, now);
        }
        assert_eq!(now["moveLeft"], "", "so an arrow that nobody chose is off now");
    }

    #[test]
    fn a_shortcut_that_is_off_by_default_can_be_given_keys_and_reset() {
        for version in [3, 4] {
            let file = tmp("arrow");
            std::fs::write(&file, json!({ "__v": version, "shortcuts": { "moveLeft": "Control+Alt+Left" } }).to_string()).unwrap();
            let store = SettingsStore::new(file.clone(), meta());
            assert_eq!((store.get().shortcuts["moveLeft"].as_str(), store.get().shortcuts["moveUp"].as_str()), ("Control+Alt+Left", ""));
            store.update(&json!({ "answerLength": "short" }), Origin::Local);
            assert_eq!(SettingsStore::new(file.clone(), meta()).get().shortcuts["moveLeft"], "Control+Alt+Left", "the user's keys stay");
            // What Reset sends.
            store.update(&json!({ "shortcuts": SHARED.default_shortcuts() }), Origin::Local);
            assert_eq!(&SettingsStore::new(file, meta()).get().shortcuts, SHARED.default_shortcuts());
        }
    }

    #[test]
    fn a_chosen_shortcut_stays_also_when_it_was_a_default_once() {
        let file = tmp("chosen");
        let store = SettingsStore::new(file.clone(), meta());
        for keys in ["CommandOrControl+Alt+L", "CommandOrControl+Shift+L", ""] {
            assert_eq!(store.update(&json!({ "shortcuts": { "listen": keys } }), Origin::Local).shortcuts["listen"], keys);
            assert_eq!(SettingsStore::new(file.clone(), meta()).get().shortcuts["listen"], keys);
        }
        // The others are not in the file, so that they follow DEFAULT_SHORTCUTS when that changes.
        let raw = || serde_json::from_str::<Value>(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(raw()["shortcuts"], json!({ "listen": "" }));
        store.update(&json!({ "shortcuts": SHARED.default_shortcuts() }), Origin::Local);
        assert_eq!(raw()["shortcuts"], json!({}));
    }

    #[test]
    fn older_files_get_auto_answer_off_once_and_microphone_moves_to_both() {
        let file = tmp("migrate");
        std::fs::write(&file, r#"{"autoAnswer":"always","audioSource":"microphone"}"#).unwrap();
        let s = SettingsStore::new(file.clone(), meta()).get();
        assert_eq!(s.auto_answer, "off");
        assert_eq!(s.audio_source, "both");
        let store = SettingsStore::new(file.clone(), meta());
        store.update(&json!({ "autoAnswer": "questions" }), Origin::Local);
        assert_eq!(SettingsStore::new(file, meta()).get().auto_answer, "questions", "the user's later choice stays");
    }

    #[test]
    fn view_hides_the_device_token_and_the_api_key() {
        let s = SettingsStore::new(tmp("view"), meta());
        s.update(&json!({ "cloud": { "url": "u", "token": "secret", "userId": "1", "email": "a@b", "linkedAt": 1 }, "ownKey": { "baseUrl": "https://x/v1", "model": "m", "key": "enc:abc" } }), Origin::Local);
        let v = s.view();
        assert_eq!(v["cloud"]["token"], "");
        assert_eq!(v["ownKey"], json!({ "baseUrl": "https://x/v1", "model": "m", "hasKey": true, "destination": "x" }));
        assert_eq!(v["uiLocale"], "ru");
        assert!(!v.to_string().contains("secret") && !v.to_string().contains("enc:abc"));
    }

    #[test]
    fn notifies_listeners_with_the_origin() {
        let s = SettingsStore::new(tmp("listen"), meta());
        let seen = Arc::new(Mutex::new(vec![]));
        let sink = seen.clone();
        s.on_change(move |st, origin| sink.lock().unwrap().push((st.answer_length.clone(), origin)));
        s.update(&json!({ "answerLength": "medium" }), Origin::Cloud);
        assert_eq!(*seen.lock().unwrap(), vec![("medium".to_string(), Origin::Cloud)]);
    }

    #[test]
    fn conversation_memory_is_one_of_the_offered_lengths() {
        let memory = |v: Value| normalize(&json!({ "answerMemoryMinutes": v })).answer_memory_minutes;
        assert_eq!(memory(json!(7)), 15);
        assert_eq!(memory(json!(60)), 60);
        assert_eq!(memory(json!(5)), 5);
        assert_eq!(memory(json!("30")), 15);
        assert_eq!(memory(json!(-5)), 15);
        assert_eq!(memory(json!(4_294_967_301u64)), 15);
        assert_eq!(normalize(&json!({})).answer_memory_minutes, 15);
        let saved = serde_json::to_value(normalize(&json!({ "answerMemoryMinutes": 45 }))).unwrap();
        assert_eq!(saved["answerMemoryMinutes"], 45);
    }

    #[test]
    fn the_private_model_is_saved_without_showing_its_key() {
        let file = tmp("private");
        let store = SettingsStore::new(file.clone(), meta());
        store.update(&json!({ "privateModel": { "baseUrl": "http://localhost:11434/v1", "model": "m", "key": "enc:hidden", "contextTokens": 100 } }), Origin::Local);
        let v = store.view();
        assert_eq!(v["privateModel"], json!({ "baseUrl": "http://localhost:11434/v1", "model": "m", "hasKey": true, "contextTokens": 2048, "destination": "localhost:11434" }));
        assert!(!v.to_string().contains("enc:hidden"));
        assert_eq!(SettingsStore::new(file, meta()).get().private_model.unwrap().key, "enc:hidden", "kept across a restart");
        store.update(&json!({ "privateModel": null }), Origin::Local);
        assert_eq!(store.view()["privateModel"], Value::Null);
    }

    #[test]
    fn the_private_context_size_stays_in_range() {
        let size = |v: Value| normalize(&json!({ "privateModel": { "baseUrl": "http://x/v1", "model": "m", "contextTokens": v } })).private_model.unwrap().context_tokens;
        assert_eq!(size(Value::Null), 4096);
        assert_eq!(size(json!("8000")), 4096);
        assert_eq!(size(json!(-1)), 2048);
        assert_eq!(size(json!(100)), 2048);
        assert_eq!(size(json!(8192)), 8192);
        assert_eq!(size(json!(5_000_000_000u64)), 1_000_000);
        assert!(normalize(&json!({ "privateModel": { "baseUrl": "file:///x", "model": "m" } })).private_model.is_none());
        assert!(normalize(&json!({ "privateModel": { "baseUrl": "http://x/v1", "model": "" } })).private_model.is_none());
    }

    #[test]
    fn booleans_follow_the_typescript_rules() {
        let s = normalize(&json!({ "suggestions": "yes", "keepMeetingsLocal": "true", "stealth": 0, "autoLaunch": 1 }));
        assert!(s.suggestions && s.stealth && !s.keep_meetings_local && !s.auto_launch);
    }

    #[test]
    fn the_echo_is_removed_and_recordings_stay_until_the_user_switches_that_off() {
        // A profile from before these settings has no value for them.
        let file = tmp("echo");
        std::fs::write(&file, r#"{"__v":4,"answerLength":"short"}"#).unwrap();
        let store = SettingsStore::new(file.clone(), meta());
        assert!(store.get().remove_echo && store.get().keep_recordings);
        store.update(&json!({ "removeEcho": false }), Origin::Local);
        assert!(!store.remove_echo() && !SettingsStore::new(file.clone(), meta()).get().remove_echo);
        store.update(&json!({ "removeEcho": true, "keepRecordings": false }), Origin::Local);
        let again = SettingsStore::new(file, meta()).get();
        assert!(again.remove_echo && !again.keep_recordings);
        for ours in ["removeEcho", "keepRecordings"] {
            assert!(!SHARED.cloud_setting_keys.iter().any(|key| key == ours), "{ours} is about this computer, so it is not synced");
        }
    }

    #[test]
    fn the_users_name_is_empty_until_it_is_given_and_follows_the_rules_of_names() {
        let file = tmp("user-name");
        std::fs::write(&file, r#"{"__v":4,"answerLength":"short"}"#).unwrap();
        let store = SettingsStore::new(file.clone(), meta());
        assert_eq!(store.get().user_name, "");
        for (typed, kept) in [("  Ayşe\n Yılmaz: ", "Ayşe Yılmaz".to_string()), (&"a".repeat(70), "a".repeat(60)), (" : ", String::new())] {
            store.update(&json!({ "userName": typed }), Origin::Local);
            assert_eq!(SettingsStore::new(file.clone(), meta()).get().user_name, kept);
        }
        assert_eq!(normalize(&json!({ "userName": 7 })).user_name, "");
        assert!(!SHARED.cloud_setting_keys.iter().any(|key| key == "userName"), "it is for the model that writes the report and for nobody else");
    }

    #[test]
    fn the_screen_is_recorded_only_when_the_user_has_switched_that_on() {
        let file = tmp("screen");
        std::fs::write(&file, r#"{"__v":4,"answerLength":"short"}"#).unwrap();
        let store = SettingsStore::new(file.clone(), meta());
        assert!(!store.get().record_screen && !normalize(&json!({ "recordScreen": "yes" })).record_screen);
        store.update(&json!({ "recordScreen": true }), Origin::Local);
        assert!(SettingsStore::new(file, meta()).get().record_screen);
        assert!(!SHARED.cloud_setting_keys.iter().any(|key| key == "recordScreen"), "another computer asks its own user");
    }

    #[test]
    fn calls_and_events_are_noticed_until_the_user_switches_that_off() {
        let file = tmp("calls");
        std::fs::write(&file, r#"{"__v":4,"answerLength":"short"}"#).unwrap();
        let store = SettingsStore::new(file.clone(), meta());
        let is = |s: Settings| (s.notice_calls, s.remind_events, s.ignored_programs);
        assert_eq!(is(store.get()), (true, true, vec![]));
        store.update(&json!({ "noticeCalls": false, "remindEvents": false, "ignoredPrograms": ["zoom", 7, "discord"] }), Origin::Local);
        assert_eq!(is(SettingsStore::new(file, meta()).get()), (false, false, vec!["zoom".into(), "discord".into()]));
        for ours in ["noticeCalls", "remindEvents", "ignoredPrograms"] {
            assert!(!SHARED.cloud_setting_keys.iter().any(|key| key == ours), "another computer has other programs and calendars");
        }
    }

    #[test]
    fn the_calendars_that_are_left_out_are_kept_on_this_computer() {
        let file = tmp("calendars");
        let store = SettingsStore::new(file.clone(), meta());
        assert!(store.get().calendars_left_out.is_empty());
        let calendar = |id: &str| json!({ "ids": [id], "title": "Ev", "account": "iCloud", "beside": ["x"] });
        store.update(&json!({ "calendarsLeftOut": [calendar("a"), 7, calendar("b"), { "ids": ["c"] }] }), Origin::Local);
        let kept = SettingsStore::new(file, meta()).get().calendars_left_out;
        assert_eq!(serde_json::to_value(kept).unwrap(), json!([calendar("a"), calendar("b")]));
        assert!(normalize(&json!({ "calendarsLeftOut": "a" })).calendars_left_out.is_empty());
        for ours in ["calendarsLeftOut", "calendarConnected"] {
            assert!(!SHARED.cloud_setting_keys.iter().any(|key| key == ours), "another one has other calendars");
        }
    }
}
