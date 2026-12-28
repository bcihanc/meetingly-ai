//! The suggestions rail (port of electron/services/suggestions.ts): while listening, reads the transcript every so
//! often and offers questions to ask the AI with one click, plus fixed quick actions. Never blocks chat.
//! Unlike 1.3.3, a refusal that won't pass by itself (a daily or listening limit, signed out) stops the automatic
//! runs until the session ends instead of retrying every minute (one user sent 102 refused requests in 2 hours).
//!
//! Events: "state" (SuggestionsState)

use crate::chat::ChatService;
use crate::events::Events;
use crate::i18n::{lower, t};
use crate::llm::{ai_ready, describe_relay_error, Chat, Message, Task};
use crate::meetings::now_ms;
use crate::settings::SettingsStore;
use crate::shared::SHARED;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_ITEMS: usize = 4;
const MAX_CHARS: usize = 140;
/// The request holds at least this much of the transcript (see SessionView::recent_transcript).
const TRANSCRIPT_FLOOR_CHARS: usize = 3000;
const MAX_CONTEXT_CHARS: usize = 500;
const RECENT_CHARS: usize = 600;
const DEBOUNCE_MS: u64 = 2000;
const MIN_INTERVAL_MS: f64 = 20_000.0;
const FIRST_RUN_CHARS: usize = 80;
const GROWTH_CHARS: usize = 120;
const BACKOFF_MS: f64 = 60_000.0;
/// Refusals that won't pass during this session: no more automatic runs until it ends.
const STOP_CODES: [&str; 5] = ["daily_limit", "listening_limit", "account_required", "network_limit", "week_answers_limit"];

const SUGGEST_PROMPT: &str = include_str!("../generated/suggest-prompt.txt");

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub id: String,
    pub text: String,
}

#[derive(Default)]
struct State {
    topic: String,
    context: String,
    items: Vec<Suggestion>,
    used: HashSet<String>,
    updating: bool,
    again: bool,
    timer: u64,
    last_run_at: f64,
    seen_chars: usize,
    failed_at: f64,
    /// Why the last run failed, for the rail. Only the page gets it, because it can hold the server's words.
    error: Option<String>,
    stopped: bool,
    generation: u64,
}

pub trait TranscriptSource: Send + Sync {
    /// The whole transcript: its growth decides when to ask again.
    fn transcript_text(&self) -> String;
    /// What goes into the request (see SessionView::recent_transcript).
    fn recent_transcript(&self, minutes: u32, min_chars: usize) -> String;
}

pub struct SuggestionService {
    settings: Arc<SettingsStore>,
    llm: Arc<dyn Chat>,
    session: Arc<dyn TranscriptSource>,
    chat: Arc<ChatService>,
    state: Mutex<State>,
    pub events: Events,
}

fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn key(text: &str) -> String {
    lower(&squash(text))
}

fn take_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Reads the model's JSON reply, tolerating code fences and prose around it. None when unreadable.
pub fn parse_suggestions(text: &str) -> Option<(String, String, Vec<String>)> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    if end <= start {
        return None;
    }
    let data: Value = serde_json::from_str(&text[start..=end]).ok()?;
    let list = data.get("questions")?.as_array()?;
    let mut seen = HashSet::new();
    let mut questions = vec![];
    for q in list {
        let Some(q) = q.as_str() else { continue };
        let t = squash(q);
        if t.is_empty() || !seen.insert(key(&t)) {
            continue;
        }
        questions.push(if t.chars().count() > MAX_CHARS { format!("{}…", take_chars(&t, MAX_CHARS - 1)) } else { t });
        if questions.len() == MAX_ITEMS {
            break;
        }
    }
    let topic = data["topic"].as_str().map(|s| take_chars(&squash(s), 60)).unwrap_or_default();
    let context = data["context"].as_str().map(|s| take_chars(&squash(s), MAX_CONTEXT_CHARS)).unwrap_or_default();
    Some((topic, context, questions))
}

