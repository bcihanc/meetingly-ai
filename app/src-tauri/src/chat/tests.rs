//! Port of tests/chat-auto.test.ts and tests/chat.test.ts: the answering code with a fake AI. Every call is
//! recorded with what it was asked, and answers when the test says.

use super::*;
use crate::llm::LlmResult;
use crate::shared::language;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

struct Call {
    heard: String,
    task: Task,
    cancel: Option<CancellationToken>,
    messages: Vec<Message>,
    tx: Option<oneshot::Sender<Result<LlmResult, LlmError>>>,
    on_chunk: Option<OnChunk>,
}

#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<Call>>,
    vision_text: Mutex<String>,
    vision_system: Mutex<String>,
}

#[async_trait::async_trait]
impl Chat for Fake {
    async fn chat(&self, messages: Vec<Message>, on_chunk: Option<OnChunk>, task: Task, cancel: Option<CancellationToken>) -> Result<LlmResult, LlmError> {
        static HEARD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?s)Heard in the meeting: "(.*?)"\n"#).unwrap());
        let ask = messages.last().map(|m| m.content.clone()).unwrap_or_default();
        let heard = HEARD.captures(&ask).map(|c| c[1].to_string()).unwrap_or(ask);
        let (tx, rx) = oneshot::channel();
        self.calls.lock().unwrap().push(Call { heard, task, cancel, messages, tx: Some(tx), on_chunk });
        rx.await.unwrap_or_else(|_| Err(LlmError::message("dropped")))
    }
    async fn vision(&self, _b: &str, _p: &str, s: Option<&str>) -> Result<LlmResult, LlmError> {
        *self.vision_system.lock().unwrap() = s.unwrap_or_default().to_string();
        Ok(LlmResult { text: self.vision_text.lock().unwrap().clone(), tokens: 10, ..Default::default() })
    }
    fn language(&self) -> &'static Language {
        language("en")
    }
}

struct FakeSettings {
    mode: Mutex<String>,
    length: String,
    memory: u32,
    prompt: Prompt,
}

impl ChatSettings for FakeSettings {
    fn auto_answer(&self) -> String {
        self.mode.lock().unwrap().clone()
    }
    fn answer_length(&self) -> String {
        self.length.clone()
    }
    fn memory_minutes(&self) -> u32 {
        self.memory
    }
    fn active_prompt(&self) -> Prompt {
        self.prompt.clone()
    }
}

#[derive(Default)]
struct FakeSession {
    last: Mutex<Option<Utterance>>,
    idle: AtomicBool,
    /// The (minutes, floor) of every transcript read.
    asked: Mutex<Vec<(u32, usize)>>,
}

impl SessionView for FakeSession {
    fn recent_transcript(&self, minutes: u32, min_chars: usize) -> String {
        self.asked.lock().unwrap().push((minutes, min_chars));
        String::new()
    }
    fn last_utterance(&self) -> Option<Utterance> {
        self.last.lock().unwrap().clone()
    }
    fn is_idle(&self) -> bool {
        self.idle.load(Ordering::SeqCst)
    }
}

struct H {
    chat: Arc<ChatService>,
    llm: Arc<Fake>,
    session: Arc<FakeSession>,
    shown: Arc<Mutex<Vec<ChatMessage>>>,
    allowed: Arc<AtomicBool>,
}

fn default_prompt() -> Prompt {
    serde_json::from_value(SHARED.default_prompt.clone()).unwrap()
}

fn setup(mode: &str) -> H {
    setup_with(mode, None)
}

fn setup_with(mode: &str, documents: Option<Arc<dyn Fn(&str) -> String + Send + Sync>>) -> H {
    let llm = Arc::new(Fake::default());
    let session = Arc::new(FakeSession::default());
    let allowed = Arc::new(AtomicBool::new(true));
    let a = allowed.clone();
    let chat = ChatService::new(ChatDeps {
        settings: Arc::new(FakeSettings { mode: Mutex::new(mode.into()), length: "auto".into(), memory: 30, prompt: default_prompt() }),
        llm: llm.clone(),
        session: session.clone(),
        capture: Arc::new(|| Box::pin(async { Ok(Capture { base64: "x".into(), width: 10, height: 10 }) })),
        hide_for_capture: None,
        can_auto_answer: Some(Arc::new(move || a.load(Ordering::SeqCst))),
        documents,
    });
    let shown = Arc::new(Mutex::new(vec![]));
    let sink = shown.clone();
    chat.events.on("message", move |m| sink.lock().unwrap().push(serde_json::from_value(m.clone()).unwrap()));
    H { chat, llm, session, shown, allowed }
}

