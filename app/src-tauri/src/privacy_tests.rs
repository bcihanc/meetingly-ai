//! Where the text of a private meeting goes once it has ended: the real settings, stores, session, chat, suggestions,
//! reports, questions about the meetings and practice, wired as in App, with one test server as the main endpoint and
//! one as the private model.

use crate::after_meeting::tests::MadeUpPrinter;
use crate::after_meeting::AfterMeeting;
use crate::app::{log_lifecycle, utterance_heard};
use crate::calendar::tests::{event, MadeUp as MadeUpDiary};
use crate::calendar::{Access, Calendar, Event, Guest};
use crate::chat::{Capture, ChatDeps, ChatService};
use crate::desktop::tests::MadeUp as MadeUpDesktop;
use crate::disk::tests::Question;
use crate::finished::Finished;
use crate::documents::{self, DocumentStore};
use crate::live_names::LiveNames;
use crate::llm::{Chat, Llm};
use crate::meeting_questions::{Ask, MeetingQuestions};
use crate::meeting_event::tests::guest;
use crate::meetings::{now_ms, Meeting, MeetingStore};
use crate::notices::Notices;
use crate::people::tests::{a_voice, another_voice, FakeEar};
use crate::people::{People, PATIENCE};
use crate::people_worker::{Turn, Voices};
use crate::practice::tests::{FakeVoice, QUICK};
use crate::practice::{PracticeDeps, PracticeInput, PracticeService};
use crate::private_model::PrivateModelService;
use crate::recordings::Recordings;
use crate::reminders::tests::MadeUp as MadeUpReminders;
use crate::reports::ReportGenerator;
use crate::saved_people::{tests::KEY, SavedPeople};
use crate::secret_box::Safe;
use crate::session::tests::{connect, fake_sockets, keep_local, live_from, said, said_between, sounded_between, until, FakeSocket, LastSocket};
use crate::session::{RecordingSession, SessionDeps};
use crate::settings::{Meta, Origin, SettingsStore};
use crate::suggestions::SuggestionService;
use crate::test_server::{Reply, TestServer};
use crate::transcript_files::TranscriptAutosave;
use crate::unfinished::Unfinished;
use crate::which_event::WhichEvent;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PRIVATE_REPORT: &str = "**TITLE:**\nCodename Walrus\n\n**OVERVIEW:**\nThe tusk budget was agreed.";
/// What was said and asked in the private meeting, the main AI's own answer in it, and its report.
const SECRETS: [&str; 5] = ["SECRET-42", "parental leave", "ninety thousand", "Codename Walrus", "tusk budget"];

pub(crate) struct World {
    pub dir: PathBuf,
    pub settings: Arc<SettingsStore>,
    pub meetings: Arc<MeetingStore>,
    pub session: Arc<RecordingSession>,
    socket: LastSocket,
    pub chat: Arc<ChatService>,
    pub suggestions: Arc<SuggestionService>,
    pub reports: Arc<ReportGenerator>,
    pub questions: Arc<MeetingQuestions>,
    pub practice: Arc<PracticeService>,
    documents: Arc<DocumentStore>,
    pub autosave: Arc<TranscriptAutosave>,
    pub recordings: Arc<Recordings>,
    pub ear: Arc<FakeEar>,
    pub live_ear: Arc<FakeEar>,
    pub saved: Arc<SavedPeople>,
    pub people: Arc<People>,
    pub finished: Arc<Finished>,
    /// The app is on its way out.
    pub leaving: Arc<AtomicBool>,
    pub unfinished: Arc<Unfinished>,
    /// Not connected, until a test says so.
    pub diary: Arc<MadeUpDiary>,
    pub which_event: Arc<WhichEvent>,
    pub notices: Arc<Notices>,
    /// The event that the next order to listen is about, as in App.
    pub begins_with: Arc<Mutex<Option<Event>>>,
}

pub(crate) fn new_folder() -> PathBuf {
    crate::test_dir::test_dir("privacy")
}

fn world() -> World {
    world_in(&new_folder())
}

/// One run of the app with this data folder.
pub(crate) fn world_in(dir: &Path) -> World {
    world_with(dir, PATIENCE)
}

/// The same, whose reports wait only so long for the people.
pub(crate) fn world_with(dir: &Path, patience: Duration) -> World {
    let settings = Arc::new(SettingsStore::new(dir.join("settings.json"), Meta { version: "0".into(), platform: "darwin".into(), locale: "en".into() }));
    let meetings = Arc::new(MeetingStore::new(dir.join("meetings.json")));
    let llm: Arc<dyn Chat> = Arc::new(Llm::new(settings.clone()));
    let private = PrivateModelService::new(settings.clone());
    let reports = ReportGenerator::new(llm.clone(), private.clone(), meetings.clone(), settings.clone());
    let questions = MeetingQuestions::new(llm.clone(), private.clone(), meetings.clone(), settings.clone());
    let socket = LastSocket::default();
    let autosave = TranscriptAutosave::new(dir.join("Documents"), dir.join("transcripts"));
    autosave.follow(&meetings);
    let recordings = Recordings::new(dir.join("recordings"), settings.clone());
    recordings.follow(&reports, &meetings);
    let (on_sound, on_sound_end) = recordings.hooks();
    let ear = FakeEar::new(true);
    let live_ear = FakeEar::new(true);
    let saved = Arc::new(SavedPeople::new(dir.join("people.json"), KEY));
    let people = People::with_patience(ear.clone(), saved.clone(), recordings.clone(), meetings.clone(), autosave.clone(), patience);
    people.follow(&reports);
    let (finished, leaving) = (Arc::new(Finished::new(people.clone(), recordings.clone(), reports.clone())), Arc::new(AtomicBool::new(false)));
    let [files, files_f, files_d, files_s] = std::array::from_fn(|_| autosave.clone());
    let (follows, on_its_way_out, settings_s) = (finished.clone(), leaving.clone(), settings.clone());
    let session = RecordingSession::new(SessionDeps {
        settings: settings.clone(),
        meetings: meetings.clone(),
        asr_model: None,
        refine: None,
        cloud_transcription: Arc::new(|| false),
        on_storing: Some(Arc::new(move |m| files.before_storing(m))),
        on_finished: Some(Arc::new(move |m| {
            files_f.finish(m);
            follows.go_on(&m.id, on_its_way_out.load(Ordering::SeqCst));
        })),
        on_discarded: Some(Arc::new(move |id| files_d.discard(id))),
        on_started: Some(Arc::new(move || {
            if !settings_s.get().keep_meetings_local {
                files_s.ask_for_the_folder();
            }
        })),
        on_sound: Some(on_sound),
        on_sound_end: Some(on_sound_end),
        names: Some(Arc::new(LiveNames::new(live_ear.clone(), saved.clone()))),
        create_socket: Some(fake_sockets(socket.clone())),
    });
    let draft = Arc::downgrade(&session);
    autosave.set_draft(Arc::new(move || draft.upgrade()?.draft()));
    let (draft, files) = (Arc::downgrade(&session), autosave.clone());
    let unfinished = Unfinished::new(dir, Arc::new(move || Some(files.with_file(draft.upgrade()?.draft()?))));
    let copy = Arc::downgrade(&unfinished);
    autosave.before_a_change(move || drop(copy.upgrade().map(|copy| copy.save())));
    let documents = Arc::new(DocumentStore::new(dir.join("documents.json")));
    let background = documents.clone();
    let chat = ChatService::new(ChatDeps {
        settings: settings.clone(),
        llm: llm.clone(),
        session: session.clone(),
        capture: Arc::new(|| Box::pin(async { Ok(Capture { base64: String::new(), width: 0, height: 0 }) })),
        hide_for_capture: None,
        can_auto_answer: None,
        documents: Some(Arc::new(move |question| background.for_question(question, documents::ANSWER_CHARS, "en"))),
    });
    log_lifecycle(&session, &chat, &settings);
    let suggestions = SuggestionService::new(settings.clone(), llm.clone(), session.clone(), chat.clone());
    connect(&session, &chat, &suggestions, Default::default(), utterance_heard);
    let practice = PracticeService::with_timing(PracticeDeps { session: session.clone(), llm, private, meetings: meetings.clone(), settings: settings.clone(), documents: documents.clone(), voice: FakeVoice::new(), hand_on_sound: Arc::new(|| Box::pin(async {})) }, QUICK);
    let (diary, notices, begins_with) = (Arc::new(MadeUpDiary::with(Access::NotAsked)), Arc::new(Notices::default()), Arc::new(Mutex::new(None)));
    let calendar = Arc::new(Calendar::new(diary.clone(), settings.clone(), || {}));
    let which_event = Arc::new(WhichEvent { calendar, session: session.clone(), meetings: meetings.clone(), autosave: autosave.clone(), settings: settings.clone(), notices: notices.clone(), told: Default::default() });
    let (looks, with) = (Arc::downgrade(&which_event), begins_with.clone());
    session.events.on("started", move |_| looks.upgrade().unwrap().begins(with.lock().unwrap().take()));
    World { dir: dir.into(), settings, meetings, session, socket, chat, suggestions, reports, questions, practice, documents, autosave, recordings, ear, live_ear, saved, people, finished, leaving, unfinished, diary, which_event, notices, begins_with }
}

