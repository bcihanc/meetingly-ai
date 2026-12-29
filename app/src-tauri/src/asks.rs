//! The one question that can be on the screen: a call has begun, the call that is recorded has ended, or an event of the
//! calendar with a video link is about to begin. windows.rs has its window, and AskWindow.tsx the words.
//!
//! Nothing in here records or saves anything. What the user answers comes back as an `Order`, and App carries it out like
//! the press of a button. A question that nobody answers goes away, and nothing has happened.
//!
//! A thread of its own looks every two seconds, because Core Audio can hang. The calendar is read ahead of time, because
//! it can take seconds, and the question must not wait for the title. Nothing of an event goes into the log.
//! Event: "changed", when there is another question, or none any more.

use crate::calendar::{self, Access, Calendar, Event, BEGINS_WITHIN};
use crate::calls::{CallEvent, Calls, Microphones, Program};
use crate::events::Events;
use crate::meetings::now_ms;
use crate::session::GoingOn;
use crate::settings::{Origin, SettingsStore};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

const LOOK_EVERY: Duration = Duration::from_secs(2);
const GONE_AFTER: Duration = Duration::from_secs(30);
/// An event is asked about so long before it begins, in ms.
const REMIND_BEFORE: f64 = 60_000.0;
const READ_EVERY: Duration = Duration::from_secs(60);
/// What was read longer ago, in ms, is not believed: the computer has slept, or the calendar does not answer.
const TOO_OLD: f64 = 3.0 * 60_000.0;

#[derive(Clone, Debug, PartialEq)]
enum Ask {
    /// The event is the one that a meeting would be for that begins now.
    Call { program: Program, event: Option<Event> },
    Over { program: Program },
    /// It has a link.
    Event(Event),
}

struct Question {
    id: u64,
    ask: Ask,
    since: Instant,
}

/// `AskAnswer` in shared/types.ts.
#[derive(Deserialize, Clone, Copy, Debug)]
pub struct Answer {
    id: u64,
    say: Say,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Say {
    Yes,
    No,
    Never,
}

/// What the user wants done.
#[derive(Debug, PartialEq)]
pub enum Order {
    /// Start listening. `event` is what the question was about, and `join` the link of the call to open.
    Listen { event: Option<Event>, join: Option<String> },
    Finish,
}

/// The session that runs.
struct Session {
    number: u64,
    began: Instant,
    practice: bool,
    /// It is being saved.
    ending: bool,
    /// The call that it was begun in. Only the end of this one is asked about.
    call: Option<Program>,
}

/// The calendar as it was read, without the calendars that are left out.
struct Reading {
    at: f64,
    events: Vec<Event>,
}

#[derive(Default)]
struct State {
    calls: Calls,
    question: Option<Question>,
    /// The id of the newest question.
    asked: u64,
    session: Option<Session>,
    /// A call that is not part of the session, and waits for its end.
    next: Option<Program>,
    reading: Option<Reading>,
    /// The events that the user was asked about.
    reminded: Vec<String>,
}

impl State {
    fn ask(&mut self, ask: Ask, now: Instant) {
        if let Ask::Call { event: Some(event), .. } | Ask::Event(event) = &ask {
            // The answer to a call is one to its event too.
            self.reminded.push(event.id.clone());
        }
        self.asked += 1;
        self.question = Some(Question { id: self.asked, ask, since: now });
    }

    fn ask_about_call(&mut self, program: Program, now: Instant, wall: f64) {
        let event = calendar::pick(self.events(wall), wall, &[]).cloned();
        self.ask(Ask::Call { program, event }, now);
    }

    fn events(&self, wall: f64) -> &[Event] {
        self.reading.as_ref().filter(|reading| (0.0..TOO_OLD).contains(&(wall - reading.at))).map_or(&[], |reading| &reading.events)
    }

    fn asks_about_the_end(&self) -> bool {
        matches!(self.question, Some(Question { ask: Ask::Over { .. }, .. }))
    }

    /// The session as it is now, however many have begun and ended since the last look.
    fn follow(&mut self, going_on: Option<GoingOn>, now: Instant, wall: f64) {
        match going_on {
            Some(session) if self.session.as_ref().is_none_or(|known| known.number != session.number) => {
                (self.question, self.next) = (None, None);
                let call = self.calls.since(now).filter(|_| !session.practice);
                self.session = Some(Session { number: session.number, began: now, practice: session.practice, ending: session.ending, call });
            }
            Some(session) => {
                if let Some(known) = self.session.as_mut().filter(|_| session.ending) {
                    known.ending = true;
                    // It can only be the one about the end.
                    self.question = None;
                }
            }
            None => {
                if self.session.take().is_some() {
                    self.question = None;
                    if let Some(program) = self.next.take() {
                        self.ask_about_call(program, now, wall);
                    }
                }
            }
        }
    }

