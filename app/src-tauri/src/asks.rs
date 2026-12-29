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

mod recorded_call;
use recorded_call::{Over, Recorded, Session, Wanted, SHORT, TAKES_WITHIN};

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
mod tests;