impl World {
    pub fn set(&self, slot: &str, server: &TestServer) {
        self.settings.update(&json!({ slot: { "baseUrl": server.url, "model": "m", "key": "" } }), Origin::Local);
    }

    /// The engine that was opened last.
    pub fn engine(&self) -> Arc<FakeSocket> {
        self.socket.lock().unwrap().clone().unwrap()
    }

    pub fn hear(&self, text: &str) {
        said(&self.engine(), text, "them", true);
    }

    pub fn saved_file(&self) -> PathBuf {
        self.dir.join("people.json")
    }

    /// The same with its place in the sound, in ms.
    pub fn hear_between(&self, text: &str, channel: &str, from: f64, to: f64) {
        said_between(&self.engine(), text, channel, from, to);
    }

    /// What a sentence of the other side sounds like, with its place.
    pub fn sounds_like(&self, from: f64, to: f64) {
        sounded_between(&self.engine(), from, to);
    }

    /// Asks in chat; the question must have reached `main`, because chat drops one without a word while it is busy.
    pub async fn ask(&self, main: &TestServer, text: &str) {
        until("the answer before this question", || !self.chat.is_busy()).await;
        self.chat.clone().send(text.into(), None).await;
        assert_eq!(self.chat.history().last().unwrap().kind, "text", "answered, not refused");
        assert!(main.requests().iter().any(|body| last_message(body) == text), "\"{text}\" was never sent");
    }

    /// Asks about the stored meetings: one of them, or all.
    pub async fn ask_meetings(&self, question: &str, meeting: Option<&str>, include_private: bool) -> Result<Value, String> {
        self.questions.ask(Ask { question: question.into(), meeting_id: meeting.map(String::from), include_private }).await
    }

    /// The only private meeting there is.
    fn private_meeting(&self) -> Meeting {
        self.meetings.list().into_iter().find(Meeting::is_local_only).expect("a private meeting")
    }

    /// Presses the report button and waits until the report is written, or has failed. The button does nothing while
    /// the report before it still ends, and there is none for a meeting that has one, so the old one goes first.
    async fn make_report(&self) -> Meeting {
        let id = self.private_meeting().id;
        until("the end of the report before", || !self.reports.is_running(&id)).await;
        if self.private_meeting().summary.is_some() {
            self.meetings.update(&id, true, |m| m.summary = None);
        }
        self.reports.make(&id, false).unwrap();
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
        // Both sides are in the middle of a sentence, and the engine hands on its last words while the session ends.
        live_from(&self.engine(), "So SECRET-42 it is, and when", "them");
        live_from(&self.engine(), "I thought SECRET-42 was", "you");
        let socket = self.socket.lock().unwrap().clone().unwrap();
        let s = Arc::downgrade(&socket);
        *socket.at_the_end.lock().unwrap() = Some(Arc::new(move || said(&s.upgrade().unwrap(), "One last thing about SECRET-42", "them", true)));
    }
}

/// The mail that the user sends after a private meeting is made of its report, so it is written by the private model or not
/// at all. The others leave this computer only by the user's own press, and nothing of them is sent to a model.
#[tokio::test]
async fn the_mail_about_a_private_meeting_reaches_the_private_model_only() {
    const MAIL: &str = "**SUBJECT:**\nWalrus\n\n**MAIL:**\nHello,\n\nThe tusk budget was agreed.";
    let main = TestServer::start(vec![Reply::Text("It means ninety thousand a year."), Reply::Text("**Noted.**")]);
    let private = TestServer::start(vec![Reply::Text(PRIVATE_REPORT), Reply::Text(MAIL), Reply::Status(500), Reply::Status(500), Reply::Text(MAIL)]);
    let w = world();
    w.set("privateModel", &private);
    w.private_meeting_running(&main).await;
    w.session.finish().await.unwrap();
    until("the report", || w.private_meeting().summary.is_some()).await;
    let (before, id) = (main.requests().len(), w.private_meeting().id);
    let after = AfterMeeting {
        meetings: w.meetings.clone(),
        settings: w.settings.clone(),
        reports: w.reports.clone(),
        desktop: Arc::new(MadeUpDesktop::default()),
        printer: Arc::new(MadeUpPrinter::default()),
        reminders: Arc::new(MadeUpReminders::with(Access::Connected)),
        adding: Default::default(),
        saving: Default::default(),
    };

    assert_eq!(after.write_mail(&id).await.unwrap()["body"], "Hello,\n\nThe tusk budget was agreed.");
    let asked = private.requests().pop().unwrap();
    assert!(asked.contains("The tusk budget was agreed.") && !asked.contains("SECRET-42"), "the report, and not what was said: {asked}");
    // A failure does not send it anywhere else, and neither does the switch when it is off again.
    assert!(after.write_mail(&id).await.is_err());
    keep_local(&w.session, false);
    after.write_mail(&id).await.unwrap();
    assert_eq!(private.requests().len(), 5);
    w.settings.update(&json!({ "privateModel": null }), Origin::Local);
    assert_eq!(after.write_mail(&id).await.unwrap_err(), "Set a private model in Settings first.");
    after.open_mail(&id, "Walrus", "The tusk budget was agreed.").await.unwrap();
    let _ = after.save_pdf(&id).await;

    assert_eq!((main.requests().len(), private.requests().len()), (before, 5));
    assert_no_secrets(&main.requests()[before..]);
}

