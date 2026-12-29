//! What a model writes to itself before it answers. Many servers send that in front of the answer, between two marks, and
//! nobody is to read it.

use std::collections::BTreeSet;
use std::sync::Mutex;

const BEGIN: &str = "<think>";
const END: &str = "</think>";

/// The models whose replies begin inside the thinking, because their template has written the first mark already. Nothing in
/// front tells their thinking from an answer, so a reply has to show it once.
static BEGINS_INSIDE: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn begins_inside(model: &str) -> bool {
    BEGINS_INSIDE.lock().unwrap().contains(model)
}

/// A whole reply of this model without its thinking: nothing when it ends before the thinking does. `cut` says that the
/// model has run out of room.
pub(crate) fn answer(model: &str, reply: String, cut: bool) -> String {
    let text = reply.trim_start();
    let opened = text.strip_prefix(BEGIN);
    let answer = match opened.unwrap_or(text).split_once(END) {
        Some((thinking, answer)) if opened.is_some() || !thinking.contains(BEGIN) => Some(answer.trim_start()),
        None if opened.is_some() || (cut && begins_inside(model)) => Some(""),
        _ => None,
    };
    if opened.is_none() && answer.is_some() {
        BEGINS_INSIDE.lock().unwrap().insert(model.into());
    } else {
        BEGINS_INSIDE.lock().unwrap().remove(model);
    }
    answer.map(String::from).unwrap_or(reply)
}

enum At {
    Begin,
    Thinking,
    /// The empty lines in front of the answer.
    Behind,
    Answer,
}

/// The same for a reply that is shown while it arrives.
pub(crate) struct Live {
    at: At,
    held: String,
}

impl Live {
    pub(crate) fn new(model: &str) -> Live {
        Live { at: if begins_inside(model) { At::Thinking } else { At::Begin }, held: String::new() }
    }

    /// What can be shown now that this piece is there.
    pub(crate) fn add(&mut self, piece: &str) -> String {
        self.held.push_str(piece);
        if let At::Begin = self.at {
            let begin = self.held.trim_start();
            self.at = match begin.starts_with(BEGIN) {
                true => At::Thinking,
                false if BEGIN.starts_with(begin) => return String::new(),
                false => At::Answer,
            };
        }
        if let At::Thinking = self.at {
            let Some(end) = self.held.find(END) else {
                // A long one is not searched again with every piece.
                let mut kept = self.held.len().saturating_sub(END.len());
                while !self.held.is_char_boundary(kept) {
                    kept -= 1;
                }
                self.held.drain(..kept);
                return String::new();
            };
            self.held.drain(..end + END.len());
            self.at = At::Behind;
        }
        if let At::Behind = self.at {
            self.held = self.held.trim_start().into();
            if self.held.is_empty() {
                return String::new();
            }
            self.at = At::Answer;
        }
        std::mem::take(&mut self.held)
    }
}