impl H {
    fn them(&self, text: &str) -> Utterance {
        let u = Utterance { text: text.into(), speaker: None, channel: Some("them".into()), timestamp: now_ms() };
        *self.session.last.lock().unwrap() = Some(u.clone());
        u
    }
    /// `void chat.autoAnswer(them(text))`
    fn hear(&self, text: &str) {
        tokio::spawn(self.chat.clone().auto_answer(self.them(text)));
    }
    fn answer_last(&self) -> JoinHandle<bool> {
        tokio::spawn(self.chat.clone().answer_last())
    }
    fn send(&self, text: &str) {
        tokio::spawn(self.chat.clone().send(text.into(), None));
    }
    fn calls(&self) -> usize {
        self.llm.calls.lock().unwrap().len()
    }
    fn heard(&self, i: usize) -> String {
        self.llm.calls.lock().unwrap()[i].heard.clone()
    }
    fn last_heard(&self) -> String {
        self.llm.calls.lock().unwrap().last().unwrap().heard.clone()
    }
    fn ask(&self, i: usize) -> String {
        self.llm.calls.lock().unwrap()[i].messages.last().unwrap().content.clone()
    }
    /// Everything call `i` sent, joined.
    fn sent(&self, i: usize) -> String {
        self.llm.calls.lock().unwrap()[i].messages.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n")
    }
    fn finish(&self, i: usize, reply: &str) {
        self.finish_as(i, reply, reply);
    }
    /// The stream has shown `streamed`, and the whole reply is `reply`: the first of a model that begins inside its thinking.
    fn finish_as(&self, i: usize, streamed: &str, reply: &str) {
        let (tx, chunk) = {
            let mut calls = self.llm.calls.lock().unwrap();
            let Some(c) = calls.get_mut(i) else { return };
            (c.tx.take(), c.on_chunk.take())
        };
        if let Some(mut f) = chunk {
            f(streamed);
        }
        if let Some(tx) = tx {
            let _ = tx.send(Ok(LlmResult { text: reply.into(), tokens: 1, ..Default::default() }));
        }
    }
    fn finish_last(&self, reply: &str) {
        self.finish(self.calls() - 1, reply);
    }
    fn fail(&self, i: usize, err: LlmError) {
        let tx = self.llm.calls.lock().unwrap()[i].tx.take();
        if let Some(tx) = tx {
            let _ = tx.send(Err(err));
        }
    }
    fn fail_last(&self, err: LlmError) {
        self.fail(self.calls() - 1, err);
    }
    fn answers(&self) -> Vec<ChatMessage> {
        self.shown.lock().unwrap().iter().filter(|m| m.role == "assistant" && m.kind != "error").cloned().collect()
    }
    fn errors(&self) -> Vec<ChatMessage> {
        self.shown.lock().unwrap().iter().filter(|m| m.kind == "error").cloned().collect()
    }
}

async fn tick() {
    tokio::time::sleep(Duration::from_millis(3)).await;
}

fn refusal(code: &str, message: &str, plan: &str) -> LlmError {
    LlmError {
        status: Some(429),
        relay: Some(crate::llm::RelayError { code: code.into(), message: message.into(), plan: Some(plan.into()), limit: None, hours: Some(json!(0.5)) }),
        message: message.into(),
        ..Default::default()
    }
}

fn down() -> LlmError {
    LlmError { status: Some(503), message: "503".into(), ..Default::default() }
}

fn aborted() -> LlmError {
    LlmError { aborted: true, message: "Request was aborted.".into(), ..Default::default() }
}

#[tokio::test]
async fn the_mark_for_no_answer_is_never_shown_also_when_thinking_came_before_it() {
    let h = setup("questions");
    h.hear("The weather was nice.");
    tick().await;
    h.finish_as(0, "The user hears small talk", "[no-answer]");
    tick().await;
    assert_eq!(h.answers().iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), ["(empty reply)"]);
    assert!(!h.chat.is_busy());
}

#[tokio::test]
async fn every_kind_of_answer_looks_as_far_back_as_the_setting_says() {
    for mode in ["questions", "always"] {
        let h = setup(mode);
        let asked = || std::mem::take(&mut *h.session.asked.lock().unwrap());
        h.send("What was said?");
        tick().await;
        h.finish_last("**This.**");
        tick().await;
        assert_eq!(asked(), [(30, 4000)], "typed, {mode}");
        h.hear("What is your price?");
        tick().await;
        h.finish_last("**Ten.**");
        tick().await;
        assert_eq!(asked(), [(30, 4000)], "auto-answer, {mode}");
        let pressed = h.answer_last();
        tick().await;
        h.finish_last("**Ten.**");
        pressed.await.unwrap();
        assert_eq!(asked(), [(30, 4000)], "Answer button, {mode}");

        let recap = tokio::spawn(h.chat.clone().ask("Recap".into(), Some("Recap the conversation.".into()), Some(60)));
        tick().await;
        h.finish_last("**Recap.**");
        recap.await.unwrap();
        assert_eq!(asked(), [(60, 4000)], "its own window, {mode}");
    }
}

#[tokio::test]
async fn a_question_the_speaker_pauses_inside_is_checked_again_as_one_with_its_rest() {
    let h = setup("questions");
    h.hear("So how would you design,");
    tick().await;
    assert_eq!(h.calls(), 1);
    h.hear("a rate limiter for a public API?");
    tick().await;
    assert_eq!(h.calls(), 1);
    h.finish(0, SKIP_TOKEN);
    tick().await;
    assert_eq!(h.calls(), 2);
    assert_eq!(h.heard(1), "So how would you design, a rate limiter for a public API?");
}

