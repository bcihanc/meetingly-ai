//! Constants shared with the TypeScript code, exported from shared/*.ts by scripts/export-shared.ts into
//! generated/shared.json (one source of truth while both apps exist). Re-run that script after changing them.

use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::LazyLock;

#[derive(Deserialize, Clone, Debug)]
pub struct Language {
    pub code: String,
    pub name: String,
    pub deepgram: String,
    pub asr: String,
    pub instruction: String,
    #[serde(default)]
    pub aloud: Option<String>,
    #[serde(default)]
    pub missing: Option<String>,
}

impl Language {
    /// The instruction for words that somebody says, and not reads.
    pub fn said_aloud(&self) -> String {
        [Some(&self.instruction), self.aloud.as_ref()].into_iter().flatten().cloned().collect::<Vec<_>>().join(" ")
    }
}

#[derive(Deserialize, Clone, Debug)]
pub struct AnswerLength {
    pub label: String,
    pub instruction: String,
}

#[derive(Deserialize, Clone, Debug)]
pub struct QuickAction {
    pub id: String,
    pub label: String,
    pub prompt: String,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Shared {
    pub languages: Vec<Language>,
    pub answer_format: String,
    pub answer_lengths: BTreeMap<String, AnswerLength>,
    pub answer_memory_minutes: Vec<u32>,
    default_shortcuts: DefaultShortcuts,
    pub retired_default_shortcuts: BTreeMap<String, Vec<String>>,
    pub default_system_prompt: String,
    pub legacy_default_system_prompts: Vec<String>,
    pub default_prompt: Value,
    pub default_settings: Value,
    pub quick_actions: Vec<QuickAction>,
    pub call_programs: BTreeMap<String, String>,
    pub cloud_url: String,
    pub cloud_setting_keys: Vec<String>,
    pub invoke_channels: Vec<String>,
    pub event_channels: Vec<String>,
}

#[derive(Deserialize, Debug)]
struct DefaultShortcuts {
    mac: BTreeMap<String, String>,
    other: BTreeMap<String, String>,
}

impl Shared {
    /// The keys of every action on this system, until the user changes them.
    pub fn default_shortcuts(&self) -> &BTreeMap<String, String> {
        self.default_shortcuts_on(cfg!(target_os = "macos"))
    }

    pub fn default_shortcuts_on(&self, mac: bool) -> &BTreeMap<String, String> {
        if mac { &self.default_shortcuts.mac } else { &self.default_shortcuts.other }
    }
}

pub static SHARED: LazyLock<Shared> =
    LazyLock::new(|| serde_json::from_str(include_str!("../generated/shared.json")).expect("generated/shared.json is valid"));

/// The language with this code, English when unknown (getLanguage in shared/types.ts).
pub fn language(code: &str) -> &'static Language {
    SHARED.languages.iter().find(|l| l.code == code).unwrap_or(&SHARED.languages[0])
}

pub fn is_language(code: &str) -> bool {
    SHARED.languages.iter().any(|l| l.code == code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_the_exported_constants() {
        assert_eq!(SHARED.languages[0].code, "en");
        assert_eq!(language("ru").asr, "ru-RU");
        assert_eq!(language("xx").code, "en");
        let turkish = language("tr");
        assert!(turkish.said_aloud().starts_with(&turkish.instruction) && turkish.said_aloud().contains("yapıyoruz") && !turkish.instruction.contains("yapıyoruz"));
        assert_eq!(language("de").said_aloud(), language("de").instruction);
        assert_eq!(SHARED.default_shortcuts().len(), 10);
        assert!(SHARED.legacy_default_system_prompts.len() >= 4);
        assert!(SHARED.invoke_channels.iter().any(|c| c == "settings:get"));
    }
}
