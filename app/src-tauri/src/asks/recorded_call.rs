//! The call that a session records. It has at most one at a time, and when that has ended the user is asked whether the
//! recording should end too. The rules:
//!
//! - A session holds the call that it was begun in, or else the first known one that begins within 5 minutes after it.
//! - When it was begun with "Join and record" or by hand, a call from before counts as well, but only if these 5 minutes
//!   have brought no new one, or none but short ones, and that one still goes on. Of several it is the one that began last.
//! - A short call hands the session on to a call that waits already, or else to the program that takes the microphone
//!   within 30 seconds: the link of a call opens a page in the browser, which can have the microphone first. A call is short
//!   when it is over within 5 minutes after it began, long mutes included.
//! - "Go on" silences the end of that call. The session then has the call that waits already, however late it is, or else
//!   the first one in the rest of its 5 minutes or in the 30 seconds after a short call. The end of that one is asked about.
//! - When nobody answers, the session takes the next known call, whenever that begins.
//! - An ignored program is never taken and never in the way.
//! - A practice records no call.
//!
//! The picture of the meeting follows this call too (`shown`), with two differences. It still means the call after its end,
//! because a long mute looks like one. And it leaves out a call that the session has only because nobody has answered: long
//! after the meeting that can be a private one.

use super::is_ignored;
use crate::calls::{Calls, Program};
use crate::session::GoingOn;
use std::time::{Duration, Instant};

/// A session looks for its call in its first minutes, and a call that is shorter can be the page of a link.
const FIRST_MINUTES: Duration = Duration::from_secs(5 * 60);
const HANDS_ON_WITHIN: Duration = Duration::from_secs(30);

/// The session that runs.
pub struct Session {
    pub number: u64,
    began: Instant,
    /// It is being saved. Then it does not hear what comes.
    pub ending: bool,
    call: Recorded,
    /// The calls from before this moment are the last choice. None when the user has named the call, or when the session has
    /// had a call that was not short.
    older: Option<Instant>,
    /// The call that ended last, and when it began. When its program comes back, that can be the same call.
    last: Option<(Program, Instant)>,
    shown: Option<Program>,
    /// A call that begins later is no part of the meeting. None until a call has ended.
    belongs_until: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq)]
enum Recorded {
    Practice,
    /// It has none, and takes the first one that begins in this time.
    Looks(Time),
    Has(Program),
    /// The call has ended, and the question about that is on the screen.
    Asks { until: Instant, was_short: bool },
}

/// After the first moment, and not later than the second. None is no limit.
#[derive(Clone, Copy, PartialEq)]
struct Time(Option<Instant>, Option<Instant>);

impl Time {
    fn has(&self, moment: Instant) -> bool {
        self.0.is_none_or(|after| moment > after) && self.1.is_none_or(|last| moment <= last)
    }
}

/// What the user has said yes to.
#[derive(Clone, Copy, PartialEq)]
pub enum Wanted {
    Call(Program),
    /// "Join and record", at this moment. The call only begins now, whatever else goes on.
    Join(Instant),
}

impl Session {
    /// `newest`: of the calls that go on, the one that began last.
    pub fn new(session: GoingOn, wanted: Option<Wanted>, newest: Option<Program>, now: Instant) -> Session {
        let looks = |after| Recorded::Looks(Time(after, Some(now + FIRST_MINUTES)));
        let (call, older) = match wanted {
            _ if session.practice => (Recorded::Practice, None),
            Some(Wanted::Call(program)) => (Recorded::Has(program), None),
            Some(Wanted::Join(pressed)) => (looks(Some(pressed)), Some(pressed)),
            None => (newest.map_or(looks(None), Recorded::Has), Some(now)),
        };
        let mut session = Session { number: session.number, began: now, ending: session.ending, call, older, last: None, shown: None, belongs_until: None };
        session.shown = session.call();
        session
    }

    pub fn call(&self) -> Option<Program> {
        match self.call {
            Recorded::Has(program) => Some(program),
            _ => None,
        }
    }

    /// The call that a picture of this meeting is of, also when that has ended.
    pub fn shown(&self) -> Option<Program> {
        self.shown
    }

    /// The user wants a picture of this one.
    pub fn show(&mut self, program: Program) {
        self.shown = Some(program);
    }

    /// Takes one of the calls that go on, if the rules allow it.
    pub fn look(&mut self, calls: &Calls, ignored: &[String], now: Instant) {
        if self.ending {
            return;
        }
        let known = || calls.going_on().filter(|(program, _)| !is_ignored(ignored, *program));
        let time = match self.call {
            Recorded::Looks(time) => Some(time),
            Recorded::Asks { until, was_short: true } => Some(Time(Some(until), Some(until + HANDS_ON_WITHIN))),
            _ => None,
        };
        if let Some((program, took)) = time.and_then(|time| known().find(|(_, took)| time.has(*took))) {
            self.call = Recorded::Has(program);
            if self.belongs_until.is_none_or(|last| took <= last) {
                self.shown = Some(program);
            }
        }
        // A program that has just taken the microphone can still be the new call.
        if matches!(self.call, Recorded::Looks(_)) && now > self.began + FIRST_MINUTES && !calls.is_unclear() {
            let older = known().filter(|(_, took)| self.older.is_some_and(|older| *took <= older)).last();
            if let Some((program, _)) = older {
                (self.call, self.shown) = (Recorded::Has(program), Some(program));
            }
        }
    }

    /// A call has ended that had the microphone from the first moment to the second. `next` is one that waits. True when the
    /// user is to be asked.
    pub fn has_ended(&mut self, program: Program, since: Instant, until: Instant, next: Option<Program>) -> bool {
        if self.ending || self.call != Recorded::Has(program) {
            return false;
        }
        let since = self.last.filter(|(last, _)| *last == program).map_or(since, |(_, began)| began);
        self.last = Some((program, since));
        let was_short = until - since < FIRST_MINUTES;
        if !was_short {
            self.older = None;
        }
        let next = next.filter(|_| was_short);
        self.call = next.map_or(Recorded::Asks { until, was_short }, Recorded::Has);
        // What a call hands on is of the meeting when the call was.
        if self.shown == Some(program) {
            self.shown = next.or(self.shown);
            self.belongs_until = Some(self.latest(until, was_short));
        }
        next.is_none()
    }

    /// The last moment in which a call can still begin that belongs to the one that has ended.
    fn latest(&self, until: Instant, was_short: bool) -> Instant {
        let first = self.began + FIRST_MINUTES;
        if was_short { first.max(until + HANDS_ON_WITHIN) } else { first }
    }

    /// The user goes on after that question.
    pub fn go_on(&mut self, next: Option<Program>) {
        if let Recorded::Asks { until, was_short } = self.call {
            let last = self.latest(until, was_short);
            self.call = next.map_or(Recorded::Looks(Time(Some(until), Some(last))), Recorded::Has);
            (self.shown, self.belongs_until) = (next.or(self.shown), Some(last));
        }
    }

    /// The question has gone without an answer: nobody is at the computer, or the user was busy. Or nobody was asked.
    pub fn go_on_unanswered(&mut self, next: Option<Program>, now: Instant) {
        if let Recorded::Asks { until, .. } = self.call {
            self.call = next.map_or(Recorded::Looks(Time(Some(until), None)), Recorded::Has);
            // It has begun before now.
            if self.belongs_until.is_some_and(|last| now <= last) {
                self.shown = next.or(self.shown);
            }
        }
    }
}