/// An event whose title and names have the word MAGNOLIA, and its addresses the word tulip. One address stands in the title.
fn magnolia() -> Event {
    let guests = vec![guest("Ayşe MAGNOLIA", "tulip.ayse@example.com"), guest("", "tulip.can@example.com"), Guest { group: true, ..guest("Tulip team", "tulip.team@example.com") }];
    Event { id: "the id of MAGNOLIA".into(), title: "Plan of MAGNOLIA with tulip.ayse@example.com".into(), start: now_ms() - 60_000.0, end: now_ms() + 1_800_000.0, guests, ..event("", 0.0) }
}

impl World {
    /// A meeting with that event, in which everything asks a model that can: the auto-answer, the suggestions, a question and
    /// the screen.
    async fn meeting_with_an_event(&self) -> Meeting {
        *self.diary.access.lock().unwrap() = Access::Connected;
        *self.diary.events.lock().unwrap() = Some(vec![magnolia()]);
        self.settings.update(&json!({ "autoAnswer": "off", "suggestions": true }), Origin::Local);
        self.session.start().await.unwrap();
        self.hear("We decide on the offer next week, and what do you think of the budget for the spring campaign?");
        until("the event", || self.session.draft().is_some_and(|m| m.event.is_some())).await;
        self.settings.update(&json!({ "autoAnswer": "always" }), Origin::Local);
        self.hear("And what do you think of the budget for the summer campaign?");
        until("the auto-answer", || self.chat.history().len() == 2 && !self.chat.is_busy()).await;
        self.suggestions.clone().refresh().await;
        self.chat.clone().send("What was decided?".into(), None).await;
        let _ = self.chat.clone().screenshot(None).await;
        let id = self.session.finish().await.unwrap().id;
        until("the report", || !self.reports.is_running(&id) && !self.people.is_finding(&id)).await;
        self.meetings.get(&id).unwrap()
    }
}

fn those_with<'a>(requests: &'a [String], word: &str) -> Vec<&'a String> {
    requests.iter().filter(|body| body.to_lowercase().contains(&word.to_lowercase())).collect()
}

/// The report is the only one that gets the title and the names, and nobody gets an address or the name of a group.
#[tokio::test]
async fn an_event_reaches_the_report_only_and_an_address_nobody() {
    let main = TestServer::start(vec![Reply::Text("**TITLE:**\nThe offer\n\n**OVERVIEW:**\nIt was agreed.")]);
    let w = world();
    w.set("ownKey", &main);
    let m = w.meeting_with_an_event().await;
    assert!(m.title.contains("MAGNOLIA") && m.event.is_some() && m.summary.is_some());
    let asked = main.requests();
    assert!(asked.len() >= 5, "the answer, the suggestions, the question, the screen and the report: {}", asked.len());
    let with_it = those_with(&asked, "magnolia");
    assert!(with_it.len() == 1 && with_it[0].contains("Title: Plan of MAGNOLIA with") && with_it[0].contains("Invited: Ayşe MAGNOLIA"), "{with_it:#?}");
    assert!(those_with(&asked, "tulip").is_empty());
    // A question about the meetings names each one by its title.
    w.ask_meetings("What about the offer?", None, false).await.unwrap();
    let asked = main.requests().pop().unwrap();
    assert!(asked.contains("Plan of MAGNOLIA with") && !asked.contains("tulip"), "{asked}");
}

#[tokio::test]
async fn the_event_of_a_private_meeting_reaches_the_private_model_only() {
    let main = TestServer::start(vec![Reply::Text("Noted.")]);
    let private = TestServer::start(vec![Reply::Text(PRIVATE_REPORT)]);
    let w = world();
    w.set("ownKey", &main);
    keep_local(&w.session, true);
    let m = w.meeting_with_an_event().await;
    assert!(m.is_local_only() && m.event.is_some() && m.summary.is_none(), "without a private model there is no report");
    w.set("privateModel", &private);
    w.make_report().await;
    w.which_event.choose(&m.id, None).await.unwrap();
    w.which_event.choose(&m.id, Some(&magnolia().id)).await.unwrap();
    w.ask_meetings("What about the offer?", Some(&m.id), true).await.unwrap();
    assert!(those_with(&main.requests(), "magnolia").is_empty() && those_with(&main.requests(), "tulip").is_empty());
    let asked = private.requests();
    assert!(asked.len() == 2 && those_with(&asked, "magnolia").len() == 2 && those_with(&asked, "tulip").is_empty(), "{asked:#?}");
}