/// New list, keeping the id of every question that was already there so the rail does not flicker.
pub fn merge_suggestions(previous: &[Suggestion], questions: Vec<String>) -> Vec<Suggestion> {
    questions
        .into_iter()
        .map(|text| {
            let id = previous.iter().find(|s| key(&s.text) == key(&text)).map(|s| s.id.clone()).unwrap_or_else(|| format!("q{}", crate::chat::new_id()));
            Suggestion { id, text }
        })
        .collect()
}

impl SuggestionService {
    pub fn new(settings: Arc<SettingsStore>, llm: Arc<dyn Chat>, session: Arc<dyn TranscriptSource>, chat: Arc<ChatService>) -> Arc<SuggestionService> {
        Arc::new(SuggestionService { settings, llm, session, chat, state: Mutex::new(State::default()), events: Events::default() })
    }

    pub fn state(&self) -> Value {
        let s = self.state.lock().unwrap();
        let mut state = json!({ "topic": s.topic, "items": s.items, "updating": s.updating });
        if let Some(error) = &s.error {
            state["error"] = json!(error);
        }
        state
    }

    fn enabled(&self) -> bool {
        let settings = self.settings.get();
        settings.suggestions && ai_ready(&settings)
    }

    /// A finished utterance from either side.
    pub fn on_utterance(self: &Arc<Self>) {
        if !self.enabled() {
            return;
        }
        let updating = {
            let mut s = self.state.lock().unwrap();
            if s.updating {
                s.again = true;
            }
            s.updating
        };
        if !updating {
            self.schedule(DEBOUNCE_MS);
        }
    }

    /// The refresh button: ask now, whatever the interval (also after a limit stopped the automatic runs).
    pub async fn refresh(self: Arc<Self>) {
        self.state.lock().unwrap().timer += 1;
        self.run(true).await;
    }

    /// The session ended: forget everything.
    pub fn reset(&self) {
        {
            let mut s = self.state.lock().unwrap();
            s.timer += 1;
            // Also when there is nothing to forget: a run may have read the transcript and not said so yet.
            s.generation += 1;
            if s.topic.is_empty() && s.items.is_empty() && !s.updating && s.seen_chars == 0 && !s.stopped && s.error.is_none() {
                return;
            }
            *s = State { generation: s.generation, timer: s.timer, ..Default::default() };
        }
        self.emit_state();
    }

    /// Ask a suggestion or a quick action; the answer streams into chat. False when chat is busy.
    pub fn use_item(self: &Arc<Self>, id: &str) -> bool {
        if self.chat.is_busy() {
            return false;
        }
        if let Some(action) = SHARED.quick_actions.iter().find(|a| a.id == id) {
            // A recap is of the whole meeting, as far as the longest memory goes.
            let minutes = (action.id == "recap").then_some(60);
            tauri::async_runtime::spawn(self.chat.clone().ask(t(&action.label), Some(action.prompt.clone()), minutes));
            return true;
        }
        let item = {
            let mut s = self.state.lock().unwrap();
            let Some(pos) = s.items.iter().position(|x| x.id == id) else { return false };
            let item = s.items.remove(pos);
            s.used.insert(key(&item.text));
            item
        };
        self.emit_state();
        tauri::async_runtime::spawn(self.chat.clone().send(item.text, None));
        true
    }