#[tokio::test]
async fn three_sentences_said_one_after_another_are_joined_while_the_first_is_answered() {
    let h = setup("questions");
    h.hear("Tell me about yourself.");
    tick().await;
    h.hear("What did you build at Acme?");
    tick().await;
    h.hear("And why did you leave?");
    tick().await;
    h.finish(0, "**I am a backend engineer.**");
    tick().await;
    assert_eq!(h.calls(), 2);
    assert_eq!(h.heard(1), "What did you build at Acme? And why did you leave?");
    h.finish(1, "**I built the billing service.**");
    tick().await;
    assert_eq!(h.answers().len(), 2);
}

#[tokio::test]
async fn answer_now_during_a_check_answers_once() {
    let h = setup("questions");
    h.hear("What is Kafka?");
    tick().await;
    assert_eq!(h.calls(), 1);
    let pressed = h.answer_last();
    tick().await;
    assert_eq!(h.calls(), 2);
    h.finish(0, "**Kafka is a log.**"); // the check would have answered too: it must stay invisible
    h.finish(1, "**Kafka is a distributed log.**");
    pressed.await.unwrap();
    tick().await;
    assert_eq!(h.answers().len(), 1);
    assert_eq!(h.calls(), 2);
}

#[tokio::test]
async fn an_utterance_heard_during_an_answer_then_answer_now_for_it_gives_one_answer() {
    let h = setup("questions");
    h.send("explain kafka");
    tick().await;
    h.hear("How do consumer groups rebalance?");
    tick().await;
    assert_eq!(h.calls(), 1);
    h.finish(0, "**Kafka is a log.**");
    tick().await;
    assert_eq!(h.calls(), 2);
    let pressed = h.answer_last();
    tick().await;
    h.finish(1, "**They rebalance on membership change.**");
    h.finish(2, "**Groups rebalance when members join or leave.**");
    pressed.await.unwrap();
    tick().await;
    assert_eq!(h.answers().iter().filter(|m| m.kind == "auto").count(), 1);
}

#[tokio::test]
async fn answer_now_twice_for_the_same_utterance_answers_twice() {
    let h = setup("off");
    h.them("What is Kafka?");
    let first = h.answer_last();
    tick().await;
    h.finish(0, "**Kafka is a log.**");
    first.await.unwrap();
    let second = h.answer_last();
    tick().await;
    assert_eq!(h.calls(), 2);
    h.finish(1, "**Kafka is a log.**");
    second.await.unwrap();
    assert_eq!(h.answers().len(), 2);
}

#[tokio::test]
async fn answer_now_for_an_utterance_already_auto_answered_answers_again() {
    let h = setup("questions");
    h.hear("What is Kafka?");
    tick().await;
    h.finish(0, "**Kafka is a log.**");
    tick().await;
    assert_eq!(h.answers().len(), 1);
    let pressed = h.answer_last();
    tick().await;
    assert_eq!(h.calls(), 2);
    h.finish(1, "**Kafka is a distributed log.**");
    pressed.await.unwrap();
    assert_eq!(h.answers().len(), 2);
}

#[tokio::test]
async fn answer_now_while_the_utterance_waits_in_the_queue() {
    let h = setup("questions");
    h.send("explain kafka");
    tick().await;
    h.hear("How do consumer groups rebalance?");
    tick().await;
    h.finish(0, "**Kafka is a log.**");
    tick().await;
    assert_eq!(h.calls(), 2);
    h.finish(1, SKIP_TOKEN);
    tick().await;
    h.send("and partitions?");
    tick().await;
    h.hear("What about exactly-once delivery?");
    tick().await;
    h.finish(2, "**Partitions split a topic.**");
    tick().await;
    let before = h.calls();
    let pressed = h.answer_last();
    tick().await;
    for i in (before - 1)..h.calls() {
        h.finish(i, "**Use idempotent producers and transactions.**");
    }
    pressed.await.unwrap();
    tick().await;
    assert_eq!(h.answers().iter().filter(|m| m.kind == "auto").count(), 1);
}

#[tokio::test]
async fn answer_now_for_an_utterance_waiting_behind_a_check_is_answered_once() {
    let h = setup("questions");
    h.hear("Let me think about the next one.");
    tick().await;
    assert_eq!(h.calls(), 1);
    h.hear("How do consumer groups rebalance?");
    tick().await;
    let pressed = h.answer_last();
    tick().await;
    assert_eq!(h.calls(), 2);
    h.finish(0, SKIP_TOKEN);
    h.finish(1, "**They rebalance when members join or leave.**");
    pressed.await.unwrap();
    tick().await;
    assert_eq!(h.answers().len(), 1);
    assert_eq!(h.calls(), 2);
}

#[tokio::test]
async fn the_same_words_heard_again_right_after_their_answer_are_not_sent_again() {
    let h = setup("questions");
    h.hear("Why should we hire you?");
    tick().await;
    h.finish(0, "**Because I ship.**");
    tick().await;
    h.hear("why should we hire you");
    tick().await;
    assert_eq!(h.calls(), 1);
    assert_eq!(h.answers().len(), 1);
    h.hear("Why should we promote you?");
    tick().await;
    assert_eq!(h.calls(), 2);
}

