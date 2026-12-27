//! Where the text of a private meeting goes once it has ended: the real settings, stores, session, chat, suggestions
//! and reports, wired as in App, with one test server as the main endpoint and one as the private model.

use crate::app::utterance_heard;
use crate::chat::{Capture, ChatDeps, ChatService};
use crate::llm::{Chat, Llm};
use crate::meetings::{Meeting, MeetingStore};
use crate::private_model::PrivateModelService;
use crate::reports::ReportGenerator;
use crate::session::tests::{connect, fake_sockets, keep_local, said, until, LastSocket};
use crate::session::{RecordingSession, SessionDeps};
use crate::settings::{Meta, Origin, SettingsStore};
use crate::suggestions::SuggestionService;
use crate::test_server::{Reply, TestServer};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PRIVATE_REPORT: &str = "**TITLE:**\nCodename Walrus\n\n**OVERVIEW:**\nThe tusk budget was agreed.";
/// What was said and asked in the private meeting, the main AI's own answer in it, and its report.
const SECRETS: [&str; 5] = ["SECRET-42", "parental leave", "ninety thousand", "Codename Walrus", "tusk budget"];

struct World {
    settings: Arc<SettingsStore>,
    meetings: Arc<MeetingStore>,
    session: Arc<RecordingSession>,
    socket: LastSocket,
    chat: Arc<ChatService>,
    suggestions: Arc<SuggestionService>,
    reports: Arc<ReportGenerator>,
}

fn world() -> World {
    let dir = std::env::temp_dir().join(format!("meetingly-privacy-{}-{}", std::process::id(), crate::chat::new_id()));
    let settings = Arc::new(SettingsStore::new(dir.join("settings.json"), Meta { version: "0".into(), platform: "darwin".into(), locale: "en".into() }));
    let meetings = Arc::new(MeetingStore::new(dir.join("meetings.json")));
    let llm: Arc<dyn Chat> = Arc::new(Llm::new(settings.clone()));
    let reports = ReportGenerator::new(llm.clone(), PrivateModelService::new(settings.clone()), meetings.clone(), settings.clone());
    let socket = LastSocket::default();
    let session = RecordingSession::new(SessionDeps {
        settings: settings.clone(),
        meetings: meetings.clone(),
        reports: Some(reports.clone()),
        asr_model: None,
        refine: None,
        cloud_transcription: Arc::new(|| false),
        on_finished: None,
        on_discarded: None,
        on_started: None,
        create_socket: Some(fake_sockets(socket.clone())),
    });
    let chat = ChatService::new(ChatDeps {
        settings: settings.clone(),
        llm: llm.clone(),
        session: session.clone(),
        capture: Arc::new(|| Box::pin(async { Ok(Capture { base64: String::new(), width: 0, height: 0 }) })),
        hide_for_capture: None,
        can_auto_answer: None,
    });
    let suggestions = SuggestionService::new(settings.clone(), llm, session.clone(), chat.clone());
    connect(&session, &chat, &suggestions, Default::default(), utterance_heard);
    World { settings, meetings, session, socket, chat, suggestions, reports }
}

impl World {
    fn set(&self, slot: &str, server: &TestServer) {
        self.settings.update(&json!({ slot: { "baseUrl": server.url, "model": "m", "key": "" } }), Origin::Local);
    }

    fn hear(&self, text: &str) {
        said(&self.socket.lock().unwrap().clone().unwrap(), text, "them", true);
    }

    /// Asks in chat; the question must have reached `main`, because chat drops one without a word while it is busy.
    async fn ask(&self, main: &TestServer, text: &str) {
        until("the answer before this question", || !self.chat.is_busy()).await;
        self.chat.clone().send(text.into(), None).await;
        assert_eq!(self.chat.history().last().unwrap().kind, "text", "answered, not refused");
        assert!(main.requests().iter().any(|body| last_message(body) == text), "\"{text}\" was never sent");
    }

    /// The only private meeting there is.
    fn private_meeting(&self) -> Meeting {
        self.meetings.list().into_iter().find(Meeting::is_local_only).expect("a private meeting")
    }

