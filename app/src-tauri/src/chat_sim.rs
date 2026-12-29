//! The auto-answer simulator (scripts/autoanswer-sim.ts) for the Rust chat code: scripted "them" utterances with
//! real pauses through the Rust ChatService and the real model, comparing what was answered line by line. Dev tool only.
//!   meetingly.exe --chat-sim <scenarios.json> [runs] [gapMs] [set: all|quality|en]
//! scripts/chat-sim-tr.json has the Turkish scenarios, and some in English that ask for missing facts; the others come from scripts/export-sim-scenarios.ts.
//! Env: UPSTREAM_BASE_URL, UPSTREAM_API_KEY, SIM_MODEL (default gpt-5.6-luna), SIM_MS_PER_CHAR (55), SIM_PARALLEL (6).

use crate::chat::{gate_decision, Capture, ChatDeps, ChatService, ChatSettings, Gate, SessionView, Utterance};
use crate::llm::{chat_over, policy, Chat, LlmError, LlmResult, Message, OnChunk, Route, Task};
use crate::meetings::now_ms;
use crate::settings::{OwnKey, Prompt};
use crate::shared::{language, Language, SHARED};
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// The user's own endpoint as the app asks it, with the key that was given here instead of a sealed one.
struct Upstream {
    http: reqwest::Client,
    base: String,
    key: String,
    model: String,
    language: String,
    calls: AtomicU64,
    tokens: AtomicU64,
    /// From each request to the first word of an answer. What was declined has none.
    waits: Mutex<Vec<Duration>>,
}

#[async_trait::async_trait]
impl Chat for Upstream {
    async fn chat(&self, messages: Vec<Message>, on_chunk: Option<OnChunk>, task: Task, cancel: Option<CancellationToken>) -> Result<LlmResult, LlmError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let route = Route::own(OwnKey { base_url: self.base.clone(), model: self.model.clone(), key: String::new() }, self.key.clone());
        let (began, first) = (Instant::now(), Arc::new(Mutex::new(None)));
        let on_chunk = on_chunk.map(|mut hand_on| {
            let (first, mut so_far) = (first.clone(), String::new());
            Box::new(move |delta: &str| {
                let mut first = first.lock().unwrap();
                if first.is_none() {
                    so_far += delta;
                    *first = (gate_decision(&so_far) == Gate::Answer).then(|| began.elapsed());
                }
                hand_on(delta)
            }) as OnChunk
        });
        let result = chat_over(&self.http, &route, policy(task), messages, on_chunk, cancel).await?;
        self.tokens.fetch_add(result.tokens, Ordering::SeqCst);
        self.waits.lock().unwrap().extend(first.lock().unwrap().take());
        Ok(result)
    }
    async fn vision(&self, _b: &str, _p: &str, _s: Option<&str>) -> Result<LlmResult, LlmError> {
        Err(LlmError::message("not in the simulator"))
    }
    fn language(&self) -> &'static Language {
        language(&self.language)
    }
}

struct Settings(Prompt);
impl ChatSettings for Settings {
    fn auto_answer(&self) -> String {
        "questions".into()
    }
    fn answer_length(&self) -> String {
        "auto".into()
    }
    fn memory_minutes(&self) -> u32 {
        15
    }
    fn active_prompt(&self) -> Prompt {
        self.0.clone()
    }
}

/// What was heard, each with its label as a request has it: "Them", or "Them (Ayşe)" when the voice is a saved one.
#[derive(Default)]
struct Session {
    lines: Mutex<Vec<(String, String)>>,
    last: Mutex<Option<Utterance>>,
}
impl SessionView for Session {
    fn recent_transcript(&self, _minutes: u32, _min_chars: usize) -> String {
        let lines = self.lines.lock().unwrap();
        let turn = |turn: &[(String, String)]| format!("{}: {}", turn[0].0, turn.iter().map(|(_, text)| text.as_str()).collect::<Vec<_>>().join(" "));
        lines.chunk_by(|a, b| a.0 == b.0).map(turn).collect::<Vec<_>>().join("\n")
    }
    fn last_utterance(&self) -> Option<Utterance> {
        self.last.lock().unwrap().clone()
    }
    fn is_idle(&self) -> bool {
        false
    }
}