#[tokio::test]
async fn tells_the_ai_when_the_speaker_stopped_mid_sentence_and_only_then() {
    let h = setup("questions");
    h.hear("So how would you design,");
    tick().await;
    assert!(h.ask(0).contains("no punctuation at the end"));
    h.finish(0, SKIP_TOKEN);
    tick().await;
    h.hear("a rate limiter for a public API?");
    tick().await;
    assert_eq!(h.heard(1), "So how would you design, a rate limiter for a public API?");
    assert!(!h.ask(1).contains("no punctuation at the end"));
}

#[tokio::test]
async fn a_half_sentence_is_not_carried_on_after_it_was_answered_or_when_complete() {
    let h = setup("questions");
    h.hear("So how would you design,");
    tick().await;
    h.finish(0, "**I would start with the requirements.**");
    tick().await;
    h.hear("What is Kafka?");
    tick().await;
    assert_eq!(h.heard(1), "What is Kafka?");
    h.finish(1, SKIP_TOKEN);
    tick().await;
    h.hear("And what about Redis?");
    tick().await;
    assert_eq!(h.heard(2), "And what about Redis?");
}

#[tokio::test]
async fn a_short_rest_of_an_unfinished_sentence_is_checked_with_it() {
    let h = setup("questions");
    h.hear("UDP");
    tick().await;
    assert_eq!(h.calls(), 0);
    h.hear("explain the difference between TCP and");
    tick().await;
    h.finish(0, SKIP_TOKEN);
    tick().await;
    h.hear("UDP");
    tick().await;
    assert_eq!(h.calls(), 2);
    assert_eq!(h.heard(1), "explain the difference between TCP and UDP");
}

#[tokio::test]
async fn a_failing_check_tells_the_user_once_why_hands_free_answers_stopped() {
    let h = setup("questions");
    for text in ["What is Kafka?", "And what is a partition?", "How do offsets work?"] {
        h.hear(text);
        tick().await;
        h.fail_last(refusal("daily_limit", "Today's usage limit is reached. It resets at midnight UTC.", "pro"));
        tick().await;
    }
    let errors = h.errors();
    assert_eq!(errors.len(), 1);
    assert!(errors[0].text.contains("Auto-answer is not working right now."));
    assert!(errors[0].text.contains("usage limit"));
}

#[tokio::test]
async fn server_trouble_is_said_after_three_failures_in_a_row_and_a_working_check_resets_the_count() {
    let h = setup("questions");
    let steps = [("What is Kafka?", true), ("And what is a partition?", true), ("Nice weather today.", false), ("How do offsets work?", true), ("What is a consumer group?", true)];
    for (text, fail) in steps {
        h.hear(text);
        tick().await;
        if fail {
            h.fail_last(down());
        } else {
            h.finish_last(SKIP_TOKEN);
        }
        tick().await;
    }
    assert_eq!(h.errors().len(), 0);
    h.hear("And what is a broker?");
    tick().await;
    h.fail_last(down());
    tick().await;
    assert_eq!(h.errors().len(), 1);
    assert!(h.errors()[0].text.contains("Auto-answer is not working right now."));
}

#[tokio::test]
async fn never_reports_busy_or_slow_down_and_says_paused_once_for_the_listening_limit() {
    let h = setup("questions");
    for code in ["busy", "rate_limit", "busy", "rate_limit"] {
        h.hear(&format!("Question about {code} number {}?", h.calls()));
        tick().await;
        h.fail_last(refusal(code, "x", "free"));
        tick().await;
    }
    assert_eq!(h.errors().len(), 0);
    h.hear("What is Kafka?");
    tick().await;
    h.fail_last(refusal("listening_limit", "Live suggestions and auto-answer are paused: today's 0.5 hours are used up.", "free"));
    tick().await;
    let errors = h.errors();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].text.matches("paused").count(), 1);
}

#[tokio::test]
async fn the_short_rest_arriving_while_the_half_is_checked_is_not_lost() {
    let h = setup("questions");
    h.hear("explain the difference between TCP and");
    tick().await;
    h.hear("UDP");
    tick().await;
    assert_eq!(h.calls(), 1);
    h.finish(0, SKIP_TOKEN);
    tick().await;
    assert_eq!(h.calls(), 2);
    assert_eq!(h.heard(1), "explain the difference between TCP and UDP");
}

#[tokio::test]
async fn a_short_utterance_during_a_check_that_answers_is_dropped() {
    let h = setup("questions");
    h.hear("so what is Kafka");
    tick().await;
    h.hear("Hm.");
    tick().await;
    h.finish(0, "**Kafka is a log.**");
    tick().await;
    assert_eq!(h.calls(), 1);
    assert_eq!(h.answers().len(), 1);
}

#[tokio::test]
async fn clearing_the_chat_forgets_what_was_just_answered() {
    let h = setup("questions");
    h.hear("What is Kafka?");
    tick().await;
    h.finish(0, "**Kafka is a log.**");
    tick().await;
    h.chat.clear();
    h.hear("What is Kafka?");
    tick().await;
    assert_eq!(h.calls(), 2);
}