    fn schedule(self: &Arc<Self>, delay_ms: u64) {
        let ticket = {
            let mut s = self.state.lock().unwrap();
            s.timer += 1;
            s.timer
        };
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            if me.state.lock().unwrap().timer == ticket {
                me.run(false).await;
            }
        });
    }

    fn run(self: Arc<Self>, force: bool) -> futures_util::future::BoxFuture<'static, ()> {
        Box::pin(async move {
            if !self.enabled() {
                return;
            }
            // Read before the transcript: a session that ends from here on stops the run.
            let generation = self.state.lock().unwrap().generation;
            let transcript = self.session.transcript_text();
            let recent = self.session.recent_transcript(self.settings.get().answer_memory_minutes, TRANSCRIPT_FLOOR_CHARS);
            let since = {
                let mut s = self.state.lock().unwrap();
                if s.generation != generation {
                    return;
                }
                if s.updating {
                    s.again = true;
                    return;
                }
                if transcript.trim().is_empty() {
                    return;
                }
                if !force {
                    if s.stopped {
                        return;
                    }
                    let grown = transcript.len().saturating_sub(s.seen_chars);
                    if grown < (if s.last_run_at == 0.0 { FIRST_RUN_CHARS } else { GROWTH_CHARS }) {
                        return;
                    }
                    let wait = (s.last_run_at + MIN_INTERVAL_MS).max(s.failed_at + BACKOFF_MS) - now_ms();
                    if wait > 0.0 {
                        drop(s);
                        self.schedule(wait as u64);
                        return;
                    }
                }
                let since = s.seen_chars;
                s.updating = true;
                s.again = false;
                s.last_run_at = now_ms();
                s.seen_chars = transcript.len();
                s.stopped = false;
                since
            };
            self.emit_state();
            // What was added since the last run. The window ends like the transcript does.
            let new_chars = transcript.get(since..).map_or(0, |new| new.chars().count());
            let messages = self.messages(&recent, new_chars);
            if self.state.lock().unwrap().generation != generation {
                return;
            }
            let result = self.llm.chat(messages, None, Task::Suggest, None).await;
            {
                let mut s = self.state.lock().unwrap();
                if s.generation != generation {
                    return;
                }
                s.error = None;
                match result {
                    Ok(res) => {
                        match parse_suggestions(&res.text) {
                            Some((topic, context, questions)) => {
                                if !topic.is_empty() {
                                    s.topic = topic;
                                }
                                if !context.is_empty() {
                                    s.context = context;
                                }
                                let fresh: Vec<String> = questions.into_iter().filter(|q| !s.used.contains(&key(q))).collect();
                                s.items = merge_suggestions(&s.items, fresh);
                            }
                            None => {
                                crate::warn!("suggestions", "unreadable reply of {} characters", res.text.chars().count());
                                s.error = Some(t("The model wrote no usable questions. Try again, or use another model."));
                            }
                        }
                        s.failed_at = 0.0;
                    }
                    Err(err) => {
                        s.failed_at = now_ms();
                        if STOP_CODES.contains(&err.code()) {
                            s.stopped = true;
                        }
                        crate::warn!("suggestions", "failed: {}", err.for_log());
                        s.error = Some(describe_relay_error(&err));
                    }
                }
                s.updating = false;
            }
            self.emit_state();
            let again = {
                let mut s = self.state.lock().unwrap();
                std::mem::take(&mut s.again)
            };
            if again {
                self.schedule(DEBOUNCE_MS);
            }
        })
    }

    /// The last `new_chars` characters of `recent` are marked as new.
    fn messages(&self, recent: &str, new_chars: usize) -> Vec<Message> {
        let notes = self.settings.active_prompt().notes.unwrap_or_default();
        let mut system = vec![SUGGEST_PROMPT.trim_end().to_string()];
        if !notes.trim().is_empty() {
            system.push(format!("Background about the user:\n{}", notes.trim()));
        }
        system.push(format!("Write the topic, the context and the questions, but not the JSON keys, in the language and the manner that this asks for: {}", self.llm.language_instruction(None)));

        let chars: Vec<char> = recent.chars().collect();
        // Nothing new (a refresh): the end of it counts as new.
        let marked = if new_chars == 0 { RECENT_CHARS } else { new_chars };
        let split = chars.len().saturating_sub(marked);
        let earlier: String = chars[..split].iter().collect::<String>().trim().to_string();
        let new_text: String = chars[split..].iter().collect::<String>().trim().to_string();
        let answered: Vec<String> = {
            let history = self.chat.session_history();
            let users: Vec<_> = history.into_iter().filter(|m| m.role == "user").collect();
            users[users.len().saturating_sub(4)..].iter().map(|m| format!("- {}", take_chars(&m.text, 160))).collect()
        };
        let s = self.state.lock().unwrap();
        let mut parts = vec![
            format!("What you know so far: {}", if s.context.is_empty() { "(nothing yet)" } else { &s.context }),
            format!("Your earlier suggestions:\n{}", if s.items.is_empty() { "(none)".to_string() } else { s.items.iter().map(|x| format!("- {}", x.text)).collect::<Vec<_>>().join("\n") }),
        ];
        if !answered.is_empty() {
            parts.push(format!("Already answered on screen:\n{}", answered.join("\n")));
        }
        if !earlier.is_empty() {
            parts.push(format!("Transcript, earlier part:\n{earlier}"));
        }
        parts.push(format!("Transcript, NEW since your last suggestions:\n{new_text}"));
        vec![Message::new("system", system.join("\n\n")), Message::new("user", parts.join("\n\n"))]
    }

    fn emit_state(&self) {
        self.events.emit("state", &self.state());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{ChatDeps, SessionView, Utterance};
    use crate::llm::{LlmError, LlmResult, OnChunk};
    use crate::settings::{Meta, Origin};
    use tokio_util::sync::CancellationToken;

    #[test]
    fn reads_json_with_prose_dedupes_and_caps() {
        let (topic, context, q) = parse_suggestions("Sure! ```json\n{\"topic\":\"  Kafka  basics \",\"context\":\"Hiring for data\",\"questions\":[\"What is Kafka?\",\"what is  kafka?\",3,\"How do partitions work?\",\"A\",\"B\",\"C\"]}\n```").unwrap();
        assert_eq!(topic, "Kafka basics");
        assert_eq!(context, "Hiring for data");
        assert_eq!(q, vec!["What is Kafka?", "How do partitions work?", "A", "B"]);
        assert!(parse_suggestions("no json here").is_none());
        assert!(parse_suggestions("{\"topic\":\"x\"}").is_none());
    }

    #[test]
    fn the_prompt_names_the_language_and_keeps_the_keys_that_are_read() {
        let (service, _chat, fake) = setup();
        *fake.language.lock().unwrap() = crate::shared::language("tr").instruction.clone();
        let system = service.messages("Them: Bir bakabilir misiniz", 0)[0].content.clone();
        assert!(system.contains("Respond in Turkish (Türkçe): natural"), "{system}");
        assert!(system.contains(r#"English keys: {"topic": "...", "context": "...", "questions": ["...", "..."]}"#), "{system}");
    }

    #[test]
    fn merging_keeps_ids_of_questions_already_shown() {
        let prev = vec![Suggestion { id: "q1".into(), text: "What is Kafka?".into() }];
        let next = merge_suggestions(&prev, vec!["what is kafka?".into(), "New one?".into()]);
        assert_eq!(next[0].id, "q1");
        assert_ne!(next[1].id, "q1");
    }

    /// The AI and the session in one: records each request, and runs `on_read` whenever the transcript is read.
    #[derive(Default)]
    struct Fake {
        sent: Mutex<Vec<String>>,
        /// The whole transcript and the window of it, when a test says; otherwise one short line for both.
        said: Mutex<Option<(String, String)>>,
        /// The (minutes, floor) of every window read.
        asked: Mutex<Vec<(u32, usize)>>,
        on_read: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
        /// The sentence that names the answer language.
        language: Mutex<String>,
        /// What the next request gets, when a test says.
        next: Mutex<Option<Result<LlmResult, LlmError>>>,
    }

    #[async_trait::async_trait]
    impl Chat for Fake {
        async fn chat(&self, messages: Vec<Message>, _c: Option<OnChunk>, _t: Task, _x: Option<CancellationToken>) -> Result<LlmResult, LlmError> {
            self.sent.lock().unwrap().push(messages.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n"));
            self.next.lock().unwrap().take().unwrap_or_else(|| Ok(LlmResult { text: "{\"questions\":[]}".into(), tokens: 1 }))
        }
        async fn vision(&self, _b: &str, _p: &str, _s: Option<&str>) -> Result<LlmResult, LlmError> {
            Ok(LlmResult::default())
        }
        fn language_instruction(&self, _code: Option<&str>) -> String {
            self.language.lock().unwrap().clone()
        }
    }

    impl TranscriptSource for Fake {
        fn transcript_text(&self) -> String {
            if let Some(f) = self.on_read.lock().unwrap().as_ref() {
                f();
            }
            self.said.lock().unwrap().as_ref().map_or_else(|| "Them: The salary is confidential".into(), |s| s.0.clone())
        }
        fn recent_transcript(&self, minutes: u32, min_chars: usize) -> String {
            self.asked.lock().unwrap().push((minutes, min_chars));
            self.said.lock().unwrap().as_ref().map_or_else(|| "Them: The salary is confidential".into(), |s| s.1.clone())
        }
    }

    impl SessionView for Fake {
        fn recent_transcript(&self, minutes: u32, min_chars: usize) -> String {
            self.asked.lock().unwrap().push((minutes, min_chars));
            String::new()
        }
        fn last_utterance(&self) -> Option<Utterance> {
            None
        }
        fn is_idle(&self) -> bool {
            false
        }
    }

    fn setup() -> (Arc<SuggestionService>, Arc<ChatService>, Arc<Fake>) {
        let dir = std::env::temp_dir().join(format!("meetingly-suggest-{}-{}", std::process::id(), crate::chat::new_id()));
        let settings = Arc::new(SettingsStore::new(dir.join("settings.json"), Meta { version: "1".into(), platform: "darwin".into(), locale: "en".into() }));
        settings.update(&json!({ "ownKey": { "baseUrl": "http://localhost", "model": "m", "key": "" }, "suggestions": true }), Origin::Local);
        let fake = Arc::new(Fake::default());
        let chat = ChatService::new(ChatDeps {
            settings: settings.clone(),
            llm: fake.clone(),
            session: fake.clone(),
            capture: Arc::new(|| Box::pin(async { Err("no screen".into()) })),
            hide_for_capture: None,
            can_auto_answer: None,
            documents: None,
        });
        (SuggestionService::new(settings, fake.clone(), fake.clone(), chat.clone()), chat, fake)
    }

    #[tokio::test]
    async fn a_run_that_fails_says_why_until_the_next_one_or_the_end() {
        let (suggestions, _chat, fake) = setup();
        let run = |next: Result<LlmResult, LlmError>| {
            *fake.next.lock().unwrap() = Some(next);
            suggestions.clone().refresh()
        };
        let good = || Ok(LlmResult { text: "{\"questions\":[\"Why?\"]}".into(), tokens: 1 });
        run(Err(LlmError { own_key: true, ..LlmError::message("localhost:11434 is not answering. Is the server running?") })).await;
        assert_eq!(suggestions.state(), json!({ "topic": "", "items": [], "updating": false, "error": "localhost:11434 is not answering. Is the server running?" }));
        run(good()).await;
        assert_eq!((suggestions.state().get("error"), suggestions.state()["items"].as_array().unwrap().len()), (None, 1));
        run(Ok(LlmResult { text: "I would ask about the price.".into(), tokens: 1 })).await;
        assert_eq!(suggestions.state()["error"], "The model wrote no usable questions. Try again, or use another model.");
        assert_eq!(suggestions.state()["items"].as_array().unwrap().len(), 1, "the ones from before stay");
        suggestions.reset();
        assert_eq!(suggestions.state(), json!({ "topic": "", "items": [], "updating": false }));
    }

    #[tokio::test]
    async fn only_questions_of_this_session_count_as_answered() {
        let (suggestions, chat, fake) = setup();
        chat.clone().send("old question".into(), None).await;
        chat.begin_session();
        chat.clone().send("new question".into(), None).await;
        suggestions.refresh().await;
        let sent = fake.sent.lock().unwrap().last().unwrap().clone();
        assert!(sent.contains("Already answered on screen:\n- new question") && !sent.contains("old question"), "{sent}");
    }

    #[tokio::test]
    async fn a_session_that_ends_before_the_request_goes_out_sends_nothing() {
        // Right after the transcript was read, before anything else is known about the session.
        let (suggestions, _chat, fake) = setup();
        let s = suggestions.clone();
        *fake.on_read.lock().unwrap() = Some(Box::new(move || s.reset()));
        suggestions.clone().refresh().await;
        assert_eq!(fake.sent.lock().unwrap().len(), 0);
        assert_eq!(suggestions.state()["updating"], false);

        // While the windows are told that a request is about to go.
        let (suggestions, _chat, fake) = setup();
        let s = suggestions.clone();
        suggestions.events.on("state", move |state| {
            if state["updating"] == true {
                s.reset();
            }
        });
        suggestions.clone().refresh().await;
        assert_eq!(fake.sent.lock().unwrap().len(), 0);
        assert_eq!(suggestions.state()["updating"], false);
    }

    #[tokio::test]
    async fn the_request_holds_the_window_and_marks_what_was_added_to_the_transcript() {
        let (suggestions, _chat, fake) = setup();
        suggestions.settings.update(&json!({ "answerMemoryMinutes": 45 }), Origin::Local);
        let say = |full: &str, recent: &str| *fake.said.lock().unwrap() = Some((full.into(), recent.into()));
        let last = || fake.sent.lock().unwrap().last().unwrap().clone();
        // The window is much shorter than the transcript, and the letters take two bytes each.
        let full = format!("Them: {}", "ğüşiöç ".repeat(200));
        say(&full, "Them: ilk çeyrek görüşüldü");
        suggestions.clone().refresh().await;
        assert_eq!(*fake.asked.lock().unwrap(), [(45, 3000)]);
        assert!(last().ends_with("NEW since your last suggestions:\nThem: ilk çeyrek görüşüldü"), "{}", last());

        let grown = format!("{full}şimdi bütçe çıktı");
        say(&grown, "Them: ilk çeyrek görüşüldü şimdi bütçe çıktı");
        suggestions.clone().refresh().await;
        assert!(last().contains("Transcript, earlier part:\nThem: ilk çeyrek görüşüldü\n"), "{}", last());
        assert!(last().ends_with("NEW since your last suggestions:\nşimdi bütçe çıktı"), "{}", last());

        // Nothing added: the end of the window counts as new.
        let long = format!("Them: {}{}", "a".repeat(100), "ö".repeat(600));
        say(&grown, &long);
        suggestions.clone().refresh().await;
        assert!(last().ends_with(&format!("NEW since your last suggestions:\n{}", "ö".repeat(600))), "{}", last());
    }

    #[tokio::test]
    async fn the_recap_looks_back_an_hour_and_the_other_quick_actions_use_the_setting() {
        let (suggestions, chat, fake) = setup();
        suggestions.settings.update(&json!({ "answerMemoryMinutes": 10 }), Origin::Local);
        for (action, minutes) in [("say", 10), ("ask", 10), ("recap", 60)] {
            assert!(suggestions.use_item(action));
            for _ in 0..500 {
                if !fake.asked.lock().unwrap().is_empty() && !chat.is_busy() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert_eq!(std::mem::take(&mut *fake.asked.lock().unwrap()), [(minutes, 4000)], "{action}");
        }
    }

    #[test]
    fn the_prompt_is_the_typescript_one() {
        assert!(SUGGEST_PROMPT.contains("Suggest up to 4"));
        assert!(SUGGEST_PROMPT.contains("Reply with JSON only"));
    }
}