#[tokio::test]
async fn the_log_holds_nothing_of_an_event() {
    let main = TestServer::start(vec![Reply::Text("**TITLE:**\nThe offer")]);
    let w = world();
    w.set("ownKey", &main);
    let id = w.meeting_with_an_event().await.id;
    let failed = |result: Result<(), String>| crate::log_failure("meetings:event", &result.unwrap_err());
    failed(w.which_event.choose(&id, Some("no id of MAGNOLIA")).await);
    w.which_event.choose(&id, None).await.unwrap();
    w.which_event.near(&id).await.unwrap();
    w.which_event.choose(&id, Some(&magnolia().id)).await.unwrap();
    // One that came with the order to listen, one that comes too late, and a permission that is lost.
    *w.begins_with.lock().unwrap() = Some(magnolia());
    w.session.start().await.unwrap();
    w.hear("Something else.");
    w.session.finish().await.unwrap();
    w.diary.answers_now.forget_permits(1000);
    w.session.start().await.unwrap();
    until("the question", || w.diary.answers_now.available_permits() == 0 && w.diary.read.load(std::sync::atomic::Ordering::SeqCst) >= 4).await;
    w.session.finish().await;
    w.diary.answers_now.add_permits(1);
    let told = |about: &str| crate::logger::lines().iter().any(|line| line.contains("[calendar]") && line.contains(about));
    until("the late answer", || told("but it is over")).await;
    *w.diary.access.lock().unwrap() = Access::Refused;
    w.session.start().await.unwrap();
    until("the permission", || told("macOS does not allow it any more")).await;
    w.session.finish().await;

    for about in ["the meeting has an event with 3 guests", "taken the event of a meeting away", "chosen an event with 3 guests"] {
        assert!(told(about), "nothing was logged about: {about}");
    }
    let lines = crate::logger::lines();
    let told: Vec<_> = lines.iter().filter(|line| line.to_lowercase().contains("magnolia") || line.to_lowercase().contains("tulip")).collect();
    assert!(told.is_empty(), "{told:#?}");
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
    for words in ["So SECRET-42 it is, and when", "I thought SECRET-42 was"] {
        assert_eq!(meeting.full_transcript_text.matches(words).count(), 1, "{}", meeting.full_transcript_text);
        assert!(private.requests()[0].contains(words), "the report has them too");
    }

    // A failed one, and a retry.
    assert_eq!(w.make_report().await.status, "failed");
    assert_eq!(private.requests().len(), 3);
    assert_eq!(w.make_report().await.title, "Codename Walrus");
    assert_eq!(private.requests().len(), 4);

    // The app was closed during its report and starts again.
    w.meetings.update(&meeting.id, true, |m| (m.status, m.summary) = ("processing".into(), None));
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
async fn questions_about_meetings_take_private_text_to_the_private_model_only() {
    let main = TestServer::start(vec![Reply::Text("It means ninety thousand a year."), Reply::Text("**Noted.**")]);
    let asked_main = TestServer::start(vec![Reply::Text("**TITLE:**\nLaunch plan\n\n**OVERVIEW:**\nThe launch was set."), Reply::Text("In May [2].")]);
    let private = TestServer::start(vec![Reply::Text(PRIVATE_REPORT), Reply::Text("SECRET-42 [1], as the tusk budget says.")]);
    let w = world();
    w.set("privateModel", &private);
    w.private_meeting_running(&main).await;
    w.session.finish().await.unwrap();
    let id = w.private_meeting().id;
    until("the private report", || !w.reports.is_running(&id) && w.private_meeting().summary.is_some()).await;

    // A meeting that is not private, about the same things.
    w.set("ownKey", &asked_main);
    w.settings.update(&json!({ "autoAnswer": "off", "suggestions": false }), Origin::Local);
    keep_local(&w.session, false);
    w.session.start().await.unwrap();
    w.hear("The board has decided on the offer, and the launch is in May.");
    let normal = w.session.finish().await.unwrap().id;
    until("its report", || !w.reports.is_running(&normal) && w.meetings.get(&normal).unwrap().summary.is_some()).await;
    let counts = || (asked_main.requests().len(), private.requests().len());
    assert_eq!(counts(), (1, 1));

    // All meetings: the private one is counted, and that is all the main endpoint could tell about it.
    let question = "What did the board decide about the offer?";
    let answer = w.ask_meetings(question, None, false).await.unwrap();
    assert_eq!((counts(), answer["leftOut"].clone()), ((2, 1), json!(1)));
    assert!(asked_main.requests()[1].contains("The board has decided on the offer") && asked_main.requests()[1].contains("Launch plan"));

    // The private one, open.
    let answer = w.ask_meetings(question, Some(&id), false).await.unwrap();
    assert_eq!((counts(), answer["sources"][0]["meetingId"].clone()), ((2, 2), json!(id)));
    assert!(private.requests()[1].contains("SECRET-42") && private.requests()[1].contains("Codename Walrus"));
    w.ask_meetings("And who said that?", None, false).await.unwrap();

    // Included, twice, so that its thread holds private answers; then left out again.
    for _ in 0..2 {
        assert_eq!(w.ask_meetings(question, None, true).await.unwrap()["leftOut"], 0);
    }
    assert_eq!(counts(), (3, 4));
    assert!(private.requests()[3].matches("the tusk budget says").count() == 1 && private.requests()[3].contains("the launch is in May"));
    w.ask_meetings("And who said that?", None, false).await.unwrap();
    w.ask_meetings("What does the launch cost?", Some(&normal), false).await.unwrap();
    assert_eq!(counts(), (5, 4));

    // Without a private model, private text goes nowhere.
    w.settings.update(&json!({ "privateModel": Value::Null }), Origin::Local);
    for (meeting, include_private) in [(None, true), (Some(id.as_str()), false), (Some(normal.as_str()), true)] {
        assert_eq!(w.ask_meetings(question, meeting, include_private).await.unwrap_err(), "Set a private model in Settings first.");
    }
    assert_eq!(counts(), (5, 4));
    assert_no_secrets(&asked_main.requests());
}

#[tokio::test]
async fn without_a_private_model_nothing_is_sent_at_all() {
    let main = TestServer::start(vec![Reply::Text("It means ninety thousand a year."), Reply::Text("**Noted.**")]);
    let private = TestServer::start(vec![Reply::Text(PRIVATE_REPORT)]);
    let w = world();
    w.private_meeting_running(&main).await;
    let before = main.requests().len();
    w.session.finish().await.unwrap();
    assert_eq!(w.reports.make(&w.private_meeting().id, false).unwrap_err(), "Set a private model in Settings to make this report.");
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
async fn a_practice_sends_none_of_its_words_and_leaves_no_meeting() {
    let main = TestServer::start(vec![Reply::Text("**Noted.**")]);
    let w = world();
    w.set("ownKey", &main);
    w.settings.update(&json!({ "autoAnswer": "always", "suggestions": true }), Origin::Local);
    w.session.start_practice().await.unwrap();
    // Enough for an auto-answer and for a first suggestion in a meeting, from either side.
    let words = "SECRET-42 is what I would earn, and I led the migration there for two years. ".repeat(3);
    let practise = |channel: &str| said(&w.socket.lock().unwrap().clone().unwrap(), &words, channel, true);
    practise("you");
    practise("them");
    assert!(!w.chat.clone().answer_last().await);
    w.suggestions.clone().refresh().await;
    // Suggestions wait two seconds for more words.
    tokio::time::sleep(Duration::from_millis(2600)).await;
    assert!(main.requests().is_empty() && w.chat.history().is_empty());

    // The user may still ask something: during the practice, and after it.
    w.ask(&main, "What about parental leave?").await;
    w.session.end_practice();
    w.ask(&main, "Write a mail").await;
    assert_eq!(main.requests().len(), 2);
    assert!(main.requests().iter().all(|body| !body.contains("SECRET-42")));

    // Quitting in the middle of one.
    w.session.start_practice().await.unwrap();
    practise("you");
    assert!(w.session.finish().await.is_none());
    assert!(w.meetings.list().is_empty());

    // The next meeting is listened to as always.
    w.session.start().await.unwrap();
    w.hear("The launch is in May");
    until("the auto-answer", || main.requests().len() == 3).await;
    assert!(main.requests()[2].contains("The launch is in May") && !main.requests()[2].contains("SECRET-42"));
}

#[tokio::test]
async fn a_private_practice_reaches_only_the_private_model() {
    const FEEDBACK: &str = "WORKED\n- SECRET-42 was clear\n\nIMPROVE\n- Name the year\n\nANSWER 1\nI earned SECRET-42.";
    let main = TestServer::start(vec![Reply::Text("**Noted.**")]);
    // The first feedback fails, with its repeat.
    let private = TestServer::start(vec![Reply::Text("What did you earn?"), Reply::Text("Why was SECRET-42 so low?"), Reply::Status(500), Reply::Status(500), Reply::Text(FEEDBACK)]);
    let w = world();
    w.set("ownKey", &main);
    w.set("privateModel", &private);
    w.settings.update(&json!({ "autoAnswer": "always", "suggestions": true }), Origin::Local);
    w.meetings.save(Meeting { id: "m".into(), title: "Launch".into(), status: "completed".into(), full_transcript_text: "Them: We earned a lot in May".into(), ..Default::default() }, false);

    keep_local(&w.session, true);
    w.practice.start(PracticeInput { who: "SECRET Ada".into(), topic: "SECRET salary talk".into(), questions: 2, use_documents: false }).await.unwrap();
    let at = |phase: &'static str, n: usize| {
        let practice = w.practice.clone();
        // One look at both: between two, the practice can go from "answering" 1 to question 2, which looks like
        // "answering" 2.
        let is_there = move || {
            let state = practice.state();
            state["phase"] == phase && state["n"] == n
        };
        async move { until(&format!("{phase} {n}"), is_there).await }
    };
    // From here on it is off: the practice stays private.
    keep_local(&w.session, false);
    let words = "SECRET-42 is what I earned, and I led the migration there for two years. ".repeat(3);
    for n in 1..=2 {
        at("answering", n).await;
        said(&w.socket.lock().unwrap().clone().unwrap(), &words, "you", true);
        assert!(!w.chat.clone().answer_last().await);
        w.suggestions.clone().refresh().await;
        w.ask(&main, &format!("What about parental leave in year {n}?")).await;
        w.practice.next();
    }
    at("error", 2).await;
    let ended = Instant::now();
    assert_eq!((main.requests().len(), private.requests().len()), (2, 4));
    let practice = w.private_meeting();
    assert!(practice.is_practice() && practice.status == "failed" && practice.full_transcript_text.contains("SECRET-42"));

    // The app was closed during the feedback and starts again.
    w.practice.stop().await;
    w.meetings.update(&practice.id, true, |m| m.status = "processing".into());
    let restarted = ReportGenerator::new(Arc::new(Llm::new(w.settings.clone())), PrivateModelService::new(w.settings.clone()), w.meetings.clone(), w.settings.clone());
    restarted.resume_unfinished().await;
    assert_eq!(w.private_meeting().status, "failed");
    // No report by any other way either.
    w.reports.after_meeting(&practice.id);
    assert!(w.reports.make(&practice.id, false).is_err());

    // The feedback, written again from what is stored.
    w.practice.write_feedback(&practice.id).unwrap();
    until("the feedback", || w.private_meeting().summary.is_some()).await;
    assert_eq!((main.requests().len(), private.requests().len()), (2, 5));
    assert!(private.requests().iter().all(|b| b.contains("SECRET Ada")));

    // Chat, suggestions, and questions about the meetings: all of them, with the private ones, and the practice itself.
    w.ask(&main, "Write a mail").await;
    assert!(!w.chat.clone().answer_last().await);
    w.suggestions.clone().refresh().await;
    let question = "How much was earned?";
    w.ask_meetings(question, None, false).await.unwrap();
    assert_eq!((main.requests().len(), private.requests().len()), (4, 5));
    w.ask_meetings(question, None, true).await.unwrap();
    w.ask_meetings(question, Some(&practice.id), false).await.unwrap();
    assert_eq!((main.requests().len(), private.requests().len()), (4, 7));
    assert!(!private.requests()[5].contains("SECRET-42") && private.requests()[6].contains("SECRET-42"), "a practice is no meeting to ask about");

    // Suggestions wait two seconds for more words.
    tokio::time::sleep(Duration::from_millis(2600).saturating_sub(ended.elapsed())).await;
    assert_eq!(main.requests().len(), 4);
    for body in main.requests() {
        assert!(!body.contains("SECRET"), "it reached the main endpoint: {body}");
    }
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
    w.meetings.update("p", true, |m| m.summary = None);
    assert!(w.reports.make("p", false).is_err());
    assert!(main.requests().is_empty());
}

/// Every file of a run.
#[cfg(unix)]
fn files_in(dir: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path());
    entries.flat_map(|path| if path.is_dir() { files_in(&path) } else { vec![path] }).collect()
}

