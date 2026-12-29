//! What a real model makes of the app's own requests, in Turkish (docs/turkish-model.md). All of it is ignored: it needs an
//! endpoint without a key, such as a local server, and writes what comes back into a folder. scripts/turkish-model/score.py
//! counts that. Nothing here says whether a result is good.
//!   MODEL_URL=http://127.0.0.1:11434/v1 MODEL_NAME=… MODEL_OUT=/tmp/out cargo test --lib -- --ignored model_tests::reports
//! MODEL_RUNS (3), MODEL_PARALLEL (2), MODEL_CONTEXT (a private meeting, with a model that the app takes for one with so many
//! tokens), MODEL_MEETINGS (a folder with other meetings, written like those in scripts/turkish-model), MODEL_JOIN=1 (all of
//! them as one call). `mails` and `questions` read the reports that `reports` has left in MODEL_OUT. What the server does, and
//! not the app, is up to scripts/turkish-model/proxy.py: its key, how long the model thinks, and a context that really ends.

use crate::archive::lines;
use crate::chat::{ChatDeps, ChatService, SessionView, Utterance};
use crate::llm::{Chat, Llm, Task};
use crate::mail_draft;
use crate::meeting_event::{self, tests::{for_event, guest}};
use crate::meeting_questions::{Ask, MeetingQuestions};
use crate::meetings::{Meeting, MeetingStore, Person, PracticeAbout, Segment};
use crate::practice_text::{clean_question, feedback_request, parse_feedback, question_request, summary_of, Material};
use crate::private_model::PrivateModelService;
use crate::reports::ReportGenerator;
use crate::settings::{Meta, Origin, SettingsStore};
use crate::shared::language;
use crate::speakers::Reader;
use crate::suggestions::{SuggestionService, TranscriptSource};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// How fast the made-up people talk, and how long they wait for each other.
const CHARS_PER_SECOND: f64 = 12.0;
const PAUSE_MS: f64 = 1200.0;

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn number(name: &str, default: usize) -> usize {
    env(name).and_then(|n| n.parse().ok()).unwrap_or(default)
}

/// One of the made-up meetings: "key: value" lines, the talk with a sentence in each line ("Y {T1}: …" is the user, "0: …" the
/// first of `people`), and what is true about it, which only score.py reads.
struct Made {
    name: String,
    user: String,
    meeting: Meeting,
}

fn read(path: PathBuf) -> Made {
    let text = std::fs::read_to_string(&path).unwrap();
    let (head, rest) = text.split_once("\n\n").unwrap();
    let talk = rest.split("\n\n").next().unwrap();
    let field = |key: &str| head.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix(": ")).unwrap_or("").to_string();
    let names = |key: &str| field(key).split("; ").filter(|name| !name.is_empty()).map(String::from).collect::<Vec<_>>();
    let start = chrono::NaiveDateTime::parse_from_str(&field("start"), "%Y-%m-%d %H:%M").unwrap();
    let start = start.and_local_timezone(chrono::Local).unwrap().timestamp_millis() as f64;
    let mut at = 0.0;
    let segment = |row: &str| {
        let (who, text) = row.split_once(": ").unwrap();
        let speaker = who.split(' ').next().unwrap().parse().ok();
        let from = at;
        let to = from + text.chars().count() as f64 / CHARS_PER_SECOND * 1000.0;
        at = to + PAUSE_MS;
        let channel = Some(if speaker.is_some() { "them" } else { "you" }.to_string());
        Segment { text: text.into(), timestamp: start + from, confidence: 1.0, speaker, channel, from: Some(from), to: Some(to), one_voice: false }
    };
    let transcript: Vec<Segment> = talk.lines().map(segment).collect();
    let people = names("people").into_iter().enumerate().map(|(i, name)| Person { speaker: i as i64, confirmed: name != "-", name: Some(name).filter(|name| name != "-"), ..Default::default() });
    let name = path.file_stem().unwrap().to_string_lossy().into_owned();
    let mut meeting = Meeting {
        id: name.clone(),
        title: "Toplantı".into(),
        start_time: start,
        end_time: start + at,
        duration: at,
        transcript,
        language: "tr".into(),
        status: "completed".into(),
        people: people.collect(),
        ..Default::default()
    };
    meeting.full_transcript_text = meeting.text(Reader::File);
    if !field("event").is_empty() {
        meeting_event::put(&mut meeting, Some(for_event(&field("event"), names("invited").iter().map(|name| guest(name, "")).collect())));
    }
    Made { name, user: field("user"), meeting }
}