    /// Presses the report button and waits until the report is written, or has failed. The button does nothing while
    /// the report before it still ends.
    async fn make_report(&self) -> Meeting {
        let id = self.private_meeting().id;
        until("the end of the report before", || !self.reports.is_running(&id)).await;
        self.reports.make(&id).unwrap();
        until("the end of the report", || !self.reports.is_running(&id)).await;
        self.private_meeting()
    }

    /// A private meeting up to the moment before Finish, with auto-answer and suggested questions on.
    async fn private_meeting_running(&self, main: &TestServer) {
        self.set("ownKey", main);
        self.settings.update(&json!({ "autoAnswer": "always", "suggestions": true }), Origin::Local);
        keep_local(&self.session, true);
        self.session.start().await.unwrap();
        self.hear("The offer is SECRET-42, and that stays between the two of us until the board has decided on it in May.");
        until("the auto-answer", || self.chat.history().len() == 2).await;
        self.ask(main, "What about parental leave?").await;
        // The engine hands on its last words while the session ends.
        let socket = self.socket.lock().unwrap().clone().unwrap();
        let s = Arc::downgrade(&socket);
        *socket.at_the_end.lock().unwrap() = Some(Arc::new(move || said(&s.upgrade().unwrap(), "One last thing about SECRET-42", "them", true)));
    }
}

