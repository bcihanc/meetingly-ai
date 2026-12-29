//! The one question that can be on the screen: a call has begun, the call that is recorded has ended, or an event of the
//! calendar with a video link is about to begin. windows.rs has its window, and AskWindow.tsx the words.
//!
//! Nothing in here records or saves anything. What the user answers comes back as an `Order`, and App carries it out like
//! the press of a button. A question that nobody answers goes away, and nothing has happened.
//!
//! One thread looks at the microphones every two seconds, and another at the clock: Core Audio can hang, and questions must
//! go away all the same. The calendar is read ahead of time, because it can take seconds, and the question must not wait
//! for the title. Nothing of an event goes into the log.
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
/// A session without a call takes the first one that has the microphone so soon after the session began.
const TAKES_WITHIN: Duration = Duration::from_secs(5 * 60);
/// The link of a call opens a page in the browser, which can have the microphone before the call's own program takes it.
/// So a call that was shorter than this can go on in another program,
const SHORT: Duration = Duration::from_secs(5 * 60);
/// when that takes the microphone within this time.
const HANDS_ON_WITHIN: Duration = Duration::from_secs(30);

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
    /// The same moment in the calendar's time, which goes on while the computer sleeps.
    wall: f64,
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
    /// It is being saved.
    ending: bool,
    call: Recorded,
    /// Only a call that took the microphone after this moment can still become the session's.
    after: Option<Instant>,
    /// Begun by "Join and record". From one call to the next in the same program the microphone can stay taken.
    joined: bool,
    /// The session's last call is over.
    over: Option<Over>,
}

/// The call that a session records. Only the end of this one is asked about.
#[derive(Clone, Copy, PartialEq)]
enum Recorded {
    NoneYet,
    Call(Program),
    Practice,
}

#[derive(Clone, Copy)]
struct Over {
    /// It had the microphone until then.
    until: Instant,
    was_short: bool,
}

/// What the user has said yes to.
#[derive(Clone, Copy, PartialEq)]
enum Wanted {
    Call(Program),
    /// "Join and record", at this moment. The call only begins now, whatever else goes on.
    Join(Instant),
}

/// The calendar as it was read, without the calendars that are left out.
struct Reading {
    at: f64,
    events: Vec<Event>,
}

impl Reading {
    fn is_fresh(&self, wall: f64) -> bool {
        (0.0..TOO_OLD).contains(&(wall - self.at))
    }
}

#[derive(Default)]
struct State {
    calls: Calls,
    question: Option<Question>,
    /// The id of the newest question.
    asked: u64,
    session: Option<Session>,
    /// The calls that nobody was asked about, because a session or another question was there. The one that began last is
    /// at the end.
    waiting: Vec<Program>,
    /// Until the session for it is there.
    wanted: Option<Wanted>,
    reading: Option<Reading>,
    /// The events that the user needs no reminder of any more.
    reminded: Vec<String>,
}

impl State {
    fn ask(&mut self, ask: Ask, now: Instant, wall: f64) {
        self.asked += 1;
        self.question = Some(Question { id: self.asked, ask, since: now, wall });
    }

    /// One question at a time. A reminder gives way to a call, which is perhaps the one that it is about.
    fn ask_about_the_next_call(&mut self, now: Instant, wall: f64) {
        if self.session.is_some() || matches!(self.question, Some(Question { ask: Ask::Call { .. }, .. })) {
            return;
        }
        if let Some(program) = self.waiting.pop() {
            let event = calendar::pick(self.events(wall), wall, &[]).cloned();
            self.ask(Ask::Call { program, event }, now, wall);
        }
    }

    fn events(&self, wall: f64) -> &[Event] {
        self.reading.as_ref().filter(|reading| reading.is_fresh(wall)).map_or(&[], |reading| &reading.events)
    }

    fn asks_about_the_end(&self) -> bool {
        matches!(self.question, Some(Question { ask: Ask::Over { .. }, .. }))
    }