/// What is in it. A new copy that has just taken the place of the old file is read there.
#[cfg(unix)]
fn content(file: &Path) -> Vec<u8> {
    std::fs::read(file).unwrap_or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { vec![] } else { panic!("{file:?}: {e}") })
}

/// A voice print as somebody would write it down.
#[cfg(unix)]
const PRINT_DIGITS: [&str; 2] = ["0.123456", "0.12345"];

#[cfg(unix)]
fn no_file_has_a_voice_print(dir: &Path) {
    let bytes = crate::people::tests::PRINT.to_le_bytes();
    let files = files_in(dir);
    assert!(files.iter().any(|file| file.ends_with("meetings.json")), "{files:?}");
    for file in files {
        let content = content(&file);
        let text = String::from_utf8_lossy(&content);
        assert!(!PRINT_DIGITS.iter().any(|digits| text.contains(digits)) && !content.windows(4).any(|four| four == bytes), "a voice print is in {file:?}");
    }
}

/// The user calls both people on the other side MACADAMIA.
#[cfg(unix)]
#[tokio::test]
async fn a_name_goes_where_the_transcript_goes_and_a_voice_print_goes_nowhere() {
    let main = TestServer::start(vec![Reply::Text("**TITLE:**\nThe offer\n\n**OVERVIEW:**\nIt was agreed.")]);
    let private = TestServer::start(vec![Reply::Text("**TITLE:**\nThe offer\n\n**OVERVIEW:**\nMACADAMIA sends it.")]);
    let dir = new_folder();
    let w = world_in(&dir);
    w.settings.update(&json!({ "autoAnswer": "off" }), Origin::Local);
    w.set("ownKey", &main);
    w.set("privateModel", &private);
    let over = |id: &str| {
        let (id, people, reports) = (id.to_string(), w.people.clone(), w.reports.clone());
        async move { until("the people and the report", || !people.is_finding(&id) && !reports.is_running(&id)).await }
    };
    for (is_private, model) in [(true, &private), (false, &main)] {
        keep_local(&w.session, is_private);
        w.talk().await;
        let id = w.session.finish().await.unwrap().id;
        over(&id).await;
        assert_eq!(w.meetings.get(&id).unwrap().people.len(), 2);
        no_file_has_a_voice_print(&dir); // a new name would take away what is kept with an old one
        w.people.name(&id, 0, "Ayşe MACADAMIA").unwrap();
        // The text file cannot be written, and that is in the log.
        let folder = dir.join(if is_private { "transcripts" } else { "Documents" });
        let rights = |mode| std::fs::set_permissions(&folder, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
        rights(0o500);
        w.people.name(&id, 1, "Mehmet MACADAMIA").unwrap();
        rights(0o700);
        crate::log_failure("meetings:name", &w.people.name(&id, 7, "Zeynep MACADAMIA").unwrap_err());

        let before = model.requests().len();
        w.reports.make(&id, true).unwrap();
        over(&id).await;
        w.ask_meetings("Who sends the offer?", Some(&id), false).await.unwrap();
        // About all meetings the main model is asked, and it is told of the private one only that it was left out.
        if !is_private {
            w.ask_meetings("Who sends the offer?", None, false).await.unwrap();
        }
        assert_eq!(model.requests()[before..].iter().filter(|body| body.contains("Ayşe MACADAMIA: I send the offer")).count(), if is_private { 2 } else { 3 });
        if is_private {
            w.ask(&main, "Write a mail about it").await;
            assert!(!main.requests().is_empty() && main.requests().iter().all(|body| !body.contains("MACADAMIA")), "a name reached the main endpoint");
        }
    }

    assert_eq!(w.ear.asked.lock().unwrap().len(), 2, "there were voice prints");
    for body in main.requests().iter().chain(&private.requests()) {
        assert!(!PRINT_DIGITS.iter().any(|digits| body.contains(digits)), "{body}");
    }
    no_file_has_a_voice_print(&dir);
    let lines = crate::logger::lines();
    assert!(lines.iter().any(|l| l.contains("the text file of a meeting could not be written again")));
    let told: Vec<_> = lines.iter().filter(|l| l.contains("MACADAMIA") || PRINT_DIGITS.iter().any(|digits| l.contains(digits))).collect();
    assert!(told.is_empty(), "{told:#?}");
}

/// The files in which this is, as a text or in its bytes.
#[cfg(unix)]
fn files_with(dir: &Path, words: &str) -> Vec<String> {
    let has = |file: &PathBuf| content(file).windows(words.len()).any(|part| part == words.as_bytes());
    files_in(dir).into_iter().filter(has).map(|file| file.file_name().unwrap().to_string_lossy().into_owned()).collect()
}

/// The user has the voice of MACADAMIA remembered, who is recognised in the next meeting, and forgets it. Whoever speaks
/// with them is not saved. The voices of both have the digits of PRINT in them.
#[cfg(unix)]
#[tokio::test]
async fn a_saved_voice_is_sealed_nobody_elses_is_kept_and_a_forgotten_one_is_gone() {
    for is_private in [true, false] {
        let main = TestServer::start(vec![Reply::Text("**TITLE:**\nThe offer\n\n**OVERVIEW:**\nIt was agreed.")]);
        let private = TestServer::start(vec![Reply::Text("**TITLE:**\nThe offer\n\n**OVERVIEW:**\nIt is agreed.")]);
        let dir = new_folder();
        let w = world_in(&dir);
        w.settings.update(&json!({ "autoAnswer": "off" }), Origin::Local);
        w.set("ownKey", &main);
        w.set("privateModel", &private);
        keep_local(&w.session, is_private);

        let first = w.long_talk(a_voice(), another_voice()).await;
        no_file_has_a_voice_print(&dir);
        assert!(files_with(&dir, "sealed").is_empty(), "nobody was chosen");
        w.people.name(&first.id, 0, "Ayşe MACADAMIA").unwrap();
        w.people.remember(&first.id, 0, false).await.unwrap();
        no_file_has_a_voice_print(&dir);
        assert_eq!(files_with(&dir, "sealed"), ["people.json"]);
        let sealed = std::fs::read(w.saved_file()).unwrap();

        // The next one, while it goes on: she speaks, and then the stranger.
        w.live_ear.prints.lock().unwrap().extend([Ok(Some(a_voice())), Ok(Some(another_voice()))]);
        w.session.start().await.unwrap();
        w.session.send_audio(&[1; 8 * 64_000]);
        for (n, from, words) in [(1, 0.0, "I send the offer on Friday."), (2, 4000.0, "Then we decide in May.")] {
            w.hear_between(words, "them", from, from + 3000.0);
            w.sounds_like(from, from + 3000.0);
            until("the ear", || w.live_ear.alone.lock().unwrap().len() == n).await;
        }
        until("the name", || w.session.transcript().contains("MACADAMIA?")).await;
        w.unfinished.save().unwrap();
        w.autosave.save();
        w.ask(&main, "Who sends the offer?").await;
        assert!(main.requests().last().unwrap().contains("Them (Ayşe MACADAMIA): I send the offer on Friday.\\nThem: Then we decide in May."));
        w.session.cancel();
        w.unfinished.save().unwrap();

        // And after it, with its report. The guess is right, so that her voice goes into the mean.
        let id = w.long_talk(another_voice(), a_voice()).await.id;
        w.people.confirm(&id, 1, true).unwrap();
        until("the voice", || w.saved.all()[0].meetings() == 2).await;
        no_file_has_a_voice_print(&dir);
        assert_ne!(std::fs::read(w.saved_file()).unwrap(), sealed);
        assert_eq!(w.saved.all().iter().map(|p| (p.name.as_str(), p.meetings())).collect::<Vec<_>>(), [("Ayşe MACADAMIA", 2)], "nothing of the stranger");
        let (asked, silent) = if is_private { (&private, &main) } else { (&main, &private) };
        assert!(asked.requests().last().unwrap().contains("Ayşe MACADAMIA: Then we decide in May."));
        assert_eq!(silent.requests().len(), usize::from(is_private), "only the question during the meeting");

        // What goes wrong with the file, of which the log must not say more either.
        std::fs::create_dir_all(dir.join("people.json.tmp").join("x")).unwrap();
        assert!(w.people.remember(&first.id, 1, false).await.is_err() && w.saved.save("Mehmet MACADAMIA", another_voice()).is_err());
        std::fs::remove_dir_all(dir.join("people.json.tmp")).unwrap();
        let elsewhere = SavedPeople::new(w.saved_file(), Safe::Key([9; 32]));
        crate::log_failure("people:list", &elsewhere.list().unwrap_err());

        let saved = w.saved.all()[0].id.clone();
        assert!(!files_with(&dir, &saved).is_empty());
        w.people.forget(Some(&saved)).unwrap();
        assert!(files_with(&dir, &saved).is_empty() && files_with(&dir, "sealed").is_empty() && !w.saved_file().exists());
        no_file_has_a_voice_print(&dir);
        assert!(files_with(&dir, "MACADAMIA").contains(&"meetings.json".to_string()), "the names stay");

        for body in main.requests().iter().chain(&private.requests()) {
            assert!(!PRINT_DIGITS.iter().any(|digits| body.contains(digits)) && !body.contains(&saved), "{body}");
        }
    }
    let lines = crate::logger::lines();
    for about in ["the saved voices cannot be opened", "people.json cannot be written", "people:list failed", "2 people on the other side"] {
        assert!(lines.iter().any(|l| l.contains(about)), "nothing was logged about {about}");
    }
    let told: Vec<_> = lines.iter().filter(|l| l.contains("MACADAMIA") || PRINT_DIGITS.iter().any(|digits| l.contains(digits))).collect();
    assert!(told.is_empty(), "{told:#?}");
}

/// Everything that is said, asked, answered or read in it has the word WALNUT, and the log then has it nowhere.
#[tokio::test]
async fn the_log_holds_no_words_of_a_meeting_a_question_a_document_or_a_practice() {
    let quiet = TestServer::start(vec![Reply::Text("[no-answer]")]);
    let answers = TestServer::start(vec![Reply::Text("WALNUT is no JSON, no report and no feedback. What is WALNUT?")]);
    // Servers that write what they were sent into their errors: the last message, and all of it.
    let (echo, echo_all) = (TestServer::start(vec![Reply::Echo(400, "bad_request")]), TestServer::start(vec![Reply::EchoAll(400)]));
    let failed = |channel: &str, result: Result<Value, String>| crate::log_failure(channel, &result.expect_err(channel));
    let w = world();
    w.documents.add("WALNUT cv.pdf", "WALNUT is where I worked for five years.").unwrap();
    failed("documents:extract", documents::extract_apart("WALNUT.pdf".into(), b"WALNUT".to_vec()).await.map(Value::from));
    // The name of a headset can be that of a person.
    crate::audio_capture::tests::a_microphone_opens("WALNUT’s AirPods");

    // A meeting: checks that need no answer, checks that fail, suggestions, a typed question and the screen.
    w.set("ownKey", &quiet);
    w.settings.update(&json!({ "autoAnswer": "questions", "suggestions": true }), Origin::Local);
    w.session.start().await.unwrap();
    w.hear("We let WALNUT go in March, and please keep that between the two of us for now.");
    until("the check", || quiet.requests().iter().any(|r| r.contains("Decide whether"))).await;
    w.set("ownKey", &answers);
    w.suggestions.clone().refresh().await;
    for server in [&echo, &echo_all] {
        w.set("ownKey", server);
        w.hear("Is WALNUT what we call it from the first of April on, or is that later in the year?");
        until("the failed check", || server.requests().iter().any(|r| r.contains("Decide whether"))).await;
        w.suggestions.clone().refresh().await;
        w.chat.clone().send("What does WALNUT mean for the people who have to work with it?".into(), None).await;
        assert_eq!(w.chat.history().last().unwrap().kind, "error");
        failed("chat:screenshot", w.chat.clone().screenshot(Some("What does the screen say about WALNUT, and is it right?".into())).await);
    }

    // Its report and its text file, whose name has its first words, and questions about it.
    let id = w.session.finish().await.unwrap().id;
    for server in [&echo, &echo_all, &answers] {
        w.set("ownKey", server);
        until("the report before", || !w.reports.is_running(&id)).await;
        w.reports.make(&id, false).unwrap();
        until("the report", || !w.reports.is_running(&id)).await;
        assert_eq!(w.meetings.get(&id).unwrap().status, "failed");
        let asked = w.ask_meetings("Who decided to let WALNUT go, and when was that exactly?", None, false).await;
        if let Err(e) = asked {
            crate::log_failure("meetings:ask", &e);
        }
    }

    // A practice whose first question fails, and whose feedback fails.
    w.set("ownKey", &echo_all);
    w.practice.start(PracticeInput { who: "The head of WALNUT".into(), topic: "Why I want to leave WALNUT this year".into(), questions: 1, use_documents: true }).await.unwrap();
    until("the failed question", || w.practice.state()["phase"] == "error").await;
    w.set("ownKey", &answers);
    w.practice.next();
    until("the question", || w.practice.state()["phase"] == "answering").await;
    said(&w.socket.lock().unwrap().clone().unwrap(), "I want to leave WALNUT because I have learned what I can there.", "you", true);
    w.set("ownKey", &echo);
    w.practice.next();
    until("the failed feedback", || w.practice.state()["phase"] == "error").await;
    w.practice.stop().await;

    let lines = crate::logger::lines();
    for (scope, about) in [
        ("[session]", "transcript saved"), ("[auto-answer]", "no answer needed"), ("[auto-answer]", "failed"), ("[suggestions]", "unreadable"), ("[suggestions]", "failed"),
        ("[reports]", "failed"), ("[practice]", "question 1 failed"), ("[practice]", "feedback failed"), ("[ipc]", "chat:screenshot"), ("[ipc]", "meetings:ask"), ("[ipc]", "documents:extract"),
        ("[audio]", "Microphone: chosen input, Bluetooth"),
    ] {
        assert!(lines.iter().any(|l| l.contains(scope) && l.contains(about)), "nothing was logged about {scope} {about}");
    }
    let told: Vec<_> = lines.iter().filter(|l| l.to_lowercase().contains("walnut")).collect();
    assert!(told.is_empty(), "{told:#?}");
}

/// What the text files of both folders say.
fn text_files(w: &World) -> Vec<String> {
    let files = ["Documents", "transcripts"].map(|folder| std::fs::read_dir(w.dir.join(folder)));
    files.into_iter().flatten().flatten().map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap()).collect()
}