    fn notice(&mut self, holders: &[String], ignored: &[String], now: Instant, wall: f64) {
        match self.calls.look(now, holders) {
            Some(CallEvent::Began(program)) => {
                crate::info!("calls", "a call began: {}", program.id);
                if !ignored.iter().any(|id| id == program.id) {
                    self.has_begun(program, now, wall);
                }
            }
            Some(CallEvent::Ended(program)) => {
                crate::info!("calls", "a call ended: {}", program.id);
                self.has_ended(program, !ignored.iter().any(|id| id == program.id), now);
            }
            None => {}
        }
    }

    fn has_begun(&mut self, program: Program, now: Instant, wall: f64) {
        let is_another = self.asks_about_the_end();
        let Some(session) = &mut self.session else { return self.ask_about_call(program, now, wall) };
        if session.practice || session.ending || is_another {
            self.next = Some(program);
        } else if session.call.is_none() && self.calls.since(session.began) == Some(program) {
            // It had the microphone when the session began, and only now it is clear that this is a call.
            session.call = Some(program);
        }
    }

    fn has_ended(&mut self, program: Program, asks: bool, now: Instant) {
        self.next = self.next.filter(|next| *next != program);
        if matches!(&self.question, Some(Question { ask: Ask::Call { program: asked, .. }, .. }) if *asked == program) {
            self.question = None;
        }
        if asks && self.session.as_ref().is_some_and(|session| session.call == Some(program) && !session.ending) {
            self.ask(Ask::Over { program }, now);
        }
    }

    /// Nobody looks any more. A call that is going on then has no end.
    fn forget_calls(&mut self) {
        (self.calls, self.next) = (Calls::default(), None);
        if matches!(&self.question, Some(Question { ask: Ask::Call { .. } | Ask::Over { .. }, .. })) {
            self.question = None;
        }
    }

    fn expire(&mut self, now: Instant) {
        if self.question.as_ref().is_some_and(|question| now - question.since >= GONE_AFTER) {
            // Without an answer a session goes on, also into the next call.
            (self.question, self.next) = (None, None);
        }
    }

    fn remind(&mut self, now: Instant, wall: f64) {
        if self.question.is_some() || self.session.is_some() {
            return;
        }
        let is_due = |event: &&Event| event.link.is_some() && event.start - REMIND_BEFORE <= wall && wall < event.start && !self.reminded.contains(&event.id);
        let due: Vec<Event> = self.events(wall).iter().filter(is_due).cloned().collect();
        if let Some(event) = calendar::pick(&due, wall, &[]) {
            self.ask(Ask::Event(event.clone()), now);
        }
    }

    /// What is to be done now, and the program that the user does not want to be asked about again.
    fn answer(&mut self, Answer { id, say }: Answer) -> (Option<Order>, Option<Program>) {
        if self.question.as_ref().is_none_or(|question| question.id != id) {
            return (None, None);
        }
        match (self.question.take().map(|question| question.ask), say) {
            (Some(Ask::Call { event, .. }), Say::Yes) => (Some(Order::Listen { event, join: None }), None),
            (Some(Ask::Event(event)), Say::Yes) => (Some(Order::Listen { join: event.link.clone(), event: Some(event) }), None),
            (Some(Ask::Over { .. }), Say::Yes) => (Some(Order::Finish), None),
            (Some(Ask::Call { program, .. }), Say::Never) => (None, Some(program)),
            (Some(Ask::Over { .. }), _) => {
                self.next = None;
                if let Some(session) = &mut self.session {
                    session.call = None;
                }
                (None, None)
            }
            _ => (None, None),
        }
    }
}

pub struct Asks {
    microphones: Arc<dyn Microphones>,
    calendar: Arc<Calendar>,
    settings: Arc<SettingsStore>,
    /// The session that is there now. Asked while `state` is locked, so it must not come back here.
    session: Box<dyn Fn() -> Option<GoingOn> + Send + Sync>,
    state: Mutex<State>,
    read_again: Notify,
    pub events: Events,
}

impl Asks {
    pub fn new(microphones: Arc<dyn Microphones>, calendar: Arc<Calendar>, settings: Arc<SettingsStore>, session: impl Fn() -> Option<GoingOn> + Send + Sync + 'static) -> Arc<Asks> {
        Arc::new(Asks { microphones, calendar, settings, session: Box::new(session), state: Default::default(), read_again: Notify::new(), events: Events::default() })
    }