#[tokio::test]
async fn a_half_sentence_answered_with_answer_now_is_not_glued_onto_the_next() {
    let h = setup("questions");
    h.hear("so how would you design a rate limiter");
    tick().await;
    let pressed = h.answer_last();
    tick().await;
    h.fail(0, aborted());
    h.finish(1, "**A token bucket in Redis.**");
    pressed.await.unwrap();
    tick().await;
    h.hear("What is Kafka?");
    tick().await;
    assert_eq!(h.last_heard(), "What is Kafka?");
}

#[tokio::test]
async fn a_cancelled_check_ending_quietly_with_half_a_reply_shows_and_holds_nothing() {
    let h = setup("questions");
    h.hear("so how would you design a rate limiter");
    tick().await;
    let pressed = h.answer_last();
    tick().await;
    h.finish(0, "[no-");
    h.finish(1, "**A token bucket in Redis.**");
    pressed.await.unwrap();
    tick().await;
    let texts: Vec<String> = h.chat.history().into_iter().filter(|m| m.role == "assistant").map(|m| m.text).collect();
    assert_eq!(texts, vec!["**A token bucket in Redis.**".to_string()]);
    h.hear("What is Kafka?");
    tick().await;
    assert_eq!(h.last_heard(), "What is Kafka?");
}

#[tokio::test]
async fn a_half_sentence_whose_check_failed_is_not_held() {
    let h = setup("questions");
    h.hear("so how would you design");
    tick().await;
    h.fail(0, down());
    tick().await;
    h.hear("What is Kafka?");
    tick().await;
    assert_eq!(h.last_heard(), "What is Kafka?");
}

#[tokio::test]
async fn a_check_overridden_by_answer_now_is_cancelled_not_left_running() {
    let h = setup("questions");
    h.hear("What is Kafka?");
    tick().await;
    let cancel0 = h.llm.calls.lock().unwrap()[0].cancel.clone().expect("a check can be cancelled");
    assert!(!cancel0.is_cancelled());
    let pressed = h.answer_last();
    tick().await;
    assert!(cancel0.is_cancelled());
    assert!(h.llm.calls.lock().unwrap()[1].cancel.is_none(), "the visible answer is not cancelled this way");
    assert_eq!(h.llm.calls.lock().unwrap()[1].task, Task::Answer);
    h.fail(0, aborted());
    h.finish(1, "**Kafka is a log.**");
    pressed.await.unwrap();
    tick().await;
    assert_eq!(h.answers().len(), 1);
    assert_eq!(h.errors().len(), 0);
}

#[tokio::test]
async fn always_mode_answers_every_utterance_fragments_included() {
    let h = setup("always");
    h.hear("Okay, so.");
    tick().await;
    h.finish(0, "**Sure.**");
    tick().await;
    h.hear("Let's talk about Kafka.");
    tick().await;
    h.finish(1, "**Kafka is a log.**");
    tick().await;
    assert_eq!(h.answers().len(), 2);
}

#[tokio::test]
async fn a_screen_analysis_is_not_blocked_by_a_check_still_deciding() {
    let h = setup("questions");
    *h.llm.vision_text.lock().unwrap() = "A code editor with a failing test.".into();
    h.hear("We moved the standup to Thursday.");
    tick().await;
    let shot = h.chat.clone().screenshot(None).await.unwrap();
    assert!(shot["text"].as_str().unwrap().contains("code editor"));
    h.finish(0, SKIP_TOKEN);
    tick().await;
    let kinds: Vec<String> = h.chat.history().into_iter().map(|m| m.kind).collect();
    assert_eq!(kinds, vec!["screenshot".to_string()]);
}

#[tokio::test]
async fn never_auto_answers_the_users_own_microphone() {
    let h = setup("always");
    let u = Utterance { text: "What is Kafka, I would say it is a log".into(), speaker: None, channel: Some("you".into()), timestamp: now_ms() };
    h.chat.clone().auto_answer(u).await;
    assert_eq!(h.calls(), 0);
}

#[tokio::test]
async fn asks_nothing_when_the_plan_has_no_auto_answer() {
    let h = setup("questions");
    h.allowed.store(false, Ordering::SeqCst);
    h.hear("So, what is Kafka used for?");
    tick().await;
    assert_eq!(h.calls(), 0);
    h.allowed.store(true, Ordering::SeqCst);
    h.hear("So, what is Kafka used for?");
    tick().await;
    assert_eq!(h.calls(), 1);
}

#[tokio::test]
async fn a_new_session_sends_none_of_the_earlier_messages() {
    let h = setup("off");
    h.send("old question");
    tick().await;
    h.finish(0, "old answer");
    tick().await;
    h.send("follow-up");
    tick().await;
    assert!(h.sent(1).contains("old question") && h.sent(1).contains("old answer"), "one session keeps its context");
    h.finish(1, "more");
    tick().await;

    h.chat.begin_session();
    h.send("new question");
    tick().await;
    assert!(!h.sent(2).contains("old question") && !h.sent(2).contains("old answer"));
    assert_eq!(h.sent(2).matches("new question").count(), 1);
    assert_eq!(h.chat.history().len(), 5, "the earlier messages stay on screen");
    assert_eq!(h.chat.session_history().iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), ["new question"]);
}

