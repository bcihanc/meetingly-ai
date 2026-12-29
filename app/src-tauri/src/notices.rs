//! What needs the user's attention: one line for each cause, shown until it is over (Notices in shared/types.ts).
//! Event: "state".

use crate::events::Events;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Mutex;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Cause {
    /// Meetings or settings are not on the disk yet.
    Storage,
    /// Only a meeting's text file is not.
    TextFile,
    /// A file could not be read and was set aside. Until the user has seen it.
    Damaged,
    /// Why a shortcut, or the answer to a question, did nothing. For a moment only.
    Shortcut,
    /// A side of the conversation is not heard.
    Sound,
    /// The transcript is far behind the sound, because the computer is busy. Until it has caught up.
    Late,
    /// The sound of the meeting is no longer being recorded, while its transcript goes on. Until the user has seen it.
    Recording,
    /// The picture of the call is not, or no longer, recorded. Until the user has seen it.
    Screen,
    /// A speech model is being downloaded, or could not be.
    Model,
    /// The same for the model that tells people apart.
    People,
    /// The saved voices cannot be opened, so nobody is recognised. Until they can be, or the user forgets them.
    Voices,
    /// macOS does not let the app read the calendar any more. Until it does, or the user has seen it.
    Calendar,
}

impl Cause {
    fn name(self) -> &'static str {
        match self {
            Cause::Storage => "storage",
            Cause::TextFile => "textFile",
            Cause::Damaged => "damaged",
            Cause::Shortcut => "shortcut",
            Cause::Sound => "sound",
            Cause::Late => "late",
            Cause::Recording => "recording",
            Cause::Screen => "screen",
            Cause::Model => "model",
            Cause::People => "people",
            Cause::Voices => "voices",
            Cause::Calendar => "calendar",
        }
    }
}

#[derive(Default)]
pub struct Notices {
    lines: Mutex<BTreeMap<Cause, String>>,
    pub events: Events,
}

impl Notices {
    /// None when it is over.
    pub fn set(&self, cause: Cause, line: Option<String>) {
        let changed = {
            let mut lines = self.lines.lock().unwrap();
            let before = match &line {
                Some(line) => lines.insert(cause, line.clone()),
                None => lines.remove(&cause),
            };
            before != line
        };
        if changed {
            self.events.emit("state", &self.state());
        }
    }

    pub fn state(&self) -> Value {
        json!(self.lines.lock().unwrap().iter().map(|(cause, line)| (cause.name(), line)).collect::<BTreeMap<_, _>>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn the_page_is_told_when_a_line_changes_and_only_then() {
        let notices = Notices::default();
        let told = Arc::new(Mutex::new(vec![]));
        let log = told.clone();
        notices.events.on("state", move |state| log.lock().unwrap().push(state.clone()));
        for line in [None, Some("a"), Some("a"), Some("b"), None, None] {
            notices.set(Cause::Sound, line.map(String::from));
        }
        assert_eq!(*told.lock().unwrap(), [json!({ "sound": "a" }), json!({ "sound": "b" }), json!({})]);
    }
}