    /// From now on, for as long as the app runs.
    pub fn start(self: &Arc<Self>) {
        let me = self.clone();
        let looks = std::thread::Builder::new().name("calls".into()).spawn(move || loop {
            std::thread::sleep(LOOK_EVERY);
            me.look(Instant::now(), now_ms());
        });
        if let Err(e) = looks {
            crate::warn!("calls", "nobody looks for calls: {e}");
        }
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                me.read_calendar(now_ms()).await;
                let _ = tokio::time::timeout(READ_EVERY, me.read_again.notified()).await;
            }
        });
    }

    /// `Ask` in shared/types.ts, or null. The link stays here: the page has no use for it.
    pub fn state(&self) -> Value {
        match &self.state.lock().unwrap().question {
            None => Value::Null,
            Some(Question { id, ask: Ask::Call { program, event }, .. }) => json!({ "id": id, "kind": "call", "program": program.id, "title": event.as_ref().map_or("", |e| &e.title) }),
            Some(Question { id, ask: Ask::Over { program }, .. }) => json!({ "id": id, "kind": "over", "program": program.id }),
            Some(Question { id, ask: Ask::Event(event), .. }) => json!({ "id": id, "kind": "event", "title": event.title }),
        }
    }

    /// The program that the user has a call with now. None while calls are not noticed.
    pub fn call(&self) -> Option<Program> {
        self.state.lock().unwrap().calls.since(Instant::now())
    }

    /// Changes the state, and tells when the question is another one.
    fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let (result, is_new) = {
            let mut state = self.state.lock().unwrap();
            let id = |state: &State| state.question.as_ref().map(|question| question.id);
            let before = id(&state);
            (change(&mut state), id(&state) != before)
        };
        if is_new {
            self.events.emit("changed", &Value::Null);
        }
        result
    }

    /// `wall` is the time of the calendar, in ms since 1970. `now` stands still while the computer sleeps.
    fn look(&self, now: Instant, wall: f64) {
        let settings = self.settings.get();
        // Before the lock, because it can hang.
        let holders = if settings.notice_calls { self.microphones.holders() } else { vec![] };
        self.change(|state| {
            state.follow((self.session)(), now, wall);
            if settings.notice_calls {
                state.notice(&holders, &settings.ignored_programs, now, wall);
            } else {
                state.forget_calls();
            }
            state.expire(now);
            if settings.remind_events {
                state.remind(now, wall);
            }
        });
    }

    /// A session has begun or ended.
    pub fn session_changed(&self) {
        self.session_changed_at(Instant::now(), now_ms());
    }

    fn session_changed_at(&self, now: Instant, wall: f64) {
        self.change(|state| state.follow((self.session)(), now, wall));
    }

    /// Another calendar may be left out now.
    pub fn settings_changed(&self) {
        self.state.lock().unwrap().reading = None;
        self.read_again.notify_one();
    }

    /// The events that run now or begin soon. Nothing is read before the user has connected the calendar.
    async fn read_calendar(&self, wall: f64) {
        let settings = self.settings.get();
        if !(settings.notice_calls || settings.remind_events) || self.calendar.diary.access() != Access::Connected {
            return;
        }
        // Without an answer the reading before counts until it is too old.
        let Some(mut events) = self.calendar.diary.events(wall, wall + BEGINS_WITHIN).await else { return };
        let Some(left_out) = self.calendar.left_out().await else { return };
        events.retain(|event| !left_out.contains(&event.calendar));
        self.state.lock().unwrap().reading = Some(Reading { at: wall, events });
    }

    /// The user has pressed a button. Nothing when that question has gone: then the press came too late.
    pub fn answer(&self, answer: Answer) -> Option<Order> {
        let (order, never) = self.change(|state| state.answer(answer));
        if let Some(program) = never {
            let mut ignored = self.settings.get().ignored_programs;
            if !ignored.iter().any(|id| id == program.id) {
                ignored.push(program.id.into());
                self.settings.update(&json!({ "ignoredPrograms": ignored }), Origin::Local);
            }
        }
        order
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::tests::{event, MadeUp, NOW};
    use crate::settings::Meta;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::SeqCst};

    /// The programs that hold a microphone, and how often somebody has looked.
    #[derive(Default)]
    struct MadeUpMicrophones {
        holders: Mutex<Vec<String>>,
        looks: AtomicUsize,
    }

    impl Microphones for MadeUpMicrophones {
        fn holders(&self) -> Vec<String> {
            self.looks.fetch_add(1, SeqCst);
            self.holders.lock().unwrap().clone()
        }
    }

    /// The app around the questions. Its clock is a number of seconds, and the calendar's time is NOW at 0.
    struct World {
        asks: Arc<Asks>,
        microphones: Arc<MadeUpMicrophones>,
        diary: Arc<MadeUp>,
        settings: Arc<SettingsStore>,
        session: Arc<Mutex<Option<GoingOn>>>,
        sessions: AtomicU64,
        start: Instant,
        /// How often the window was told.
        told: Arc<AtomicUsize>,
    }

    const ZOOM: &str = "us.zoom.xos";
    const DISCORD: &str = "com.hnc.Discord";

    fn with_calendar(diary: MadeUp) -> World {
        let settings = Arc::new(SettingsStore::new(crate::test_dir::test_dir("asks").join("settings.json"), Meta { version: "1".into(), platform: "darwin".into(), locale: "en".into() }));
        let (diary, microphones, session) = (Arc::new(diary), Arc::new(MadeUpMicrophones::default()), Arc::new(Mutex::new(None)));
        let calendar = Arc::new(Calendar::new(diary.clone(), settings.clone(), || {}));
        let going_on = session.clone();
        let asks = Asks::new(microphones.clone(), calendar, settings.clone(), move || *going_on.lock().unwrap());
        let told = Arc::new(AtomicUsize::new(0));
        let count = told.clone();
        asks.events.on("changed", move |_| {
            count.fetch_add(1, SeqCst);
        });
        World { asks, microphones, diary, settings, session, sessions: AtomicU64::new(0), start: Instant::now(), told }
    }

    fn world() -> World {
        with_calendar(MadeUp::with(Access::NotAsked))
    }

    async fn with_events(events: Vec<Event>) -> World {
        let w = with_calendar(MadeUp { events: Some(events), ..MadeUp::with(Access::Connected) });
        w.read(0).await;
        w
    }

    fn with_link(event: Event) -> Event {
        Event { link: Some(format!("https://zoom.us/j/{}", event.id)), ..event }
    }

    impl World {
        fn time(&self, second: u64) -> (Instant, f64) {
            (self.start + Duration::from_secs(second), NOW + second as f64 * 1000.0)
        }

        /// One look while these hold the microphone, and the question after it.
        fn look(&self, second: u64, holders: &[&str]) -> String {
            *self.microphones.holders.lock().unwrap() = holders.iter().map(|id| id.to_string()).collect();
            let (now, wall) = self.time(second);
            self.asks.look(now, wall);
            self.question()
        }

        /// A look every two seconds in this time, and the question at its end.
        fn pass(&self, seconds: std::ops::Range<u64>, holders: &[&str]) -> String {
            seconds.step_by(2).map(|second| self.look(second, holders)).last().unwrap()
        }

        /// The same, and no question at any look.
        fn quiet(&self, seconds: std::ops::Range<u64>, holders: &[&str]) {
            for second in seconds.step_by(2) {
                assert_eq!(self.look(second, holders), "", "at {second}");
            }
        }

        /// "call zoom Weekly", "over zoom", "event Weekly" or "".
        fn question(&self) -> String {
            let ask = self.asks.state();
            ["kind", "program", "title"].iter().filter_map(|key| ask[key].as_str()).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
        }

        fn say(&self, say: Say) -> Option<Order> {
            let id = self.asks.state()["id"].as_u64().expect("a question");
            self.asks.answer(Answer { id, say })
        }

        fn session(&self, second: u64, going_on: Option<GoingOn>) {
            *self.session.lock().unwrap() = going_on;
            let (now, wall) = self.time(second);
            self.asks.session_changed_at(now, wall);
        }

        fn begins(&self, second: u64) {
            let number = self.sessions.fetch_add(1, SeqCst) + 1;
            self.session(second, Some(GoingOn { number, practice: false, ending: false }));
        }

        /// Finish was pressed, wherever that was, and it is still being saved.
        fn is_ending(&self, second: u64) {
            let number = self.sessions.load(SeqCst);
            self.session(second, Some(GoingOn { number, practice: false, ending: true }));
        }

        fn ends(&self, second: u64) {
            self.is_ending(second);
            self.session(second, None);
        }

        async fn read(&self, second: u64) {
            self.asks.read_calendar(self.time(second).1).await;
        }
    }

    #[test]
    fn a_call_is_asked_about_once_and_nothing_is_recorded_without_the_yes() {
        let w = world();
        assert_eq!(w.look(0, &[ZOOM]), "");
        assert_eq!(w.look(5, &[ZOOM]), "call zoom");
        assert_eq!(w.say(Say::No), None);
        w.quiet(7..600, &[ZOOM]); // the same call
        w.pass(600..620, &[]);
        assert_eq!(w.pass(620..628, &[ZOOM]), "call zoom", "another one");
        assert_eq!(w.told.load(SeqCst), 3);
        assert_eq!(w.diary.read.load(SeqCst), 0);
    }

    #[test]
    fn yes_starts_exactly_one_session() {
        let w = world();
        w.pass(0..8, &[ZOOM]);
        let id = w.asks.state()["id"].as_u64().unwrap();
        let yes = Answer { id, say: Say::Yes };
        assert_eq!(w.asks.answer(yes), Some(Order::Listen { event: None, join: None }));
        assert_eq!(w.asks.answer(yes), None, "a double click");
        w.begins(9);
        w.quiet(10..600, &[ZOOM]);
    }

    #[test]
    fn a_question_goes_away_after_thirty_seconds_and_with_its_call() {
        let w = world();
        w.look(0, &[ZOOM]);
        assert_eq!(w.look(5, &[ZOOM]), "call zoom");
        assert_eq!(w.look(34, &[ZOOM]), "call zoom");
        assert_eq!(w.look(35, &[ZOOM]), "");
        w.pass(36..60, &[]);
        assert_eq!(w.pass(60..68, &[ZOOM]), "call zoom");
        assert_eq!(w.pass(68..76, &[]), "call zoom", "nobody knows yet whether it is over");
        assert_eq!(w.look(77, &[]), "");
    }

    #[test]
    fn an_answer_to_a_question_that_is_gone_does_nothing() {
        let w = world();
        w.pass(0..8, &[ZOOM]);
        let id = w.asks.state()["id"].as_u64().unwrap();
        w.pass(8..20, &[]);
        assert_eq!(w.question(), "");
        for say in [Say::Yes, Say::No, Say::Never] {
            assert_eq!(w.asks.answer(Answer { id, say }), None);
        }
        assert_eq!(w.settings.get().ignored_programs, [""; 0]);
        // Nor does it answer the next one.
        assert_eq!(w.pass(20..28, &[DISCORD]), "call discord");
        assert_eq!(w.asks.answer(Answer { id, say: Say::Yes }), None);
        assert_eq!(w.question(), "call discord");
    }

    #[test]
    fn never_is_for_this_program_until_the_user_takes_it_back_in_the_settings() {
        let w = world();
        w.pass(0..8, &[ZOOM]);
        assert_eq!(w.say(Say::Never), None);
        assert_eq!(w.settings.get().ignored_programs, ["zoom"]);
        w.pass(8..30, &[]);
        w.quiet(30..60, &[ZOOM]);
        w.pass(60..80, &[]);
        assert_eq!(w.pass(80..88, &[DISCORD]), "call discord");
        w.say(Say::No);
        w.settings.update(&json!({ "ignoredPrograms": [] }), Origin::Local);
        assert_eq!(w.pass(100..108, &[ZOOM]), "call zoom");
    }

    #[test]
    fn a_program_that_is_ignored_is_not_asked_about_at_the_end_either() {
        let w = world();
        w.settings.update(&json!({ "ignoredPrograms": ["zoom"] }), Origin::Local);
        w.pass(0..8, &[ZOOM]);
        w.begins(9);
        w.look(10, &[ZOOM]);
        w.quiet(12..60, &[]);
    }

    #[test]
    fn while_a_session_runs_only_the_end_of_its_own_call_is_asked_about() {
        let w = world();
        w.pass(0..8, &[ZOOM]);
        w.say(Say::Yes);
        w.begins(9);
        w.quiet(10..30, &[ZOOM, DISCORD]);
        assert_eq!(w.asks.call().map(|program| program.id), Some("zoom"));
        w.quiet(30..46, &[ZOOM]); // the call of the other program is over
        assert_eq!(w.look(53, &[]), "", "nine seconds without the microphone are not the end");
        assert_eq!(w.look(54, &[]), "over zoom");
        assert_eq!(w.say(Say::Yes), Some(Order::Finish));
    }

    #[test]
    fn a_session_never_ends_by_itself_when_nobody_answers() {
        let w = world();
        w.pass(0..8, &[ZOOM]);
        w.say(Say::Yes);
        w.begins(9);
        w.look(10, &[ZOOM]);
        assert_eq!(w.look(20, &[]), "over zoom");
        // The question goes away, and nobody was told to do anything: an order only comes with an answer.
        w.quiet(50..600, &[]);
        // The program comes back and leaves again, for example after a long mute.
        w.quiet(600..700, &[ZOOM]);
        assert_eq!(w.pass(700..712, &[]), "over zoom");
    }

    #[test]
    fn after_go_on_the_end_is_not_asked_about_again() {
        let w = world();
        w.pass(0..8, &[ZOOM]);
        w.say(Say::Yes);
        w.begins(9);
        w.look(10, &[ZOOM]);
        assert_eq!(w.look(20, &[]), "over zoom");
        assert_eq!(w.say(Say::No), None);
        w.pass(22..100, &[ZOOM]);
        w.quiet(100..200, &[]);
        // The next session is another matter.
        w.ends(200);
        w.pass(202..210, &[ZOOM]);
        w.begins(210);
        w.look(212, &[ZOOM]);
        assert_eq!(w.look(222, &[]), "over zoom");
    }

    #[test]
    fn a_session_belongs_to_the_call_that_it_was_begun_in_also_by_the_listen_button() {
        // The user presses Listen instead of answering, or before the question has come.
        for pressed in [9, 3] {
            let w = world();
            for second in 0..12 {
                if second == pressed {
                    w.begins(second);
                    assert_eq!(w.question(), "", "the question has gone with the press");
                }
                w.look(second, &[ZOOM]);
            }
            assert_eq!(w.question(), "");
            assert_eq!(w.look(21, &[]), "over zoom", "pressed at {pressed}");
        }
        // It was begun before the call, or when the microphone was free again.
        let w = world();
        w.begins(0);
        w.pass(1..60, &[ZOOM]);
        w.quiet(60..100, &[]);
        let w = world();
        w.pass(0..10, &[ZOOM]);
        w.look(10, &[]);
        w.begins(11);
        w.quiet(12..60, &[]);
    }

    #[test]
    fn a_call_that_follows_at_once_is_asked_about_when_the_one_before_is_saved() {
        // The user goes from one meeting into the next, and answers the question about the end only there.
        let w = world();
        w.pass(0..8, &[ZOOM]);
        w.say(Say::Yes);
        w.begins(9);
        w.look(10, &[ZOOM]);
        w.pass(12..22, &[]);
        assert_eq!(w.pass(22..30, &[ZOOM]), "over zoom", "it stays");
        assert_eq!(w.say(Say::Yes), Some(Order::Finish));
        w.is_ending(30);
        assert_eq!(w.look(31, &[ZOOM]), "", "a start would not be heard yet");
        w.session(32, None);
        assert_eq!(w.question(), "call zoom");
        // It begins while the other one is being saved.
        let w = world();
        w.pass(0..8, &[ZOOM]);
        w.begins(9);
        w.look(10, &[ZOOM]);
        w.pass(12..30, &[]);
        w.pass(30..34, &[ZOOM]);
        w.is_ending(34);
        w.quiet(34..38, &[ZOOM]);
        w.session(38, None);
        assert_eq!(w.question(), "call zoom");
        // Not when that call is over as well, and not when the session has gone on into it.
        for (answered, holders) in [(true, &[][..]), (false, &[ZOOM][..])] {
            let w = world();
            w.pass(0..8, &[ZOOM]);
            w.begins(9);
            w.look(10, &[ZOOM]);
            w.look(20, &[]);
            w.pass(22..30, &[ZOOM]);
            if answered {
                w.say(Say::Yes);
                w.is_ending(30);
            }
            w.pass(30..60, holders);
            w.session(60, None);
            assert_eq!(w.question(), "", "answered: {answered}");
        }
        let w = world();
        w.pass(0..8, &[ZOOM]);
        w.begins(9);
        w.look(10, &[ZOOM]);
        w.look(20, &[]);
        assert_eq!(w.pass(22..30, &[ZOOM]), "over zoom");
        w.say(Say::No);
        w.ends(32);
        assert_eq!(w.question(), "", "the user went on into it");
    }

    #[test]
    fn the_question_about_the_end_goes_when_the_user_finishes_elsewhere() {
        let w = world();
        w.pass(0..8, &[ZOOM]);
        w.begins(9);
        w.look(10, &[ZOOM]);
        assert_eq!(w.look(20, &[]), "over zoom");
        w.is_ending(21);
        assert_eq!(w.question(), "");
        w.session(23, None);
        w.quiet(24..60, &[]);
        // Finish was pressed before anybody knew that the call is over.
        w.pass(60..68, &[ZOOM]);
        w.begins(68);
        w.look(70, &[ZOOM]);
        w.is_ending(79);
        assert_eq!(w.look(80, &[]), "");
    }

    #[tokio::test]
    async fn no_question_comes_during_a_practice() {
        let w = with_events(vec![with_link(event("soon", 1.5))]).await;
        let practice = |number| Some(GoingOn { number, practice: true, ending: false });
        w.pass(0..4, &[]);
        w.session(4, practice(1));
        // Somebody calls. The practice is no recording of that call, so it is asked about afterwards.
        w.quiet(4..80, &[ZOOM]);
        w.session(80, None);
        assert_eq!(w.question(), "call zoom soon");
        w.say(Say::No);
        w.session(82, practice(2));
        w.quiet(84..120, &[]); // and its end is none of the practice's
    }

    #[tokio::test]
    async fn a_question_has_the_title_of_the_event_and_the_yes_brings_the_event_along() {
        let weekly = Event { title: "Weekly".into(), ..event("weekly", 3.0) };
        let w = with_events(vec![event("far", 9.0), weekly.clone(), Event { all_day: true, ..event("holiday", -600.0) }]).await;
        assert_eq!(w.pass(0..8, &[ZOOM]), "call zoom Weekly");
        assert_eq!(w.say(Say::Yes), Some(Order::Listen { event: Some(weekly), join: None }));
    }

    #[tokio::test]
    async fn a_call_and_an_event_at_the_same_moment_are_one_question() {
        let w = with_events(vec![with_link(event("weekly", 1.1))]).await;
        // The user is there early, and the reminder is due at the same moment.
        assert_eq!(w.pass(0..8, &[ZOOM]), "call zoom weekly");
        w.say(Say::No);
        w.quiet(8..66, &[ZOOM]); // the answer was for both
        // The reminder is on the screen when the user joins without it.
        let w = with_events(vec![with_link(event("weekly", 1.0))]).await;
        assert_eq!(w.look(0, &[]), "event weekly");
        assert_eq!(w.pass(2..10, &[ZOOM]), "call zoom weekly");
        w.say(Say::No);
        w.quiet(10..60, &[ZOOM]);
    }

    #[tokio::test]
    async fn an_event_with_a_link_is_asked_about_a_minute_before_it_begins() {
        let weekly = with_link(event("weekly", 5.0));
        let w = with_events(vec![weekly.clone(), event("no link", 5.0)]).await;
        assert_eq!(w.look(120, &[]), "");
        w.read(180).await;
        assert_eq!(w.look(239, &[]), "");
        assert_eq!(w.look(240, &[]), "event weekly");
        assert_eq!(w.asks.state(), json!({ "id": 1, "kind": "event", "title": "weekly" }), "the page needs no link");
        assert_eq!(w.say(Say::Yes), Some(Order::Listen { join: weekly.link.clone(), event: Some(weekly) }));
        assert_eq!(w.look(242, &[]), "", "once");
    }

    #[tokio::test]
    async fn an_event_that_nobody_goes_to_is_not_asked_about() {
        let soon = |id: &str| with_link(event(id, 0.5));
        let not = vec![
            Event { all_day: true, ..soon("all day") },
            Event { cancelled: true, ..soon("cancelled") },
            Event { answer: calendar::Answer::Declined, ..soon("declined") },
            Event { link: None, ..soon("no link") },
            with_link(event("begun", -0.1)),
        ];
        let w = with_events(not).await;
        w.quiet(0..60, &[]);
        // One of a calendar that the user leaves out, also when they do that a moment before.
        let w = with_events(vec![Event { calendar: "home".into(), ..soon("private") }]).await;
        w.settings.update(&json!({ "calendarsLeftOut": [{ "ids": ["home"], "title": "Ev", "account": "iCloud", "beside": [] }] }), Origin::Local);
        w.asks.settings_changed();
        assert_eq!(w.look(0, &[]), "");
        w.read(1).await;
        assert_eq!(w.pass(2..20, &[ZOOM]), "call zoom");
    }

    #[tokio::test]
    async fn of_two_events_at_the_same_time_each_has_its_own_title_and_link() {
        let (a, b) = (with_link(event("a", 1.0)), with_link(Event { answer: calendar::Answer::Pending, ..event("b", 1.0) }));
        let w = with_events(vec![b.clone(), a]).await;
        assert_eq!(w.look(0, &[]), "event a", "the one that the user has accepted goes first");
        assert_eq!(w.say(Say::No), None);
        assert_eq!(w.look(2, &[]), "event b");
        assert_eq!(w.say(Say::Yes), Some(Order::Listen { join: b.link.clone(), event: Some(b) }));
    }

    #[tokio::test]
    async fn no_event_is_asked_about_while_a_session_runs_or_when_that_is_switched_off() {
        let w = with_events(vec![with_link(event("weekly", 1.0))]).await;
        w.begins(0);
        w.quiet(0..40, &[]);
        let w = with_events(vec![with_link(event("weekly", 1.0))]).await;
        w.settings.update(&json!({ "remindEvents": false }), Origin::Local);
        w.quiet(0..60, &[]);
        // The title of a call does not hang on that switch.
        assert_eq!(w.pass(60..68, &[ZOOM]), "call zoom weekly");
    }

    #[tokio::test]
    async fn a_calendar_that_does_not_answer_or_is_not_connected_holds_nothing_up() {
        let w = with_calendar(MadeUp { events: None, ..MadeUp::with(Access::Connected) });
        w.read(0).await;
        assert_eq!(w.pass(0..8, &[ZOOM]), "call zoom");
        for access in [Access::NotAsked, Access::Refused, Access::Restricted, Access::Absent] {
            let w = with_calendar(MadeUp { events: Some(vec![with_link(event("weekly", 1.0))]), ..MadeUp::with(access) });
            w.read(0).await;
            assert_eq!(w.look(0, &[]), "");
            assert_eq!((w.diary.asked.load(SeqCst), w.diary.read.load(SeqCst)), (0, 0), "{access:?}");
        }
        // What was read before the computer slept can have moved since.
        let w = with_events(vec![with_link(event("weekly", 5.0))]).await;
        assert_eq!(w.look(240, &[]), "");
        assert_eq!(w.pass(242..250, &[ZOOM]), "call zoom");
    }

    #[tokio::test]
    async fn the_log_names_the_program_and_nothing_of_the_event() {
        let guests = vec![calendar::Guest { name: "HAZELNUT".into(), mail: Some("hazelnut@example.com".into()) }];
        let w = with_events(vec![Event { title: "HAZELNUT".into(), guests, link: Some("https://zoom.us/j/hazelnut".into()), ..event("hazelnut", 1.0) }]).await;
        assert_eq!(w.look(0, &[]), "event HAZELNUT");
        assert_eq!(w.pass(2..10, &["com.vivaldi.Vivaldi"]), "call vivaldi HAZELNUT");
        w.say(Say::Yes);
        w.begins(10);
        w.look(11, &["com.vivaldi.Vivaldi"]);
        assert_eq!(w.look(21, &[]), "over vivaldi");
        let lines = crate::logger::lines();
        for line in ["[calls] a call began: vivaldi", "[calls] a call ended: vivaldi"] {
            assert!(lines.iter().any(|l| l.contains(line)), "{line}");
        }
        let told: Vec<_> = lines.iter().filter(|l| l.to_lowercase().contains("hazelnut")).collect();
        assert!(told.is_empty(), "{told:#?}");
    }

    #[test]
    fn while_the_switch_is_off_nobody_looks() {
        let w = world();
        w.settings.update(&json!({ "noticeCalls": false }), Origin::Local);
        w.quiet(0..60, &[ZOOM]);
        assert_eq!(w.microphones.looks.load(SeqCst), 0);
        // Switched on in a call, it asks. Switched off, the question goes, and the end is not asked about either.
        w.settings.update(&json!({ "noticeCalls": true }), Origin::Local);
        assert_eq!(w.pass(60..68, &[ZOOM]), "call zoom");
        w.settings.update(&json!({ "noticeCalls": false }), Origin::Local);
        assert_eq!(w.look(68, &[ZOOM]), "");
        w.settings.update(&json!({ "noticeCalls": true }), Origin::Local);
        w.pass(70..78, &[ZOOM]);
        w.say(Say::Yes);
        w.begins(78);
        w.settings.update(&json!({ "noticeCalls": false }), Origin::Local);
        w.quiet(80..100, &[]);
    }
}