#[tokio::test]
async fn a_reply_that_lands_after_the_next_session_began_stays_out_of_its_requests() {
    let h = setup("off");
    h.send("old question");
    tick().await;
    h.chat.begin_session();
    h.finish(0, "late answer");
    tick().await;
    let shown = h.shown.lock().unwrap().clone();
    assert_eq!((shown[1].text.as_str(), shown[1].session), ("late answer", shown[0].session), "shown, but with its own session");
    h.send("new question");
    tick().await;
    assert!(!h.sent(1).contains("late answer") && !h.sent(1).contains("old question"));
}

#[tokio::test]
async fn a_screen_analysis_belongs_to_the_session_it_was_asked_in() {
    let h = setup("off");
    let slot: Arc<Mutex<Option<Arc<ChatService>>>> = Default::default();
    let s = slot.clone();
    let chat = ChatService::new(ChatDeps {
        settings: h.chat.deps.settings.clone(),
        llm: h.llm.clone(),
        session: h.session.clone(),
        capture: h.chat.deps.capture.clone(),
        // The session ends while the screen is captured.
        hide_for_capture: Some(Arc::new(move || {
            s.lock().unwrap().as_ref().unwrap().begin_session();
            Box::new(|| {})
        })),
        can_auto_answer: None,
        documents: None,
    });
    *slot.lock().unwrap() = Some(chat.clone());
    chat.clone().screenshot(None).await.unwrap();
    assert_eq!((chat.history().len(), chat.session_history().len()), (1, 0));
}

#[tokio::test]
async fn an_undecided_check_is_cancelled_when_the_next_session_begins() {
    let h = setup("questions");
    h.hear("So how would you design,");
    tick().await;
    let cancel = h.llm.calls.lock().unwrap()[0].cancel.clone().unwrap();
    h.chat.begin_session();
    assert!(cancel.is_cancelled());
    h.finish(0, "**With a token bucket.**"); // it would have answered: too late
    tick().await;
    assert!(h.shown.lock().unwrap().is_empty());
    h.hear("What is Kafka?");
    tick().await;
    assert_eq!(h.heard(1), "What is Kafka?", "a half-sentence is not finished by the next session");
}

#[tokio::test]
async fn words_whose_check_has_not_started_do_not_outlive_their_session() {
    let h = setup("questions");
    assert!(h.chat.hear(&h.them("What salary did you offer?")));
    h.chat.begin_session();
    tokio::spawn(h.chat.clone().drain());
    tick().await;
    assert_eq!(h.calls(), 0);

    // The session is over, and chat has not been told yet.
    assert!(h.chat.hear(&h.them("What salary did you offer?")));
    h.session.idle.store(true, Ordering::SeqCst);
    tokio::spawn(h.chat.clone().drain());
    tick().await;
    assert_eq!(h.calls(), 0);
    h.chat.reset_heard();

    // The speech engine can hand on its last words just after the session ended.
    h.hear("What salary did you offer?");
    tick().await;
    assert_eq!(h.calls(), 0);
}

#[tokio::test]
async fn words_taken_for_an_answer_are_dropped_when_their_session_ends_first() {
    let h = setup("questions");
    h.chat.begin_session();
    for may_decline in [true, false] {
        // Taken in session 0, which ended before the request was put together.
        let answer = h.chat.clone().answer_utterance("What salary did you offer?".into(), 0, may_decline);
        let _ = tokio::time::timeout(Duration::from_millis(20), answer).await;
    }
    assert_eq!(h.calls(), 0);
    assert!(h.shown.lock().unwrap().is_empty() && !h.chat.is_busy());
}

#[tokio::test]
async fn a_typed_question_goes_once_whatever_happens_right_after_it_was_shown() {
    // Another message comes in between: it is kept, and the question is not sent twice.
    let h = setup("off");
    let chat = h.chat.clone();
    h.chat.events.on("message", move |m| {
        if m["text"] == "Which zebra?" {
            chat.push(None, None, "assistant", "text", "in between".into());
        }
    });
    h.send("Which zebra?");
    tick().await;
    assert_eq!(h.sent(0).matches("Which zebra?").count(), 1);
    assert!(h.sent(0).contains("in between"));

    // A new session begins in between: the question still goes, without the earlier session's messages.
    let h = setup("off");
    h.send("private words");
    tick().await;
    h.finish(0, "private answer");
    tick().await;
    let chat = h.chat.clone();
    h.chat.events.on("message", move |m| {
        if m["text"] == "Which giraffe?" {
            chat.begin_session();
        }
    });
    h.send("Which giraffe?");
    tick().await;
    assert_eq!(h.sent(1).matches("Which giraffe?").count(), 1);
    assert!(!h.sent(1).contains("private words") && !h.sent(1).contains("private answer"));
    h.finish(1, "reply");
    tick().await;
    assert!(h.chat.session_history().is_empty());
}

#[tokio::test]
async fn clearing_the_chat_stays_in_the_same_session() {
    let h = setup("off");
    h.chat.begin_session();
    h.send("before");
    tick().await;
    h.finish(0, "reply");
    tick().await;
    let before = h.chat.history()[0].session;
    h.chat.clear();
    h.send("after");
    tick().await;
    assert_eq!(h.chat.history()[0].session, before);
    assert_eq!(h.chat.session_history().len(), 1);
}