impl World {
    async fn after_the_meeting(&self, id: &str) {
        until("the people and the report", || !self.people.is_finding(id) && !self.reports.is_running(id)).await;
    }

    /// The user presses Listen as soon as the toolbar shows it, while the last session is still being stored or deleted.
    fn listens_at_once(&self) {
        let (session, once) = (Arc::downgrade(&self.session), std::sync::Once::new());
        self.session.events.on("state", move |state| {
            if state["status"] == "idle" {
                once.call_once(|| drop(futures_util::FutureExt::now_or_never(session.upgrade().unwrap().start())));
            }
        });
    }
}

#[tokio::test]
async fn a_session_that_begins_while_the_last_one_is_stored_or_discarded_takes_none_of_its_files() {
    for private in [false, true] {
        for discarded in [false, true] {
            let w = world();
            keep_local(&w.session, private);
            w.session.start().await.unwrap();
            w.hear("The offer is SECRET-42.");
            w.autosave.save();
            assert_eq!(text_files(&w).len(), 1);
            w.hear("And that stays between us.");
            w.listens_at_once();
            if discarded {
                w.session.cancel();
            } else {
                let id = w.session.finish().await.unwrap().id;
                w.after_the_meeting(&id).await;
                let files = text_files(&w);
                assert!(files.len() == 1 && files[0].contains("SECRET-42") && files[0].contains("And that stays between us."), "{files:?}");
                assert_eq!(w.delete(&id).await, Ok(None));
            }
            assert_eq!(text_files(&w), Vec::<String>::new(), "private: {private}, discarded: {discarded}");

            // The next one has a file of its own.
            assert_eq!(w.session.status(), "recording");
            w.hear("We decide in May.");
            w.autosave.save();
            w.session.finish().await.unwrap();
            let files = text_files(&w);
            assert!(files.len() == 1 && files[0].contains("We decide in May."), "{files:?}");
        }
    }
}