fn material() -> Vec<Made> {
    let dir = env("MODEL_MEETINGS").map_or_else(|| PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../scripts/turkish-model")), PathBuf::from);
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().flatten().map(|entry| entry.path()).filter(|path| path.extension().is_some_and(|e| e == "txt")).collect();
    files.sort();
    let all: Vec<Made> = files.into_iter().map(read).collect();
    if env("MODEL_JOIN").is_some() { all.into_iter().reduce(joined).into_iter().collect() } else { all }
}

/// The second meeting as what comes next in the call of the first. Its people are others.
fn joined(first: Made, second: Made) -> Made {
    let (mut meeting, Made { name, meeting: next, .. }) = (first.meeting, second);
    let (voices, ends) = (meeting.people.len() as i64, meeting.duration);
    let later = |at: Option<f64>| at.map(|at| at + ends);
    let moved = |s: Segment| Segment { speaker: s.speaker.map(|n| n + voices), from: later(s.from), to: later(s.to), timestamp: meeting.start_time + ends + s.from.unwrap_or(0.0), ..s };
    meeting.transcript.extend(next.transcript.into_iter().map(moved));
    meeting.people.extend(next.people.into_iter().map(|p| Person { speaker: p.speaker + voices, ..p }));
    meeting.duration += next.duration;
    meeting.end_time = meeting.start_time + meeting.duration;
    meeting.id = format!("{}+{name}", meeting.id);
    meeting_event::put(&mut meeting, None);
    meeting.full_transcript_text = meeting.text(Reader::File);
    Made { name: meeting.id.clone(), user: first.user, meeting }
}

struct App {
    settings: Arc<SettingsStore>,
    llm: Arc<Llm>,
    private: Arc<PrivateModelService>,
    meetings: Arc<MeetingStore>,
    reports: Arc<ReportGenerator>,
}

/// The services with the model and a user who has set Turkish. None without a model, or a place for what it writes.
fn app(user: &str) -> Option<App> {
    let Some((url, _)) = env("MODEL_URL").zip(env("MODEL_OUT")) else {
        println!("MODEL_URL and MODEL_OUT are not set, so nothing was asked");
        return None;
    };
    // A model can write "Konuşmacı 2:" as the user reads it. It is alone in its process, so no other test minds.
    crate::i18n::set_locale("tr");
    let dir = crate::test_dir::test_dir("model");
    let settings = Arc::new(SettingsStore::new(dir.join("settings.json"), Meta { version: "0".into(), platform: "darwin".into(), locale: "tr".into() }));
    let model = json!({ "baseUrl": url, "model": env("MODEL_NAME").unwrap_or_else(|| "m".into()), "key": "" });
    let mut private = model.clone();
    private["contextTokens"] = json!(number("MODEL_CONTEXT", 8192));
    settings.update(&json!({ "ownKey": model, "privateModel": private, "outputLanguage": "tr", "audioLanguage": "tr", "userName": user, "suggestions": true }), Origin::Local);
    let meetings = Arc::new(MeetingStore::new(dir.join("meetings.json")));
    let llm = Arc::new(Llm::new(settings.clone()));
    let private = PrivateModelService::new(settings.clone());
    let reports = ReportGenerator::new(llm.clone(), private.clone(), meetings.clone(), settings.clone());
    Some(App { settings, llm, private, meetings, reports })
}

fn out(name: &str) -> PathBuf {
    let dir = PathBuf::from(env("MODEL_OUT").expect("MODEL_OUT is the folder for what comes back"));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

fn write(name: &str, value: &Value) {
    std::fs::write(out(name), serde_json::to_string_pretty(value).unwrap()).unwrap();
}

/// MODEL_RUNS times each job, MODEL_PARALLEL of them at once.
async fn each<T: Clone, F: Future<Output = ()>>(jobs: &[T], run: impl Fn(T, usize) -> F) {
    let all = (1..=number("MODEL_RUNS", 3)).flat_map(|n| jobs.iter().cloned().map(move |job| (job, n)));
    futures_util::stream::iter(all).for_each_concurrent(number("MODEL_PARALLEL", 2), |(job, n)| run(job, n)).await;
}

#[test]
fn meetings_that_are_joined_are_one_call_with_all_their_voices() {
    let all: Vec<Made> = ["pilot", "surum", "tasinma"].map(|name| read(PathBuf::from(format!("{}/../scripts/turkish-model/{name}.txt", env!("CARGO_MANIFEST_DIR"))))).into();
    let (segments, minutes) = (all.iter().map(|m| m.meeting.transcript.len()).sum::<usize>(), all.iter().map(|m| m.meeting.duration).sum::<f64>());
    let one = all.into_iter().reduce(joined).unwrap().meeting;
    assert_eq!((one.id.as_str(), one.transcript.len(), one.duration, one.people.len()), ("pilot+surum+tasinma", segments, minutes, 9));
    assert!(one.transcript.windows(2).all(|pair| pair[0].to < pair[1].from && pair[0].timestamp < pair[1].timestamp));
    // The voice without a name in the second meeting is the fourth of all, and score.py looks for it as such.
    let text = one.text(Reader::Model);
    assert!(text.contains("Speaker 4: Selam, ben de buradayım.") && text.contains("Speaker 7: Ofis konusunda") && text.contains("Orhan Çelik: Önemli değil."), "{}", &text[..500]);
}

/// The report of every meeting, with the lines that it cites.
#[tokio::test]
#[ignore = "asks a real model"]
async fn reports() {
    let names: Vec<usize> = (0..material().len()).collect();
    each(&names, |i, n| async move {
        let Made { name, user, mut meeting } = material().remove(i);
        let Some(app) = app(&user) else { return };
        meeting.local_only = env("MODEL_CONTEXT").map(|_| true);
        app.meetings.save(meeting, false);
        let began = Instant::now();
        let meeting = app.reports.generate(&name).await.unwrap();
        let took = began.elapsed().as_secs_f64();
        println!("{name} {n}: {} in {took:.0} s {}", meeting.status, meeting.report_error.as_deref().unwrap_or(""));
        write(&format!("report-{name}-{n}.json"), &json!({ "seconds": took, "error": meeting.report_error, "lines": lines(&meeting, Reader::Model), "meeting": meeting }));
    })
    .await;
}

/// The reports that are there, by the name of their meeting and the run.
fn written() -> Vec<(String, Meeting)> {
    if env("MODEL_OUT").is_none() {
        println!("MODEL_OUT is not set, so there are no reports");
        return vec![];
    }
    let mut all: Vec<(String, Meeting)> = std::fs::read_dir(out("")).unwrap().flatten().filter_map(|entry| {
        let name = entry.file_name().to_string_lossy().strip_prefix("report-")?.strip_suffix(".json")?.to_string();
        let value: Value = serde_json::from_str(&std::fs::read_to_string(entry.path()).ok()?).ok()?;
        Some((name, serde_json::from_value(value["meeting"].clone()).ok().filter(|m: &Meeting| m.summary.is_some())?))
    }).collect();
    all.sort_by(|a, b| a.0.cmp(&b.0));
    all
}

/// The mail about each of them.
#[tokio::test]
#[ignore = "asks a real model"]
async fn mails() {
    let users: Vec<(String, String)> = material().into_iter().map(|m| (m.name, m.user)).collect();
    each(&written(), |(name, meeting), n| {
        let user = users.iter().find(|(name, _)| *name == meeting.id).map_or(String::new(), |(_, user)| user.clone());
        async move {
            let Some(app) = app(&user) else { return };
            let writer = app.reports.writer(&meeting).unwrap();
            let began = Instant::now();
            let mail = mail_draft::write(&writer, &meeting, "tr", &user).await;
            let (subject, body, error) = mail.map_or_else(|why| (String::new(), String::new(), why), |(subject, body, _)| (subject, body, String::new()));
            write(&format!("mail-{name}-{n}.json"), &json!({ "seconds": began.elapsed().as_secs_f64(), "user": user, "subject": subject, "body": body, "error": error, "summary": meeting.summary }));
        }
    })
    .await;
}

/// scripts/turkish-model/questions.json, to the first report of each meeting. `then` follows on the question before it.
#[tokio::test]
#[ignore = "asks a real model"]
async fn questions() {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../scripts/turkish-model/questions.json");
    let all: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    let jobs: Vec<(usize, Value)> = all.into_iter().enumerate().collect();
    each(&jobs, |(i, question), n| async move {
        let Some(app) = app("Deniz Kaya") else { return };
        for (name, mut meeting) in written().into_iter().filter(|(name, _)| name.ends_with("-1")) {
            meeting.local_only = env("MODEL_CONTEXT").map(|_| true);
            meeting.id = name.trim_end_matches("-1").into();
            app.meetings.save(meeting, false);
        }
        let service = MeetingQuestions::new(app.llm.clone(), app.private.clone(), app.meetings.clone(), app.settings.clone());
        let mut answers = vec![];
        for ask in [&question["ask"], &question["then"]].into_iter().filter_map(Value::as_str) {
            let began = Instant::now();
            let answer = service.ask(Ask { question: ask.into(), meeting_id: question["meeting"].as_str().map(String::from), include_private: env("MODEL_CONTEXT").is_some() }).await;
            answers.push(json!({ "seconds": began.elapsed().as_secs_f64(), "ask": ask, "answer": answer.as_ref().ok(), "error": answer.as_ref().err() }));
        }
        write(&format!("question-{i:02}-{n}.json"), &json!({ "question": question, "answers": answers }));
    })
    .await;
}

/// The transcript of a call as far as it has come.
#[derive(Default)]
struct Call(Mutex<String>);

impl TranscriptSource for Call {
    fn transcript_text(&self) -> String {
        self.0.lock().unwrap().clone()
    }
    fn recent_transcript(&self, _minutes: u32, min_chars: usize) -> String {
        let all = self.transcript_text();
        // Fifteen minutes of talk.
        let most = min_chars.max((15.0 * 60.0 * CHARS_PER_SECOND) as usize);
        all.chars().skip(all.chars().count().saturating_sub(most)).collect()
    }
}

impl SessionView for Call {
    fn recent_transcript(&self, minutes: u32, min_chars: usize) -> String {
        TranscriptSource::recent_transcript(self, minutes, min_chars)
    }
    fn last_utterance(&self) -> Option<Utterance> {
        None
    }
    fn is_idle(&self) -> bool {
        false
    }
}

/// The suggestions at eight moments of each meeting, one after the other.
#[tokio::test]
#[ignore = "asks a real model"]
async fn suggestions() {
    let names: Vec<usize> = (0..material().len()).collect();
    each(&names, |i, n| async move {
        let Made { name, user, meeting } = material().remove(i);
        let Some(app) = app(&user) else { return };
        let call = Arc::new(Call::default());
        let chat = ChatService::new(ChatDeps {
            settings: app.settings.clone(),
            llm: app.llm.clone(),
            session: call.clone(),
            capture: Arc::new(|| Box::pin(async { Err("no screen".into()) })),
            hide_for_capture: None,
            can_auto_answer: None,
            documents: None,
        });
        let service = SuggestionService::new(app.settings.clone(), app.llm.clone(), call.clone(), chat);
        let mut states = vec![];
        for part in 1..=8 {
            // During a call nobody has a name.
            let so_far = Meeting { transcript: meeting.transcript[..meeting.transcript.len() * part / 8].to_vec(), ..Default::default() };
            *call.0.lock().unwrap() = so_far.text(Reader::Model);
            let began = Instant::now();
            service.clone().refresh().await;
            let heard: Vec<&str> = so_far.transcript.iter().rev().take(4).map(|s| s.text.as_str()).collect();
            states.push(json!({ "seconds": began.elapsed().as_secs_f64(), "heard": heard.into_iter().rev().collect::<Vec<_>>(), "state": service.state() }));
        }
        write(&format!("suggestions-{name}-{n}.json"), &json!(states));
    })
    .await;
}

/// A short practice with answers that are always the same, one of them left out.
#[tokio::test]
#[ignore = "asks a real model"]
async fn practice() {
    const ANSWERS: [&str; 3] = [
        "Yani ben altı yıldır yazılım işindeyim, son üç yıldır da bir ekip yönetiyorum, beş kişi. Şey, genelde lojistik müşterileri için mobil uygulama yapıyoruz.",
        "",
        "Bir projede geç kalmıştık, iki hafta falan. Müşteriyle açık konuştum, ne kadar gecikeceğini söyledim, önce en önemli kısmı verdik. Sonunda memnun kaldılar yani.",
    ];
    let Some(app) = app("") else { return };
    each(&[()], |(), n| {
        let llm = app.llm.clone();
        async move {
            let about = PracticeAbout { who: "Bir teknoloji şirketinde yazılım müdürü".into(), topic: "Ekip lideri pozisyonu için iş görüşmesi".into(), use_documents: false };
            let ask = |request, task| {
                let llm = llm.clone();
                async move { llm.chat(request, None, task, None).await.map(|reply| reply.text).unwrap_or_else(|e| format!("ERROR {e}")) }
            };
            let (mut turns, mut replies): (Vec<(String, String)>, Vec<Value>) = (vec![], vec![]);
            for (i, answer) in ANSWERS.iter().enumerate() {
                let began = Instant::now();
                let request = question_request(&Material { about: &about, background: "", turns: &turns }, i + 1, ANSWERS.len(), &language("tr").said_aloud(), usize::MAX);
                let reply = ask(request, Task::Answer).await;
                let question = clean_question(&reply);
                replies.push(json!({ "seconds": began.elapsed().as_secs_f64(), "reply": reply, "question": question }));
                turns.push((question.unwrap_or_default(), answer.to_string()));
            }
            let began = Instant::now();
            let (request, _) = feedback_request(&Material { about: &about, background: "", turns: &turns }, language("tr"), language("tr"), usize::MAX);
            let reply = ask(request, Task::Report).await;
            let feedback = summary_of(parse_feedback(&reply, &turns), false, "tr");
            write(&format!("practice-{n}.json"), &json!({ "questions": replies, "seconds": began.elapsed().as_secs_f64(), "reply": reply, "feedback": feedback }));
        }
    })
    .await;
}