    /// The session as it is now, however many have begun and ended since the last look.
    fn follow(&mut self, going_on: Option<GoingOn>, ignored: &[String], now: Instant, wall: f64) {
        match going_on {
            Some(session) if self.session.as_ref().is_none_or(|known| known.number != session.number) => {
                let asked = match self.question.take().map(|question| question.ask) {
                    Some(Ask::Call { program, .. }) => Some(program),
                    _ => None,
                };
                let wanted = self.wanted.take();
                let joined = matches!(wanted, Some(Wanted::Join(_)));
                let (call, after) = match wanted {
                    _ if session.practice => (Recorded::Practice, None),
                    Some(Wanted::Join(pressed)) => (Recorded::NoneYet, Some(pressed)),
                    Some(Wanted::Call(program)) => (Recorded::Call(program), None),
                    None => (asked.or_else(|| self.newest_call(ignored)).map_or(Recorded::NoneYet, Recorded::Call), None),
                };
                self.session = Some(Session { number: session.number, began: now, ending: session.ending, call, after, joined, over: None });
                // A question that has to go without an answer comes again, unless this is its call.
                self.waiting.extend(asked);
                self.record(call);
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
                }
                self.ask_about_the_next_call(now, wall);
            }
        }
    }

    /// The call that somebody is in: of several the one that began last.
    fn newest_call(&self, ignored: &[String]) -> Option<Program> {
        self.calls.going_on().map(|(program, _)| program).filter(|program| !is_ignored(ignored, *program)).last()
    }

    /// This is the session's call from now on, and nobody has to be asked about it.
    fn record(&mut self, call: Recorded) {
        if let Some(session) = &mut self.session {
            (session.call, session.over) = (call, None);
        }
        self.waiting.retain(|program| Recorded::Call(*program) != call);
    }

    fn notice(&mut self, holders: &[String], ignored: &[String], now: Instant, wall: f64) {
        match self.calls.look(now, holders) {
            Some(CallEvent::Began(program)) => {
                crate::info!("calls", "a call began: {}", program.id);
                if !is_ignored(ignored, program) {
                    self.has_begun(program);
                }
            }
            Some(CallEvent::Ended(program, since, until)) => {
                crate::info!("calls", "a call ended: {}", program.id);
                let over = Over { until, was_short: until - since < SHORT };
                self.has_ended(program, over, !is_ignored(ignored, program), now, wall);
            }
            None => {}
        }
        // Not only when one begins: a call that was there before the session can have been without the microphone then.
        let first = self.session.as_ref().filter(|session| session.call == Recorded::NoneYet && !session.ending).and_then(|session| {
            let calls = || self.calls.going_on().filter(|(program, _)| !is_ignored(ignored, *program));
            // When no new call has come in time, an older one that goes on must be the one that the user has joined.
            let is_late = session.joined && now > session.began + TAKES_WITHIN && !self.calls.is_unclear();
            calls().find(|(_, took)| session.takes(*took)).or_else(|| calls().filter(|(_, took)| is_late && Some(*took) <= session.after).last())
        });
        if let Some((program, _)) = first {
            self.record(Recorded::Call(program));
        }
        self.ask_about_the_next_call(now, wall);
    }

    fn has_begun(&mut self, program: Program) {
        if !self.is_the_sessions(program) {
            return self.waiting.push(program);
        }
        if self.asks_about_the_end() {
            self.question = None;
        }
        self.record(Recorded::Call(program));
    }

    /// Whether this call, which has just begun, is the one that the session records.
    fn is_the_sessions(&self, program: Program) -> bool {
        let Some(session) = self.session.as_ref().filter(|session| !session.ending) else { return false };
        let is_known = session.call == Recorded::Call(program);
        let (Some(over), Some(took)) = (session.over, self.calls.took(program)) else { return is_known };
        // The question about the end stands until it is answered, unless the same call goes on in this program. Without an
        // answer the session goes on: its call can come back, for example after a long mute, or another one can come soon.
        over.hands_on_to(took) || !self.asks_about_the_end() && (is_known || session.takes(took))
    }

    fn has_ended(&mut self, program: Program, over: Over, asks: bool, now: Instant, wall: f64) {
        self.waiting.retain(|waiting| *waiting != program);
        self.wanted = self.wanted.filter(|wanted| *wanted != Wanted::Call(program));
        if matches!(&self.question, Some(Question { ask: Ask::Call { program: asked, .. }, .. }) if *asked == program) {
            self.question = None;
        }
        let Some(session) = self.session.as_mut().filter(|session| session.call == Recorded::Call(program) && !session.ending) else { return };
        session.over = Some(over);
        if over.was_short && self.goes_on_into_the_next_call() {
            return;
        }
        if asks {
            self.ask(Ask::Over { program }, now, wall);
        }
    }

    /// The call that waits becomes the session's. False when none does.
    fn goes_on_into_the_next_call(&mut self) -> bool {
        let next = self.waiting.last().copied();
        if let Some(program) = next {
            self.record(Recorded::Call(program));
        }
        next.is_some()
    }

    /// Nobody looks any more. A call that is going on then has no end.
    fn forget_calls(&mut self) {
        (self.calls, self.waiting, self.wanted) = (Calls::default(), vec![], None);
        if matches!(&self.question, Some(Question { ask: Ask::Call { .. } | Ask::Over { .. }, .. })) {
            self.question = None;
        }
    }

    fn expire(&mut self, now: Instant, wall: f64) {
        let is_gone = |question: &mut Question| now - question.since >= GONE_AFTER || wall - question.wall >= GONE_AFTER.as_millis() as f64;
        if let Some(Question { ask: Ask::Over { .. }, .. }) = self.question.take_if(is_gone) {
            self.goes_on_into_the_next_call();
        }
    }

    fn remind(&mut self, now: Instant, wall: f64) {
        if self.question.is_some() || self.session.is_some() {
            return;
        }
        let is_due = |event: &&Event| event.link.is_some() && is_near(event, wall) && wall < event.start && !self.reminded.contains(&event.id);
        let due: Vec<Event> = self.events(wall).iter().filter(is_due).cloned().collect();
        if let Some(event) = calendar::pick(&due, wall, &[]) {
            self.reminded.push(event.id.clone());
            self.ask(Ask::Event(event.clone()), now, wall);
        }
    }

    /// What is to be done now, and the program that the user does not want to be asked about again.
    fn answer(&mut self, Answer { id, say }: Answer, now: Instant, wall: f64) -> (Option<Order>, Option<Program>) {
        if self.question.as_ref().is_none_or(|question| question.id != id) {
            return (None, None);
        }
        match (self.question.take().map(|question| question.ask), say) {
            (Some(Ask::Call { program, event }), Say::Yes) => {
                self.wanted = Some(Wanted::Call(program));
                self.reminded.extend(event.iter().map(|event| event.id.clone()));
                (Some(Order::Listen { event, join: None }), None)
            }
            (Some(Ask::Call { event, .. }), Say::No) => {
                // It showed the title at the time of the reminder. Earlier it was only about the call.
                self.reminded.extend(event.filter(|event| is_near(event, wall)).map(|event| event.id));
                (None, None)
            }
            (Some(Ask::Call { program, .. }), Say::Never) => (None, Some(program)),
            (Some(Ask::Event(event)), Say::Yes) => {
                self.wanted = Some(Wanted::Join(now));
                (Some(Order::Listen { join: event.link.clone(), event: Some(event) }), None)
            }
            (Some(Ask::Over { .. }), Say::Yes) => (Some(Order::Finish), None),
            (Some(Ask::Over { .. }), _) => {
                if !self.goes_on_into_the_next_call() {
                    // Perhaps the call that has ended was not the one that the session is for. So that one can still come.
                    if let Some(session) = &mut self.session {
                        session.call = Recorded::NoneYet;
                        session.after = session.over.map(|over| over.until);
                        session.joined = false;
                    }
                }
                (None, None)
            }
            _ => (None, None),
        }
    }
}