/// What is said in a line of a scenario: a text, or { text, answer, who }, where `answer` says whether one is expected and
/// `who` is the label of somebody else than "Them". What "You" say is only context.
fn words(line: &Value) -> &str {
    line.as_str().or(line["text"].as_str()).unwrap_or("")
}

/// How many answers a scenario wants: its number, or its lines that are to be answered.
fn wanted_of(scenario: &Value) -> usize {
    let marked = |lines: &Vec<Value>| lines.iter().filter(|line| line["answer"] == true).count();
    scenario["want"].as_u64().map_or_else(|| scenario["lines"].as_array().map_or(1, marked), |n| n as usize)
}

/// The lines that should have been answered and were not, and what was answered for no reason. `answered` holds what
/// was heard before each answer: a line, or several that were joined.
fn judge(scenario: &Value, answered: &[String]) -> (Vec<String>, Vec<String>) {
    let lines: Vec<&Value> = scenario["lines"].as_array().into_iter().flatten().collect();
    if !lines.iter().any(|line| line["answer"].is_boolean()) {
        let wanted = wanted_of(scenario);
        return ((answered.len()..wanted).map(|n| format!("answer {}", n + 1)).collect(), answered.iter().skip(wanted).cloned().collect());
    }
    let mut waiting: Vec<&str> = lines.iter().filter(|line| line["answer"] == true).map(|line| words(line)).collect();
    let mut extra = vec![];
    for heard in answered {
        let before = waiting.len();
        waiting.retain(|line| !heard.contains(line));
        if waiting.len() == before {
            extra.push(heard.clone());
        }
    }
    (waiting.into_iter().map(String::from).collect(), extra)
}