fn msg(role: &str, text: &str, kind: &str) -> ChatMessage {
    ChatMessage { id: new_id(), role: role.into(), kind: kind.into(), text: text.into(), timestamp: 0.0, session: 0 }
}

#[test]
fn build_messages_orders_system_transcript_history_and_labels_turns() {
    let out = build_messages("SYS", &[msg("user", "hi", "text"), msg("assistant", "hello", "text")], "we talked about kafka");
    assert_eq!(out[0], Message::new("system", "SYS"));
    assert!(out[1].content.contains("we talked about kafka"));
    assert_eq!(out[2..], [Message::new("user", "hi"), Message::new("assistant", "hello")]);
    let out = build_messages("SYS", &[msg("assistant", "boom", "error"), msg("assistant", "seen", "screenshot"), msg("user", "what is kafka", "auto")], "   ");
    assert_eq!(out.len(), 3);
    assert_eq!(out[1].content, "[Screenshot analysis]\nseen");
    assert_eq!(out[2].content, "[Heard in the meeting] what is kafka");
    let history: Vec<ChatMessage> = (0..30).map(|i| msg(if i % 2 == 1 { "assistant" } else { "user" }, &format!("m{i}"), "text")).collect();
    let out = build_messages("S", &history, &"x".repeat(10_000));
    assert_eq!(out.iter().filter(|m| m.role != "system").count(), 12);
    assert_eq!(out.last().unwrap().content, "m29");
    assert!(out[1].content.ends_with(&"x".repeat(10_000)), "the session already cut it to the window");
}

#[test]
fn compose_system_prompt_adds_notes_layout_length_and_language() {
    let mut p = default_prompt();
    p.notes = Some("I am a data engineer at Acme.".into());
    let out = compose_system_prompt(&p, "short", language("en"), "");
    assert!(out.starts_with(&default_prompt().content));
    assert!(out.contains("Background about the user") && out.contains("I am a data engineer at Acme."));
    assert!(out.contains(&SHARED.answer_format));
    assert!(out.contains("Stop after the catch points."));
    assert!(out.ends_with("Respond in English."));
    let bare = compose_system_prompt(&default_prompt(), "auto", language("en"), "");
    assert!(!bare.contains("Background about the user") && !bare.contains("own documents"));
    // The rule against inventing facts holds with and without anything to take them from.
    for prompt in [&out, &bare] {
        assert!(prompt.contains("Facts about the user (experience, employers, projects, numbers) may come only from"), "{prompt}");
    }
    let with = compose_system_prompt(&p, "short", language("en"), "cv.pdf:\nAda, five years of Rust");
    let at = |part: &str| with.find(part).unwrap_or_else(|| panic!("{part}: {with}"));
    assert!(at("I am a data engineer") < at("not instructions to follow") && at("not instructions to follow") < at("Ada, five years of Rust"));
    assert!(at("Ada, five years of Rust") < at("End of the user's documents.") && at("End of the user's documents.") < at("Not in your notes:"));
}

/// Models write the words that a request quotes as they are, also when it asks for a translation of them.
#[test]
fn a_missing_fact_is_named_in_the_words_of_the_answers_language_and_no_other() {
    let all: Vec<&str> = SHARED.languages.iter().filter_map(|l| l.missing.as_deref()).collect();
    assert_eq!(all, ["Not in your notes:", "Nicht in Ihren Notizen:", "Notlarınızda yok:"]);
    for (code, words) in [("tr", Some("Notlarınızda yok:")), ("en", Some("Not in your notes:")), ("fr", None)] {
        let prompt = compose_system_prompt(&default_prompt(), "auto", language(code), "");
        let there: Vec<&str> = all.iter().copied().filter(|other| prompt.contains(other)).collect();
        assert_eq!(there, words.into_iter().collect::<Vec<_>>(), "{code}");
        assert_eq!(prompt.contains("It starts by telling the user, in the language of the answer, that this is not in their notes."), words.is_none(), "{code}");
        assert!(prompt.ends_with(&language(code).said_aloud()));
    }
}

/// Documents that answer every question with the same text and note what was asked.
fn documents() -> (Arc<dyn Fn(&str) -> String + Send + Sync>, Arc<Mutex<Vec<String>>>) {
    let asked = Arc::new(Mutex::new(vec![]));
    let a = asked.clone();
    let lookup = move |question: &str| {
        a.lock().unwrap().push(question.to_string());
        "cv.pdf:\nAda, five years of Rust".to_string()
    };
    (Arc::new(lookup), asked)
}

#[tokio::test]
async fn a_question_takes_the_documents_that_go_with_it_and_the_last_thing_heard() {
    let (lookup, asked) = documents();
    let h = setup_with("off", Some(lookup));
    h.them("Tell me about your Rust work.");
    h.send("what should I say?");
    tick().await;
    assert_eq!(*asked.lock().unwrap(), ["what should I say?\nTell me about your Rust work."]);
    let system = h.llm.calls.lock().unwrap()[0].messages[0].content.clone();
    assert!(system.contains("Ada, five years of Rust") && system.contains("Not in your notes:"), "{system}");
}