/// What the user's side said last in a request.
fn last_message(body: &str) -> String {
    let body: Value = serde_json::from_str(body).unwrap();
    body["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().into()
}

fn assert_no_secrets(bodies: &[String]) {
    for body in bodies {
        for secret in SECRETS {
            assert!(!body.contains(secret), "{secret} reached the main endpoint: {body}");
        }
    }
}

#[tokio::test]
async fn after_a_private_meeting_only_the_private_model_gets_its_text() {
    let main = TestServer::start(vec![Reply::Text("It means ninety thousand a year."), Reply::Text("**Noted.**")]);
    let other_main = TestServer::start(vec![Reply::Text("**TITLE:**\nLaunch")]);
    // The second report fails, with its repeat; every later one works.
    let private = TestServer::start(vec![Reply::Text(PRIVATE_REPORT), Reply::Status(500), Reply::Status(500), Reply::Text(PRIVATE_REPORT)]);
    let w = world();
    w.set("privateModel", &private);
    w.private_meeting_running(&main).await;
    assert!(main.requests().iter().any(|b| b.contains("SECRET-42")), "during the meeting the main endpoint answers");

    let before = main.requests().len();
    w.session.finish().await.unwrap();
    let ended = Instant::now();

    // Its report.
    until("the report", || w.private_meeting().summary.is_some()).await;
    let meeting = w.private_meeting();
    assert_eq!((meeting.title.as_str(), meeting.status.as_str()), ("Codename Walrus", "completed"));
    assert_eq!(private.requests().len(), 1);
    assert!(private.requests()[0].contains("One last thing about SECRET-42"));

    // A failed one, and a retry.
    assert_eq!(w.make_report().await.status, "failed");
    assert_eq!(private.requests().len(), 3);
    assert_eq!(w.make_report().await.title, "Codename Walrus");
    assert_eq!(private.requests().len(), 4);

    // The app was closed during a report and starts again.
    w.meetings.update(&meeting.id, true, |m| m.status = "processing".into());
    let restarted = ReportGenerator::new(Arc::new(Llm::new(w.settings.clone())), PrivateModelService::new(w.settings.clone()), w.meetings.clone(), w.settings.clone());
    restarted.resume_unfinished().await;
    assert_eq!(w.private_meeting().status, "failed");
    assert_eq!(private.requests().len(), 4);
    assert_eq!(main.requests().len(), before, "nothing but questions goes to the main endpoint");

    // Chat, the Answer button and suggested questions.
    w.ask(&main, "Write a mail about the launch").await;
    assert!(!w.chat.clone().answer_last().await);
    w.suggestions.clone().refresh().await;
    assert_eq!(main.requests().len(), before + 1);

    // Another main endpoint.
    w.set("ownKey", &other_main);
    w.ask(&other_main, "Make it shorter").await;
    assert_eq!(w.make_report().await.status, "completed");
    assert_eq!((other_main.requests().len(), private.requests().len()), (1, 5));

    // The switch turned off: this meeting stays private.
    keep_local(&w.session, false);
    w.ask(&other_main, "And friendlier").await;
    assert_eq!(w.make_report().await.status, "completed");
    assert_eq!((other_main.requests().len(), private.requests().len()), (2, 6));

    // A new session that is not private, with its report from the main endpoint.
    w.session.start().await.unwrap();
    w.hear("The launch is in May");
    until("the auto-answer", || other_main.requests().len() == 3).await;
    w.ask(&other_main, "Who owns the launch?").await;
    let normal = w.session.finish().await.unwrap();
    until("its report", || w.meetings.get(&normal.id).unwrap().summary.is_some()).await;
    assert!(other_main.requests().last().unwrap().contains("The launch is in May"));

    // Suggested questions wait two seconds for more words: a run left over from the meeting would be out by now.
    tokio::time::sleep(Duration::from_millis(2600).saturating_sub(ended.elapsed())).await;
    assert_no_secrets(&main.requests()[before..]);
    assert_no_secrets(&other_main.requests());
    assert_eq!(main.requests().len(), before + 1);
    assert_eq!(private.requests().len(), 6);
    assert!(private.requests().iter().all(|b| b.contains("SECRET-42") && !b.contains("The launch is in May")));
}

#[tokio::test]
async fn without_a_private_model_nothing_is_sent_at_all() {
    let main = TestServer::start(vec![Reply::Text("It means ninety thousand a year."), Reply::Text("**Noted.**")]);
    let private = TestServer::start(vec![Reply::Text(PRIVATE_REPORT)]);
    let w = world();
    w.private_meeting_running(&main).await;
    let before = main.requests().len();
    w.session.finish().await.unwrap();
    assert_eq!(w.reports.make(&w.private_meeting().id).unwrap_err(), "Set a private model in Settings to make this report.");
    tokio::time::sleep(Duration::from_millis(2600)).await;
    let meeting = w.private_meeting();
    assert_eq!((meeting.status.as_str(), &meeting.summary), ("completed", &None));
    assert!(meeting.full_transcript_text.contains("SECRET-42"));
    assert_eq!(main.requests().len(), before);

    // Set up later: old meetings are not processed on their own.
    w.set("privateModel", &private);
    w.reports.resume_unfinished().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(private.requests().is_empty());
}

#[tokio::test]
async fn a_running_report_keeps_the_private_model_it_began_with() {
    let main = TestServer::start(vec![Reply::Text("**Noted.**")]);
    let (first, second) = (TestServer::start(vec![Reply::Text(PRIVATE_REPORT)]), TestServer::start(vec![Reply::Text(PRIVATE_REPORT)]));
    let w = world();
    w.set("ownKey", &main);
    w.set("privateModel", &first);
    let words = "SECRET-42 and more ".repeat(800);
    w.meetings.save(Meeting { id: "p".into(), local_only: Some(true), status: "completed".into(), full_transcript_text: words, ..Default::default() }, false);

    // The setting changes as soon as the report says that it has begun, before its first request.
    let (settings, url) = (Arc::downgrade(&w.settings), second.url.clone());
    w.meetings.on_changed(move |_| {
        let settings = settings.upgrade().unwrap();
        if settings.get().private_model.is_some_and(|m| m.base_url != url) {
            settings.update(&json!({ "privateModel": { "baseUrl": url, "model": "m", "key": "" } }), Origin::Local);
        }
    });
    assert_eq!(w.make_report().await.status, "completed");
    let parts = first.requests().len();
    assert!(parts > 2, "notes on each part, and the report: {parts}");
    assert!(second.requests().is_empty());

    assert_eq!(w.make_report().await.status, "completed");
    assert_eq!((first.requests().len(), second.requests().len()), (parts, parts), "the next one uses the new model");

    // Removed: the button says what is missing, and nothing goes anywhere else.
    w.settings.update(&json!({ "privateModel": Value::Null }), Origin::Local);
    assert!(w.reports.make("p").is_err());
    assert!(main.requests().is_empty());
}