/// Plays one scenario: what was answered, the AI calls, their tokens, how long each answer took to begin, and the log.
async fn play(scenario: &Value, base: &str, key: &str, model: &str, gap_ms: u64, ms_per_char: u64) -> (Vec<String>, u64, u64, Vec<Duration>, Vec<String>) {
    let lang = scenario["lang"].as_str().unwrap_or("en").to_string();
    let llm = Arc::new(Upstream { http: reqwest::Client::new(), base: base.into(), key: key.into(), model: model.into(), language: lang, calls: AtomicU64::new(0), tokens: AtomicU64::new(0), waits: Default::default() });
    let session = Arc::new(Session::default());
    let prompt: Prompt = serde_json::from_value(SHARED.default_prompt.clone()).unwrap();
    let chat = ChatService::new(ChatDeps {
        settings: Arc::new(Settings(prompt)),
        llm: llm.clone(),
        session: session.clone(),
        capture: Arc::new(|| Box::pin(async { Ok(Capture { base64: String::new(), width: 0, height: 0 }) })),
        hide_for_capture: None,
        can_auto_answer: None,
        documents: None,
    });
    let log = Arc::new(Mutex::new(vec![]));
    let l = log.clone();
    chat.events.on("message", move |m| {
        let text: String = m["text"].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ").chars().take(110).collect();
        l.lock().unwrap().push(if m["role"] == "user" { format!("   heard -> \"{text}\"") } else { format!("   ANSWER ({}): {text}", m["kind"].as_str().unwrap_or("")) });
    });
    let mut pending = vec![];
    for line in scenario["lines"].as_array().cloned().unwrap_or_default() {
        let text = words(&line).to_string();
        let who = line["who"].as_str().unwrap_or("Them");
        session.lines.lock().unwrap().push((who.into(), text.clone()));
        let channel = if who == "You" { "you" } else { "them" };
        let u = Utterance { text: text.clone(), speaker: None, channel: Some(channel.into()), timestamp: now_ms() };
        *session.last.lock().unwrap() = Some(u.clone());
        pending.push(tokio::spawn(chat.clone().auto_answer(u)));
        // The pause, plus roughly the time it takes to say the next line.
        tokio::time::sleep(Duration::from_millis(gap_ms + text.chars().count() as u64 * ms_per_char)).await;
    }
    for p in pending {
        let _ = p.await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let history = chat.history();
    let answers = history.windows(2).filter(|pair| pair[1].role == "assistant" && pair[1].kind == "auto").map(|pair| pair[0].text.clone()).collect();
    let (waits, lines) = (llm.waits.lock().unwrap().clone(), log.lock().unwrap().clone());
    (answers, llm.calls.load(Ordering::SeqCst), llm.tokens.load(Ordering::SeqCst), waits, lines)
}

pub fn run(args: &[String]) -> Result<(), String> {
    let file = args.first().ok_or("scenarios.json?")?;
    let runs: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(1);
    let gap: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(1200);
    let set = args.get(3).cloned().unwrap_or_else(|| "all".into());
    let all: Value = serde_json::from_str(&std::fs::read_to_string(file).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let scenarios = all[&set].as_array().cloned().ok_or("no such set")?;
    let base = std::env::var("UPSTREAM_BASE_URL").map_err(|_| "UPSTREAM_BASE_URL?")?.trim_end_matches('/').to_string();
    let base = if base.ends_with("/v1") { base } else { format!("{base}/v1") };
    let key = std::env::var("UPSTREAM_API_KEY").map_err(|_| "UPSTREAM_API_KEY?")?;
    let model = std::env::var("SIM_MODEL").unwrap_or_else(|_| "gpt-5.6-luna".into());
    let ms_per_char: u64 = std::env::var("SIM_MS_PER_CHAR").ok().and_then(|s| s.parse().ok()).unwrap_or(55);
    let parallel: usize = std::env::var("SIM_PARALLEL").ok().and_then(|s| s.parse().ok()).unwrap_or(6);
    let verbose = std::env::var("SIM_VERBOSE").is_ok() || set == "quality";
    println!("Rust chat, model {model}, pause {gap} ms, {ms_per_char} ms per character, {runs} run(s) each, {} scenarios", scenarios.len());
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().map_err(|e| e.to_string())?;
    rt.block_on(async move {
        let jobs: Vec<(Value, usize)> = scenarios.iter().flat_map(|s| (0..runs).map(move |r| (s.clone(), r))).collect();
        let jobs = Arc::new(Mutex::new(jobs.into_iter()));
        let totals = Arc::new(Mutex::new((0usize, 0usize, 0usize, 0usize, 0u64, 0u64, vec![]))); // right, runs, missed, extra, calls, tokens, waits
        let mut workers = vec![];
        for _ in 0..parallel {
            let (jobs, totals, base, key, model) = (jobs.clone(), totals.clone(), base.clone(), key.clone(), model.clone());
            workers.push(tokio::spawn(async move {
                loop {
                    let Some((s, r)) = jobs.lock().unwrap().next() else { break };
                    let (answered, calls, tokens, waits, log) = play(&s, &base, &key, &model, gap, ms_per_char).await;
                    let (missed, extra) = judge(&s, &answered);
                    let verdict = if !missed.is_empty() { "MISSED" } else if !extra.is_empty() { "EXTRA" } else { "OK  " };
                    let lines = s["lines"].as_array().map_or(0, |l| l.len());
                    let mut out = format!("{verdict} [{}] run {}: {lines} utterances -> {} answers (want {})", s["name"].as_str().unwrap_or(""), r + 1, answered.len(), wanted_of(&s));
                    for (what, lines) in [("not answered", &missed), ("answered for no reason", &extra)] {
                        for line in lines {
                            out += &format!("\n   {what}: \"{line}\"");
                        }
                    }
                    if !missed.is_empty() || !extra.is_empty() || verbose {
                        out.push('\n');
                        out.push_str(&log.join("\n"));
                    }
                    println!("{out}");
                    let mut t = totals.lock().unwrap();
                    t.1 += 1;
                    t.0 += usize::from(missed.is_empty() && extra.is_empty());
                    t.2 += usize::from(!missed.is_empty());
                    t.3 += usize::from(!extra.is_empty());
                    t.4 += calls;
                    t.5 += tokens;
                    t.6.extend(waits);
                }
            }));
        }
        for w in workers {
            let _ = w.await;
        }
        let mut t = totals.lock().unwrap();
        t.6.sort_unstable();
        if let Some(longest) = t.6.last() {
            println!("\nThe first word of an answer: half within {:.1} s, the longest {:.1} s", t.6[t.6.len() / 2].as_secs_f64(), longest.as_secs_f64());
        }
        println!("\nTOTAL: {} of {} runs right; {} with a line left unanswered, {} with an answer for no reason; {} AI calls, {} tokens", t.0, t.1, t.2, t.3, t.4, t.5);
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The Turkish check for the day there is a model to ask: cargo run -- --chat-sim ../scripts/chat-sim-tr.json
    #[test]
    fn the_turkish_scenarios_say_for_each_line_whether_it_is_answered() {
        let file: Value = serde_json::from_str(include_str!("../../scripts/chat-sim-tr.json")).unwrap();
        let scenarios = file["all"].as_array().unwrap();
        assert!(scenarios.len() >= 12);
        for scenario in scenarios {
            let lines = scenario["lines"].as_array().unwrap();
            assert!(scenario["lang"] == "tr" && !lines.is_empty() && lines.iter().all(|line| !words(line).is_empty() && line["answer"].is_boolean()), "{scenario}");
        }
        let wanted: Vec<usize> = scenarios.iter().map(wanted_of).collect();
        assert!(wanted.contains(&0) && wanted.contains(&1) && wanted.contains(&2), "{wanted:?}");
        // The files of the other simulator give plain lines and one number.
        let plain = json!({ "want": 1, "lines": ["What is a deadlock?", "Okay."] });
        assert_eq!((wanted_of(&plain), words(&plain["lines"][0])), (1, "What is a deadlock?"));
    }

    #[test]
    fn a_run_is_right_when_the_right_lines_are_answered() {
        let scenario = json!({ "lines": [{ "text": "Dün görüştük.", "answer": false }, { "text": "Peki müşteri", "answer": false }, { "text": "ne dedi?", "answer": true }, { "text": "Kim gitti?", "answer": true }] });
        let judged = |answered: &[&str]| {
            let (missed, extra) = judge(&scenario, &answered.iter().map(|text| text.to_string()).collect::<Vec<_>>());
            (missed.join("|"), extra.join("|"))
        };
        let is = |missed: &str, extra: &str| (missed.to_string(), extra.to_string());
        assert_eq!(judged(&["Peki müşteri ne dedi?", "Kim gitti?"]), is("", ""));
        // Two questions that were heard as one get one answer.
        assert_eq!(judged(&["ne dedi? Kim gitti?"]), is("", ""));
        // Two answers, as many as wanted, but one is to a statement.
        assert_eq!(judged(&["Dün görüştük.", "Kim gitti?"]), is("ne dedi?", "Dün görüştük."));
        assert_eq!(judged(&["ne dedi?", "ne dedi?", "Kim gitti?"]), is("", "ne dedi?"));
        // Without marks on the lines only the number counts.
        let plain = json!({ "want": 1, "lines": ["What is a deadlock?", "Okay."] });
        assert_eq!(judge(&plain, &[]).0.len(), 1);
        assert_eq!(judge(&plain, &["a".into(), "b".into()]), (vec![], vec!["b".to_string()]));
    }
}