/// macOS holds whoever opens Documents until the user has answered it.
#[tokio::test]
async fn while_macos_asks_about_documents_everything_else_goes_on() {
    let server = TestServer::start(vec![Reply::Text("**TITLE:**\nThe offer\n\n**OVERVIEW:**\nIt was agreed.")]);
    let w = world();
    w.set("ownKey", &server);
    w.settings.update(&json!({ "autoAnswer": "off" }), Origin::Local);
    w.autosave.write_apart();
    let question = Question::about(&w.dir.join("Documents"));
    w.session.start().await.unwrap();
    until("the question, which comes with the press on Listen", || question.waiting() == 1).await;
    w.session.send_audio(&[1; 3 * 64_000]);
    w.hear_between("I send the offer on Friday.", "them", 0.0, 3000.0);
    w.ear.answers.lock().unwrap().push_back(Ok(Voices { turns: vec![Turn { from: 0.0, to: 3000.0, voice: 0 }], prints: vec![a_voice()] }));
    w.autosave.save(); // the first minute
    until("the thread of the text files", || question.waiting() == 2).await;

    let began = Instant::now();
    assert_eq!(w.autosave.problem(), None);
    w.hear_between("Then we decide in May.", "them", 3000.0, 3000.0);
    w.unfinished.save().unwrap();
    w.autosave.save(); // the second one
    let first = w.session.finish().await.unwrap().id;
    assert!(MeetingStore::new(w.dir.join("meetings.json")).get(&first).is_some_and(|m| m.transcript.len() == 2), "the archive on the disk has all of it");
    w.after_the_meeting(&first).await;
    assert!(w.meetings.get(&first).unwrap().summary.is_some());
    w.unfinished.tidy(&w.meetings);
    assert!(!w.unfinished.has(&first), "nobody needs the copy any more");
    // The next one, a discarded one, and a name for somebody in the first.
    w.session.start().await.unwrap();
    w.hear("The second meeting.");
    w.autosave.save();
    let second = w.session.finish().await.unwrap().id;
    w.session.start().await.unwrap();
    w.hear("Nobody wants this one.");
    w.autosave.save();
    w.session.cancel();
    w.people.name(&first, 0, "Ayşe").unwrap();
    assert!(began.elapsed() < Duration::from_secs(5), "{:?}", began.elapsed());
    // Quit and a log out give it a moment, and go on.
    assert!(tokio::time::timeout(Duration::from_millis(50), w.autosave.settled()).await.is_err());
    assert!(!w.dir.join("Documents").exists() && w.autosave.problem().is_none());

    drop(question);
    w.autosave.settled().await;
    let files = text_files(&w);
    assert_eq!(files.len(), 2, "{files:?}");
    let of = |id: &str| std::fs::read_to_string(w.meetings.get(id).unwrap().text_file.filter(|file| file.renaming.is_none()).unwrap().path).unwrap();
    assert!(of(&first).contains("Ayşe: I send the offer on Friday.\r\nThem: Then we decide in May.") && of(&second).contains("The second meeting."), "{files:?}");
}