impl Session {
    /// Whether a call that took the microphone at this moment can be the session's, when that has none.
    fn takes(&self, took: Instant) -> bool {
        took <= self.began + TAKES_WITHIN && self.after.is_none_or(|after| took > after)
    }
}

impl Over {
    fn hands_on_to(&self, took: Instant) -> bool {
        self.was_short && took <= self.until + HANDS_ON_WITHIN
    }
}

fn is_ignored(ignored: &[String], program: Program) -> bool {
    ignored.iter().any(|id| id == program.id)
}

/// It begins within the time of its reminder, or has begun.
fn is_near(event: &Event, wall: f64) -> bool {
    event.start - REMIND_BEFORE <= wall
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
        self.look_again_and_again("microphones", Asks::look_at_the_microphones);
        self.look_again_and_again("clock", Asks::look_at_the_clock);
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                me.read_calendar(now_ms()).await;
                let _ = tokio::time::timeout(READ_EVERY, me.read_again.notified()).await;
            }
        });
    }

    fn look_again_and_again(self: &Arc<Self>, what: &str, look: fn(&Asks, Instant, f64)) {
        let me = self.clone();
        let looks = std::thread::Builder::new().name(what.into()).spawn(move || loop {
            std::thread::sleep(LOOK_EVERY);
            look(&me, Instant::now(), now_ms());
        });
        if let Err(e) = looks {
            crate::warn!("calls", "nobody looks at the {what}: {e}");
        }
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

    /// The program that the user has a call with now: the one that is recorded, else the one that began last. None while
    /// calls are not noticed.
    pub fn call(&self) -> Option<Program> {
        let state = self.state.lock().unwrap();
        match state.session {
            Some(Session { call: Recorded::Call(program), over: None, .. }) => Some(program),
            _ => state.newest_call(&[]),
        }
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
    fn look_at_the_microphones(&self, now: Instant, wall: f64) {
        let settings = self.settings.get();
        if !settings.notice_calls {
            return self.change(State::forget_calls);
        }
        // Before the lock, because it can hang.
        let holders = self.microphones.holders();
        self.change(|state| {
            state.follow((self.session)(), &settings.ignored_programs, now, wall);
            state.notice(&holders, &settings.ignored_programs, now, wall);
        });
    }

    fn look_at_the_clock(&self, now: Instant, wall: f64) {
        let settings = self.settings.get();
        self.change(|state| {
            state.follow((self.session)(), &settings.ignored_programs, now, wall);
            state.expire(now, wall);
            state.ask_about_the_next_call(now, wall);
            if state.reading.take_if(|reading| !reading.is_fresh(wall)).is_some() {
                // The computer has slept: the title and the reminder are wanted now, and not in a minute.
                self.read_again.notify_one();
            }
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
        let settings = self.settings.get();
        self.change(|state| state.follow((self.session)(), &settings.ignored_programs, now, wall));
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
        self.answer_at(answer, Instant::now(), now_ms())
    }

    fn answer_at(&self, answer: Answer, now: Instant, wall: f64) -> Option<Order> {
        let (order, never) = self.change(|state| state.answer(answer, now, wall));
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
        second: AtomicU64,
        /// How often the window was told.
        told: Arc<AtomicUsize>,
    }

    const ZOOM: &str = "us.zoom.xos";
    const DISCORD: &str = "com.hnc.Discord";
    const CHROME: &str = "com.google.Chrome.helper";
    const TEAMS: &str = "com.microsoft.teams2";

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
        World { asks, microphones, diary, settings, session, sessions: AtomicU64::new(0), start: Instant::now(), second: AtomicU64::new(0), told }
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
            self.second.store(second, SeqCst);
            (self.start + Duration::from_secs(second), NOW + second as f64 * 1000.0)
        }

        /// One look while these hold the microphone, and the question after it.
        fn look(&self, second: u64, holders: &[&str]) -> String {
            *self.microphones.holders.lock().unwrap() = holders.iter().map(|id| id.to_string()).collect();
            let (now, wall) = self.time(second);
            self.asks.look_at_the_microphones(now, wall);
            self.asks.look_at_the_clock(now, wall);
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
            let (now, wall) = self.time(self.second.load(SeqCst));
            self.asks.answer_at(Answer { id, say }, now, wall)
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
        // It is still the session's own call, so nobody asks whether to record it when the session is over.
        w.quiet(742..800, &[ZOOM]);
        w.ends(800);
        w.quiet(800..900, &[ZOOM]);
    }

    #[test]
    fn after_go_on_the_end_is_not_asked_about_again() {
        let w = world();
        w.pass(0..8, &[ZOOM]);
        w.say(Say::Yes);
        w.begins(9);
        w.quiet(10..400, &[ZOOM]);
        assert_eq!(w.pass(400..412, &[]), "over zoom");
        assert_eq!(w.say(Say::No), None);
        w.quiet(412..500, &[ZOOM]);
        w.quiet(500..600, &[]);
        // The next session is another matter.
        w.ends(600);
        w.pass(602..610, &[ZOOM]);
        w.begins(610);
        w.look(612, &[ZOOM]);
        assert_eq!(w.look(622, &[]), "over zoom");
    }

    #[test]
    fn go_on_does_not_silence_the_call_that_the_session_takes_in_its_first_five_minutes() {
        // The first one was the wrong one: a page that had the microphone, a short call in the same room, a trial.
        for next in [ZOOM, CHROME] {
            let w = world();
            w.begins(0);
            w.quiet(2..22, &[CHROME]);
            assert_eq!(w.pass(22..34, &[]), "over chrome");
            w.say(Say::No);
            w.quiet(34..120, &[]);
            w.quiet(120..1000, &[next]);
            assert_ne!(w.pass(1000..1012, &[]), "", "{next}");
        }
        // The call that the user goes on into is there already.
        let w = world();
        w.pass(0..8, &[CHROME]);
        w.begins(9);
        w.quiet(10..400, &[CHROME]);
        w.quiet(400..410, &[CHROME, ZOOM]);
        assert_eq!(w.pass(410..422, &[ZOOM]), "over chrome");
        w.say(Say::No);
        w.quiet(422..1000, &[ZOOM]);
        assert_eq!(w.pass(1000..1012, &[]), "over zoom");
        w.say(Say::No);
        w.ends(1012);
        w.quiet(1012..1100, &[]);
        // One that was there all the time, and that the user did not want, is not what they go on into.
        let w = world();
        assert_eq!(w.pass(0..8, &[DISCORD]), "call discord");
        w.say(Say::No);
        assert_eq!(w.pass(8..16, &[DISCORD, CHROME]), "call chrome");
        w.say(Say::Yes);
        w.begins(16);
        assert_eq!(w.pass(16..34, &[DISCORD]), "over chrome");
        w.say(Say::No);
        w.quiet(34..100, &[DISCORD]);
        w.quiet(100..200, &[]);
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
        // It was begun when the microphone was free again.
        let w = world();
        w.pass(0..10, &[ZOOM]);
        w.say(Say::No);
        w.look(10, &[]);
        w.begins(11);
        w.quiet(12..60, &[]);
    }

    #[test]
    fn a_call_that_follows_at_once_is_asked_about_when_the_one_before_is_saved() {
        // The user goes from one meeting into the next, and answers the question about the end only there.
        let recorded = || {
            let w = world();
            w.pass(0..8, &[ZOOM]);
            w.say(Say::Yes);
            w.begins(9);
            w.quiet(10..400, &[ZOOM]);
            w
        };
        let w = recorded();
        w.pass(400..412, &[]);
        assert_eq!(w.pass(412..420, &[ZOOM]), "over zoom", "it stays");
        assert_eq!(w.say(Say::Yes), Some(Order::Finish));
        w.is_ending(420);
        assert_eq!(w.look(421, &[ZOOM]), "", "a start would not be heard yet");
        w.session(422, None);
        assert_eq!(w.question(), "call zoom");
        // It begins while the other one is being saved.
        let w = recorded();
        w.pass(400..420, &[]);
        w.pass(420..424, &[ZOOM]);
        w.is_ending(424);
        w.quiet(424..428, &[ZOOM]);
        w.session(428, None);
        assert_eq!(w.question(), "call zoom");
        // Not when that call is over as well, and not when the session has gone on into it.
        for (answered, holders) in [(true, &[][..]), (false, &[ZOOM][..])] {
            let w = recorded();
            w.pass(400..412, &[]);
            assert_eq!(w.pass(412..420, &[ZOOM]), "over zoom");
            if answered {
                w.say(Say::Yes);
                w.is_ending(420);
            }
            w.pass(420..450, holders);
            w.session(450, None);
            assert_eq!(w.question(), "", "answered: {answered}");
        }
        let w = recorded();
        w.pass(400..412, &[]);
        assert_eq!(w.pass(412..420, &[ZOOM]), "over zoom");
        w.say(Say::No);
        w.ends(422);
        assert_eq!(w.question(), "", "the user went on into it");
    }

    #[tokio::test]
    async fn a_short_call_minutes_before_an_event_leaves_its_reminder_alone() {
        // Nine minutes before, eight seconds of WhatsApp: a voice message, or a call that nobody took.
        for says in [None, Some(Say::No), Some(Say::Never)] {
            let weekly = with_link(event("weekly", 9.0));
            let w = with_events(vec![weekly]).await;
            assert_eq!(w.pass(0..8, &["net.whatsapp.WhatsApp"]), "call whatsapp weekly");
            if let Some(says) = says {
                w.say(says);
            }
            w.pass(8..30, &[]);
            w.read(470).await;
            assert_eq!(w.look(478, &[]), "", "{says:?}");
            assert_eq!(w.look(480, &[]), "event weekly", "{says:?}");
        }
        // Whoever records the call has begun the meeting of that event.
        let w = with_events(vec![with_link(event("weekly", 3.0))]).await;
        w.pass(0..8, &[ZOOM]);
        w.say(Say::Yes);
        w.begins(8);
        w.pass(8..100, &[ZOOM]);
        w.ends(100);
        w.read(110).await;
        w.pass(110..120, &[]);
        w.quiet(120..180, &[]);
    }

    #[test]
    fn a_call_that_began_before_the_end_of_the_recorded_one_is_asked_about_too() {
        // The user joins the next meeting before leaving this one, or within a second after it.
        for left in [410, 402, 400, 398] {
            let w = world();
            w.pass(0..8, &[CHROME]);
            w.say(Say::Yes);
            w.begins(9);
            w.quiet(10..400, &[CHROME]);
            let mut asked = String::new();
            for second in (400..430).step_by(2) {
                let holders = if second < left { &[CHROME, ZOOM][..] } else { &[ZOOM][..] };
                asked = w.look(second, holders);
            }
            assert_eq!(asked, "over chrome", "left at {left}");
            assert_eq!(w.say(Say::Yes), Some(Order::Finish));
            w.is_ending(430);
            w.quiet(430..434, &[ZOOM]);
            w.session(434, None);
            assert_eq!(w.question(), "call zoom", "left at {left}");
        }
        // Finish was pressed in the toolbar, while both were still going on.
        let w = world();
        w.pass(0..8, &[CHROME]);
        w.begins(9);
        w.quiet(10..400, &[CHROME]);
        w.quiet(400..410, &[CHROME, ZOOM]);
        w.ends(410);
        assert_eq!(w.question(), "call zoom");
        // Not when it is over by then.
        let w = world();
        w.pass(0..8, &[CHROME]);
        w.begins(9);
        w.quiet(10..400, &[CHROME]);
        w.quiet(400..410, &[CHROME, ZOOM]);
        w.quiet(410..430, &[CHROME]);
        w.ends(430);
        w.quiet(430..500, &[CHROME]);
    }

    #[test]
    fn a_call_waits_while_another_one_is_asked_about() {
        let w = world();
        w.look(0, &[ZOOM]);
        assert_eq!(w.look(5, &[ZOOM, DISCORD]), "call zoom");
        assert_eq!(w.pass(7..15, &[ZOOM, DISCORD]), "call zoom", "no other question comes under the pointer");
        w.say(Say::No);
        assert_eq!(w.look(16, &[ZOOM, DISCORD]), "call discord");
        w.say(Say::Yes);
        w.begins(17);
        w.quiet(18..100, &[ZOOM, DISCORD]);
        w.ends(100);
        w.quiet(100..200, &[ZOOM, DISCORD]); // each was asked about once
        // The one that was asked about is the one that the user begins to record, however they begin.
        let w = world();
        w.look(0, &[ZOOM]);
        w.pass(5..15, &[ZOOM, DISCORD]);
        w.begins(15);
        w.quiet(16..400, &[ZOOM, DISCORD]);
        assert_eq!(w.pass(400..412, &[DISCORD]), "over zoom");
        // Without a question it is the one that began last.
        let w = world();
        w.look(0, &[ZOOM]);
        w.pass(5..15, &[ZOOM, DISCORD]);
        w.say(Say::No);
        w.look(15, &[ZOOM, DISCORD]);
        w.say(Say::No);
        w.begins(16);
        w.quiet(17..400, &[ZOOM, DISCORD]);
        assert_eq!(w.pass(400..412, &[ZOOM]), "over discord");
    }

    #[test]
    fn a_session_without_a_call_takes_the_first_one_that_begins_within_five_minutes() {
        // "Join and record" and Listen alike. The microphone counts, and not the moment when it is clear that it is a call.
        for (taken, holds) in [(20, true), (298, true), (300, true), (302, false), (900, false)] {
            let w = world();
            w.begins(0);
            w.quiet(0..taken, &[]);
            w.quiet(taken..taken + 60, &[ZOOM]);
            let after = w.pass(taken + 60..taken + 72, &[]);
            assert_eq!(after, if holds { "over zoom" } else { "" }, "taken at {taken}");
        }
        // The first one, and the other is another matter.
        let w = world();
        w.begins(0);
        w.quiet(0..20, &[]);
        w.quiet(20..40, &[ZOOM]);
        w.quiet(40..400, &[ZOOM, DISCORD]);
        w.quiet(400..420, &[ZOOM]);
        assert_eq!(w.pass(420..432, &[]), "over zoom");
        // It is the session's own, so nobody asks about it when that is over.
        let w = world();
        w.begins(0);
        w.quiet(0..60, &[ZOOM]);
        w.ends(60);
        w.quiet(60..100, &[ZOOM]);
        // A session that is being saved takes none.
        let w = world();
        w.begins(0);
        w.quiet(0..20, &[]);
        w.is_ending(20);
        w.quiet(20..30, &[ZOOM]);
        w.session(30, None);
        assert_eq!(w.question(), "call zoom");
        // One that comes later is not part of it.
        let w = world();
        w.begins(0);
        w.quiet(0..400, &[]);
        w.quiet(400..500, &[ZOOM]);
        w.ends(500);
        assert_eq!(w.question(), "call zoom");
    }

    #[test]
    fn a_session_takes_a_call_that_was_there_before_it_and_only_lacked_the_microphone() {
        let w = world();
        w.pass(0..10, &[ZOOM]);
        w.say(Say::No);
        w.look(10, &[]);
        w.begins(11);
        w.quiet(12..60, &[ZOOM]);
        assert_eq!(w.pass(60..72, &[]), "over zoom");
        // The answer names the program, also when that has no microphone at this moment.
        let w = world();
        w.pass(0..8, &[ZOOM]);
        w.look(8, &[]);
        w.say(Say::Yes);
        w.begins(9);
        w.quiet(10..16, &[]);
        assert_eq!(w.look(16, &[]), "over zoom");
    }

    #[test]
    fn the_yes_to_a_call_is_for_the_next_session_only_while_that_call_goes_on() {
        // Another question comes before the session is there.
        let w = world();
        w.look(0, &[ZOOM]);
        w.pass(5..15, &[ZOOM, DISCORD]);
        w.say(Say::Yes);
        assert_eq!(w.look(15, &[ZOOM, DISCORD]), "call discord");
        w.begins(16);
        w.quiet(16..400, &[ZOOM, DISCORD]);
        assert_eq!(w.pass(400..412, &[DISCORD]), "over zoom");
        w.ends(412);
        assert_eq!(w.question(), "call discord", "nobody has answered it");
        // The start was refused, and the call is over. The next session is for another one.
        let w = world();
        w.pass(0..8, &[ZOOM]);
        w.say(Say::Yes);
        w.quiet(8..30, &[]);
        w.begins(30);
        w.quiet(30..60, &[DISCORD]);
        assert_eq!(w.pass(60..72, &[]), "over discord");
    }

    #[test]
    fn an_ignored_program_is_not_taken_and_does_not_take_the_place_of_another() {
        let w = world();
        w.settings.update(&json!({ "ignoredPrograms": ["discord"] }), Origin::Local);
        w.pass(0..8, &[ZOOM]);
        w.say(Say::No);
        w.pass(8..16, &[ZOOM, DISCORD]);
        w.begins(16);
        w.quiet(16..40, &[ZOOM, DISCORD]);
        assert_eq!(w.pass(40..52, &[DISCORD]), "over zoom");
        let w = world();
        w.settings.update(&json!({ "ignoredPrograms": ["discord"] }), Origin::Local);
        w.begins(0);
        w.quiet(0..20, &[DISCORD]);
        w.quiet(20..60, &[DISCORD, ZOOM]);
        assert_eq!(w.pass(60..72, &[DISCORD]), "over zoom");
    }

    #[test]
    fn a_call_that_moves_from_the_page_of_its_link_to_its_program_stays_the_same_call() {
        // The user opens the link, the page has the microphone, and then Zoom takes over.
        let w = world();
        w.begins(0);
        w.quiet(4..20, &[CHROME]);
        w.quiet(20..28, &[CHROME, ZOOM]);
        w.quiet(28..600, &[ZOOM]);
        assert_eq!(w.pass(600..612, &[]), "over zoom", "and nobody asked about the page");
        w.ends(612);
        w.quiet(612..640, &[]);
        // The same when the user begins to record on the page.
        let w = world();
        assert_eq!(w.pass(0..8, &[CHROME]), "call chrome");
        w.say(Say::Yes);
        w.begins(8);
        w.quiet(8..16, &[CHROME, ZOOM]);
        w.quiet(16..600, &[ZOOM]);
        assert_eq!(w.pass(600..612, &[]), "over zoom");
        // A long call has not moved, also when the user began to record it only at its end.
        let w = world();
        w.pass(0..600, &[CHROME]);
        w.begins(600);
        w.quiet(600..620, &[CHROME]);
        w.quiet(620..630, &[CHROME, ZOOM]);
        assert_eq!(w.pass(630..642, &[ZOOM]), "over chrome");
    }

    #[tokio::test]
    async fn after_join_and_record_an_older_call_is_not_the_one_of_the_session() {
        // The user is in a call that they did not want recorded, and goes from there into the meeting of the reminder.
        for left in [606, 628, 1200] {
            let w = with_events(vec![with_link(event("weekly", 11.0))]).await;
            w.pass(0..8, &[CHROME]);
            w.say(Say::No);
            w.quiet(8..560, &[CHROME]);
            w.read(560).await;
            w.pass(560..602, &[CHROME]);
            assert_eq!(w.question(), "event weekly");
            assert!(matches!(w.say(Say::Yes), Some(Order::Listen { join: Some(_), .. })));
            w.begins(602);
            w.quiet(602..606, &[CHROME]);
            for second in (606..2000).step_by(2) {
                let holders = if second < left { &[CHROME, ZOOM][..] } else { &[ZOOM][..] };
                assert_eq!(w.look(second, holders), "", "left at {left}, at {second}");
            }
            assert_eq!(w.pass(2000..2012, &[]), "over zoom", "left at {left}");
        }
        // Only the reminder's session is so. After a refused start the next one belongs to its call again.
        let w = with_events(vec![with_link(event("weekly", 1.0))]).await;
        assert_eq!(w.look(0, &[]), "event weekly");
        w.say(Say::Yes);
        assert_eq!(w.pass(20..28, &[ZOOM]), "call zoom weekly");
        w.say(Say::Yes);
        w.begins(28);
        w.quiet(28..400, &[ZOOM]);
        assert_eq!(w.pass(400..412, &[]), "over zoom");
    }

    /// "Join and record" at 602, out of a call in this program that the user did not want recorded.
    async fn joined_out_of(older: &str) -> World {
        let w = with_events(vec![with_link(event("weekly", 11.0))]).await;
        w.pass(0..8, &[older]);
        w.say(Say::No);
        w.quiet(8..560, &[older]);
        w.read(560).await;
        assert_eq!(w.pass(560..602, &[older]), "event weekly");
        w.say(Say::Yes);
        w.begins(602);
        w
    }

    #[tokio::test]
    async fn from_one_call_to_the_next_in_the_same_program_the_end_is_asked_about() {
        // Teams lets go of the microphone for a moment, or never. That looks like one call, and after five minutes without
        // another one it must be the one that the user has joined.
        for free in [0, 4, 8] {
            let w = joined_out_of(TEAMS).await;
            w.quiet(602..620, &[TEAMS]);
            w.quiet(620..620 + free, &[]);
            w.quiet(620 + free..1000, &[TEAMS]);
            assert_eq!(w.pass(1000..1012, &[]), "over teams", "free for {free}");
            // Then the matter is settled.
            w.say(Say::No);
            w.quiet(1012..1100, &[]);
        }
        // Longer, and it is a new call.
        let w = joined_out_of(TEAMS).await;
        w.quiet(602..620, &[TEAMS]);
        w.quiet(620..632, &[]);
        w.quiet(632..700, &[TEAMS]);
        assert_eq!(w.pass(700..712, &[]), "over teams");
    }

    #[tokio::test]
    async fn an_older_call_is_the_sessions_only_when_no_new_one_comes_in_five_minutes() {
        const WHATSAPP: &str = "net.whatsapp.WhatsApp";
        // It ends before that.
        let w = joined_out_of(WHATSAPP).await;
        w.quiet(602..880, &[WHATSAPP]);
        w.quiet(880..1000, &[]);
        // It goes on beside the new one, which comes at once or in the last moment.
        for joined in [610, 898, 900, 902] {
            let w = joined_out_of(WHATSAPP).await;
            w.quiet(602..joined, &[WHATSAPP]);
            w.quiet(joined..1000, &[WHATSAPP, ZOOM]);
            w.quiet(1000..1100, &[ZOOM]);
            assert_eq!(w.pass(1100..1112, &[]), "over zoom", "joined at {joined}");
            w.say(Say::No);
            w.quiet(1112..1200, &[]);
        }
        // Later than that the new one is another matter.
        let w = joined_out_of(WHATSAPP).await;
        w.quiet(602..904, &[WHATSAPP]);
        w.quiet(904..1000, &[WHATSAPP, ZOOM]);
        assert_eq!(w.pass(1000..1012, &[ZOOM]), "over whatsapp");
        // When the new one is over and the user goes on, the older one does not take its place.
        let w = joined_out_of(WHATSAPP).await;
        w.quiet(602..610, &[WHATSAPP]);
        w.quiet(610..1000, &[WHATSAPP, ZOOM]);
        assert_eq!(w.pass(1000..1012, &[WHATSAPP]), "over zoom");
        w.say(Say::No);
        w.quiet(1012..1100, &[WHATSAPP]);
        w.quiet(1100..1200, &[]);
        // One that is ignored is never taken.
        let w = with_events(vec![with_link(event("weekly", 1.0))]).await;
        w.settings.update(&json!({ "ignoredPrograms": ["whatsapp"] }), Origin::Local);
        assert_eq!(w.pass(0..8, &[WHATSAPP]), "event weekly");
        w.say(Say::Yes);
        w.begins(8);
        w.quiet(8..1000, &[WHATSAPP]);
        w.quiet(1000..1100, &[]);
        // Only after "Join and record": whoever goes on without a call does not want the one that they have refused.
        let w = world();
        w.pass(0..8, &[WHATSAPP]);
        w.say(Say::No);
        assert_eq!(w.pass(8..16, &[WHATSAPP, CHROME]), "call chrome");
        w.say(Say::Yes);
        w.begins(16);
        assert_eq!(w.pass(16..34, &[WHATSAPP]), "over chrome");
        w.say(Say::No);
        w.quiet(34..1000, &[WHATSAPP]);
        w.quiet(1000..1100, &[]);
    }

    #[test]
    fn a_page_that_lets_go_of_the_microphone_before_the_program_takes_it_hands_the_session_on() {
        // The last look that sees the page is 2 s before the microphone is free. In the second round the first five minutes
        // of the session are over when Zoom takes it, and the call goes on all the same.
        for page in [10, 290] {
            for free in (2..=28).step_by(2) {
                let w = world();
                w.begins(0);
                w.quiet(0..page, &[]);
                w.quiet(page..page + 20, &[CHROME]);
                w.pass(page + 20..page + 20 + free, &[]);
                assert_eq!(w.pass(page + 20 + free..page + 28 + free, &[ZOOM]), "", "free for {free}, page at {page}");
                w.quiet(page + 28 + free..1000, &[ZOOM]);
                assert_eq!(w.pass(1000..1012, &[]), "over zoom", "free for {free}, page at {page}");
            }
        }
        // Also when the user has said "Go on" in between.
        let w = world();
        w.begins(0);
        w.quiet(0..290, &[]);
        w.quiet(290..310, &[CHROME]);
        assert_eq!(w.pass(310..322, &[]), "over chrome");
        w.say(Say::No);
        w.quiet(322..330, &[]);
        w.quiet(330..1000, &[ZOOM]);
        assert_eq!(w.pass(1000..1012, &[]), "over zoom");
        // The one that has it now keeps it.
        let w = world();
        w.begins(0);
        w.quiet(2..22, &[CHROME]);
        w.quiet(22..24, &[]);
        w.quiet(24..40, &[ZOOM]);
        w.quiet(40..400, &[ZOOM, DISCORD]);
        assert_eq!(w.pass(400..412, &[DISCORD]), "over zoom");
        assert_eq!(w.asks.call().map(|program| program.id), Some("discord"), "nobody is in Zoom any more");
        // Later than that, or after a long call, it is another meeting.
        for (gone, free) in [(310, 40), (900, 2), (900, 12)] {
            let w = world();
            w.begins(0);
            w.quiet(0..290, &[]);
            w.quiet(290..gone, &[CHROME]);
            w.pass(gone..gone + free, &[]);
            assert_eq!(w.pass(gone + free..gone + free + 14, &[ZOOM]), if free == 40 { "" } else { "over chrome" }, "gone at {gone}, free for {free}");
            w.ends(gone + free + 14);
            assert_eq!(w.question(), "call zoom", "gone at {gone}, free for {free}");
        }
        // Nobody sees a question while another program has just taken the microphone, and might have the call now.
        let w = world();
        w.begins(0);
        w.quiet(2..22, &[CHROME]);
        w.quiet(22..28, &[]);
        w.quiet(28..60, &[ZOOM]);
        // When that is no call after all, the question comes.
        let w = world();
        w.begins(0);
        w.quiet(2..22, &[CHROME]);
        w.quiet(22..28, &[]);
        w.quiet(28..32, &[ZOOM]);
        assert_eq!(w.look(32, &[]), "over chrome");
    }

    #[test]
    fn a_call_that_comes_soon_after_an_end_that_nobody_answered_is_the_sessions() {
        // The question about the page has gone unanswered, because the user is busy with joining.
        let w = world();
        w.begins(0);
        w.quiet(2..22, &[CHROME]);
        assert_eq!(w.pass(22..34, &[]), "over chrome");
        w.pass(34..62, &[]);
        w.quiet(62..120, &[]);
        w.quiet(120..1000, &[ZOOM]);
        assert_eq!(w.pass(1000..1012, &[]), "over zoom");
    }

    #[test]
    fn without_an_answer_the_session_goes_on_into_the_next_call_and_its_end_is_asked_about() {
        let w = world();
        w.pass(0..8, &[CHROME]);
        w.begins(9);
        w.quiet(10..400, &[CHROME]);
        w.quiet(400..408, &[CHROME, ZOOM]);
        assert_eq!(w.pass(408..420, &[ZOOM]), "over chrome");
        w.pass(420..450, &[ZOOM]);
        w.quiet(450..600, &[ZOOM]);
        assert_eq!(w.pass(600..612, &[]), "over zoom");
    }

    #[tokio::test]
    async fn after_the_sleep_of_the_computer_an_old_question_goes_and_the_calendar_is_read_at_once() {
        let w = with_events(vec![with_link(event("weekly", 1.0))]).await;
        assert_eq!(w.look(0, &[]), "event weekly");
        let is_asked_to_read = || async { tokio::time::timeout(Duration::from_millis(1), w.asks.read_again.notified()).await.is_ok() };
        assert!(!is_asked_to_read().await);
        // The lid was closed for an hour. Only the calendar's time has gone on.
        let (now, wall) = w.time(2);
        w.asks.look_at_the_clock(now, wall + 3_600_000.0);
        assert_eq!(w.question(), "");
        assert!(is_asked_to_read().await);
        // Once. A calendar that does not answer then is not asked every two seconds.
        w.asks.look_at_the_clock(now, wall + 3_602_000.0);
        assert!(!is_asked_to_read().await);
    }

    #[tokio::test]
    async fn while_nobody_says_who_has_the_microphone_questions_still_come_and_go() {
        // Core Audio hangs, so only the clock is looked at.
        let w = with_events(vec![with_link(event("weekly", 1.5))]).await;
        assert_eq!(w.pass(0..8, &[ZOOM]), "call zoom weekly");
        for (second, question) in [(30, "call zoom weekly"), (37, "event weekly"), (66, "event weekly"), (67, "")] {
            let (now, wall) = w.time(second);
            w.asks.look_at_the_clock(now, wall);
            assert_eq!(w.question(), question, "at {second}");
        }
        // A call that waits goes before the event.
        let w = with_events(vec![with_link(event("weekly", 1.5))]).await;
        w.look(0, &[ZOOM]);
        assert_eq!(w.pass(5..15, &[ZOOM, DISCORD]), "call zoom weekly");
        let (now, wall) = w.time(35);
        w.asks.look_at_the_clock(now, wall);
        assert_eq!(w.question(), "call discord weekly");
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
