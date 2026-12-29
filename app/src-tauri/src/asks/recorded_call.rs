//! The call that a session records, and which other call can still become it.

use crate::calls::Program;
use std::time::{Duration, Instant};

/// A session without a call takes the first one that has the microphone so soon after the session began.
pub const TAKES_WITHIN: Duration = Duration::from_secs(5 * 60);
/// The link of a call opens a page in the browser, which can have the microphone before the call's own program takes it.
/// So a call that was shorter than this can go on in another program,
pub const SHORT: Duration = Duration::from_secs(5 * 60);
/// when that takes the microphone within this time.
const HANDS_ON_WITHIN: Duration = Duration::from_secs(30);

/// The session that runs.
pub struct Session {
    pub number: u64,
    pub began: Instant,
    /// It is being saved.
    pub ending: bool,
    pub call: Recorded,
    /// Only a call that took the microphone after this moment can still become the session's.
    pub after: Option<Instant>,
    /// Begun by "Join and record". From one call to the next in the same program the microphone can stay taken.
    pub joined: bool,
    /// The session's last call is over.
    pub over: Option<Over>,
}

/// The call that a session records. Only the end of this one is asked about.
#[derive(Clone, Copy, PartialEq)]
pub enum Recorded {
    NoneYet,
    Call(Program),
    Practice,
}

#[derive(Clone, Copy)]
pub struct Over {
    /// It had the microphone until then.
    pub until: Instant,
    pub was_short: bool,
}

/// What the user has said yes to.
#[derive(Clone, Copy, PartialEq)]
pub enum Wanted {
    Call(Program),
    /// "Join and record", at this moment. The call only begins now, whatever else goes on.
    Join(Instant),
}

impl Session {
    /// Whether a call that took the microphone at this moment can be the session's, when that has none.
    pub fn takes(&self, took: Instant) -> bool {
        took <= self.began + TAKES_WITHIN && self.after.is_none_or(|after| took > after)
    }
}

impl Over {
    pub fn hands_on_to(&self, took: Instant) -> bool {
        self.was_short && took <= self.until + HANDS_ON_WITHIN
    }
}