#[tokio::test]
async fn a_deletion_that_waits_for_macos_keeps_nobody_else_waiting() {
    let w = world();
    w.autosave.write_apart();
    w.session.start().await.unwrap();
    w.hear("The offer is SECRET-42.");
    let question = Question::about(&w.dir.join("Documents"));
    let id = w.session.finish().await.unwrap().id;
    w.after_the_meeting(&id).await;
    until("the thread of the text files", || question.waiting() > 0).await;
    let mut deletion = Box::pin(w.delete(&id));
    assert!(tokio::time::timeout(Duration::from_millis(100), &mut deletion).await.is_err());
    drop(question);
    assert_eq!(deletion.await, Ok(None));
    w.autosave.settled().await;
    assert!(w.meetings.get(&id).is_none() && text_files(&w).is_empty());
}

/// When the app ends before the user has answered, or when the answer is no.
#[tokio::test]
async fn a_text_file_that_waits_for_macos_when_the_app_ends_is_written_by_the_next_start() {
    let dir = new_folder();
    let w = world_in(&dir);
    w.session.start().await.unwrap();
    w.hear("I send the offer on Friday.");
    w.autosave.write_apart();
    let question = Question::about(&dir.join("Documents"));
    let id = w.session.finish().await.unwrap().id;
    // The look of the press on Listen can wait too, when its thread began late.
    until("the thread of the text files", || question.waiting() > 0).await;
    // The profile as it is now, without this run.
    let next = new_folder();
    std::fs::create_dir_all(&next).unwrap();
    std::fs::copy(dir.join("meetings.json"), next.join("meetings.json")).unwrap();
    let after = world_in(&next);
    assert_eq!(after.unfinished.recover(&after.meetings, false).len(), 0);
    after.autosave.resume();
    assert!(text_files(&after)[0].contains("I send the offer on Friday."));
    assert_eq!(after.delete(&id).await, Ok(None));
    assert_eq!(text_files(&after), Vec::<String>::new());
}

#[tokio::test]
async fn a_private_session_never_looks_into_documents_and_one_that_turns_private_leaves_nothing_there() {
    for turns in [false, true] {
        let w = world();
        w.autosave.write_apart();
        let question = Question::about(&w.dir.join("Documents"));
        keep_local(&w.session, !turns);
        w.session.start().await.unwrap();
        w.hear("The offer is SECRET-42.");
        w.autosave.save();
        if turns {
            until("the thread of the text files", || question.waiting() == 2).await;
            keep_local(&w.session, true);
            w.autosave.follow_privacy(&w.session);
            drop(question);
            w.autosave.settled().await;
        } else {
            w.autosave.settled().await;
            assert_eq!(question.waiting(), 0);
        }
        assert_eq!((text_files(&w).len(), w.dir.join("Documents").exists()), (1, false), "turns private: {turns}");
    }
}

/// The same for what goes wrong on the disk. The word is in a meeting that a crash cuts short, in every file that cannot
/// be read, and in all that cannot be written or deleted.
#[tokio::test]
async fn the_log_holds_no_words_of_what_the_disk_lost_or_refused() {
    let dir = new_folder();
    let write = |name: &str, content: &str| std::fs::write(dir.join(name), content).unwrap();

    // A meeting whose text file, named after its first words, cannot leave Documents when it turns private. Then a crash.
    let w = world_in(&dir);
    w.session.start().await.unwrap();
    w.hear("We let PISTACHIO go in March, and please keep that between the two of us for now.");
    w.autosave.save();
    let file = std::fs::read_dir(dir.join("Documents")).unwrap().next().unwrap().unwrap().path();
    assert!(file.to_string_lossy().contains("PISTACHIO"), "{file:?}");
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap(); // held by something: a folder is not deleted like a file
    w.settings.update(&json!({ "keepMeetingsLocal": true }), Origin::Local);
    w.autosave.follow_privacy(&w.session);
    assert!(w.autosave.problem().unwrap().contains("PISTACHIO"), "the user hears which file it is");
    w.unfinished.save().unwrap();

    // The next start finds damaged files. An error of serde quotes the value that it did not expect.
    write("settings.json", r#""PISTACHIO""#);
    write("documents.json", r#"[{"id":"d","name":"PISTACHIO cv.pdf","text":"PISTACHIO","enabled":"PISTACHIO"}]"#);
    write("meetings.json", r#"[{"id":"r","title":"PISTACHIO","duration":"PISTACHIO"}]"#);
    write("unfinished-x.json", r#"{"id":"x","startTime":"PISTACHIO"}"#);
    std::fs::create_dir(dir.join("transcripts").join("2026-12-28 14-05 PISTACHIO.txt.tmp")).unwrap(); // half a file that something holds
    let w = world_in(&dir);
    let back = w.unfinished.recover(&w.meetings, false);
    assert!(back.len() == 1 && back[0].is_local_only() && back[0].full_transcript_text.contains("PISTACHIO"), "{back:?}");
    write("meetings.json", r#""PISTACHIO""#);
    assert!(MeetingStore::new(dir.join("meetings.json")).list().is_empty());

    // From here on the disk takes nothing: where a temporary file goes there is a folder, and Documents is a file.
    for name in ["settings.json", "documents.json", "meetings.json"] {
        std::fs::create_dir_all(dir.join(format!("{name}.tmp")).join("x")).unwrap();
    }
    std::fs::remove_dir_all(dir.join("Documents")).unwrap();
    write("Documents", "");
    let prompt = json!({ "id": "p", "title": "PISTACHIO", "content": "I worked for PISTACHIO." });
    w.settings.update(&json!({ "prompts": [prompt], "keepMeetingsLocal": false }), Origin::Local);
    crate::log_failure("documents:add", &w.documents.add("PISTACHIO cv.pdf", "PISTACHIO is where I worked.").unwrap_err());
    w.session.start().await.unwrap();
    w.hear("So PISTACHIO has left us, and the new team begins on the first of April.");
    w.autosave.save();
    let id = w.session.finish().await.unwrap().id;
    assert!(w.settings.unsaved().is_some() && w.meetings.unsaved().is_some() && w.autosave.problem().is_some());
    assert!(w.meetings.get(&id).unwrap().full_transcript_text.contains("PISTACHIO"), "it is in memory");

    let lines = crate::logger::lines();
    let here = dir.to_string_lossy();
    for about in ["settings.json cannot be read", "documents.json cannot be read", "meetings.json cannot be read", "settings.json cannot be written", "documents.json cannot be written", "meetings.json cannot be written"] {
        assert!(lines.iter().any(|l| l.contains("[disk]") && l.contains(&*here) && l.contains(about)), "nothing was logged about {about}");
    }
    for (scope, about) in [
        ("[session]", "could not delete an earlier transcript file"), ("[session]", "could not save the transcript so far"), ("[session]", "could not save the transcript file"),
        ("[session]", "the unfinished meeting cannot be read"), ("[session]", "a meeting that was not finished is in the archive now"), ("[meetings]", "a record cannot be read"), ("[disk]", "a half written file could not be removed"),
        ("[ipc]", "documents:add"),
    ] {
        assert!(lines.iter().any(|l| l.contains(scope) && l.contains(about)), "nothing was logged about {scope} {about}");
    }
    let told: Vec<_> = lines.iter().filter(|l| l.to_lowercase().contains("pistachio")).collect();
    assert!(told.is_empty(), "{told:#?}");
    let _ = std::fs::remove_dir_all(dir);
}