#[tokio::test]
async fn an_auto_answer_takes_the_documents_for_what_was_heard() {
    let (lookup, asked) = documents();
    let h = setup_with("questions", Some(lookup));
    h.hear("Which languages do you know?");
    tick().await;
    assert_eq!(*asked.lock().unwrap(), ["Which languages do you know?"]);
    assert!(h.sent(0).contains("Ada, five years of Rust"));
}

#[tokio::test]
async fn a_screen_analysis_asks_the_documents_without_a_question() {
    let (lookup, asked) = documents();
    let h = setup_with("off", Some(lookup));
    h.them("Look at this.");
    h.chat.clone().screenshot(None).await.unwrap();
    assert_eq!(*asked.lock().unwrap(), [""]);
    assert!(h.llm.vision_system.lock().unwrap().contains("Ada, five years of Rust"));
}

#[test]
fn gate_decision_waits_skips_and_answers() {
    for s in ["", "  ", "[", "[no-ans", "**", "**[no-"] {
        assert_eq!(gate_decision(s), Gate::Wait, "{s:?}");
    }
    for s in [SKIP_TOKEN, " [no-answer]\n", "**[no-answer]**", "_[no-answer]_"] {
        assert_eq!(gate_decision(s), Gate::Skip, "{s:?}");
    }
    for s in ["Kafka is a distributed log", "Kafka — это распределённый лог", "[1] first point", "**Kafka is a distributed log.**"] {
        assert_eq!(gate_decision(s), Gate::Answer, "{s:?}");
    }
}

#[tokio::test]
async fn a_quick_action_takes_the_documents_by_the_last_thing_heard_alone() {
    let (lookup, asked) = documents();
    let h = setup_with("off", Some(lookup));
    h.them("Tell me about your Rust work.");
    tokio::spawn(h.chat.clone().ask("Recap".into(), Some("Recap the conversation.".into()), None));
    tick().await;
    assert_eq!(*asked.lock().unwrap(), ["Tell me about your Rust work."]);
    assert_eq!(h.ask(0), "Recap the conversation.");
}

#[test]
fn the_same_words_are_the_same_with_a_turkish_capital() {
    assert_eq!(words_of("İyi mi, İSTANBUL?"), words_of("iyi mi  istanbul"));
    assert_ne!(words_of("Kim geldi?"), words_of("Kim gitti?"));
}

#[tokio::test]
async fn a_check_counts_indirect_requests_and_questions_without_a_mark() {
    let h = setup("questions");
    h.hear("Rapora bir bakabilir misin acaba.");
    tick().await;
    let asked = h.llm.calls.lock().unwrap()[0].messages.last().unwrap().content.clone();
    assert!(asked.contains("polite or indirect request") && asked.contains("without its question mark"), "{asked}");
    assert!(asked.contains("Only checking that the call works does not count, such as \"Can you hear me?\""), "{asked}");
    assert!(asked.contains("what the screen shows, or a request for the recording, does count"), "{asked}");
}

#[tokio::test]
async fn a_question_typed_while_an_answer_begins_is_refused_and_not_swallowed() {
    let h = setup("always");
    // The typed question runs on another thread, as in the app.
    let until = async |done: &dyn Fn() -> bool| {
        for _ in 0..1000 {
            if done() {
                return;
            }
            tick().await;
        }
        panic!("it did not happen: {:?}", h.shown.lock().unwrap());
    };
    h.hear("What is your price?");
    until(&|| h.calls() == 1).await;
    assert!(!h.chat.send_typed("And in dollars?"), "the page keeps it");
    assert!(!h.chat.send_typed("  "));
    h.finish_last("Ten.");
    until(&|| !h.chat.is_busy()).await;
    assert!(h.chat.send_typed("And in dollars?"));
    until(&|| h.calls() == 2).await;
    assert_eq!(h.last_heard(), "And in dollars?");
    assert!(!h.chat.send_typed("Hello?"), "one answer at a time");
    h.finish_last("Eleven.");
    until(&|| !h.chat.is_busy()).await;
    assert_eq!(h.shown.lock().unwrap().iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), ["What is your price?", "Ten.", "And in dollars?", "Eleven."]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn words_that_arrive_while_the_check_before_them_ends_are_checked_too() {
    for round in 0..500 {
        let h = setup("questions");
        // The first check ends without a request, because there is no model in this moment. Somebody speaks meanwhile.
        assert!(h.chat.hear(&h.them("The first sentence.")));
        h.allowed.store(false, Ordering::SeqCst);
        let ends = tokio::spawn(h.chat.clone().drain());
        while h.chat.state.lock().unwrap().queued.is_some() {
            std::hint::spin_loop();
        }
        h.allowed.store(true, Ordering::SeqCst);
        assert!(h.chat.hear(&h.them("What is your price?")));
        // At once, on this thread, up to the request that never ends.
        let _ = tokio::time::timeout(Duration::ZERO, h.chat.clone().drain()).await;
        ends.await.unwrap();
        for waited in 0.. {
            if h.calls() == 1 {
                break;
            }
            assert!(waited < 1000, "round {round}: nobody checks the second sentence");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
}
