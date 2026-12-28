//! Finished utterances waiting for their second pass (port of electron/services/refineQueue.ts). Holds each one
//! until the refine model has written it again, then hands on the better text (or the live model's, when the second
//! pass fails, comes back empty or takes longer than the timeout). Utterances leave in the order they came.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct FinalText {
    pub channel: u8,
    /// Empty when the live model has heard nothing of it. It then only goes on once the second pass has written it.
    pub text: String,
    pub speech_final: bool,
    /// Its sound was surely speech. Only known when the sentence was cut by sound.
    pub clear: bool,
    /// Where it begins and ends, in ms since the first sound that the engine was given.
    pub from: u64,
    pub to: u64,
}

type Emit = Arc<dyn Fn(FinalText, bool) + Send + Sync>;

struct Waiting {
    f: FinalText,
    /// It waits only because one without words is before it on its side.
    behind: bool,
}

pub struct RefineQueue {
    waiting: Mutex<(BTreeMap<u32, Waiting>, u32)>,
    /// Held while a line is handed on, and by `flush`. `emit` must not call back into the queue, except for
    /// `waiting_text`.
    handing_on: Mutex<()>,
    emit: Emit,
    timeout: Duration,
    max_waiting: usize,
}

impl RefineQueue {
    pub fn new(emit: Emit) -> Arc<RefineQueue> {
        Self::with(emit, Duration::from_millis(8000), 4)
    }

    pub fn with(emit: Emit, timeout: Duration, max_waiting: usize) -> Arc<RefineQueue> {
        Arc::new(RefineQueue { waiting: Mutex::new((BTreeMap::new(), 1)), handing_on: Mutex::new(()), emit, timeout, max_waiting })
    }

    /// Starts waiting for an utterance; returns the id its second pass reports back with.
    pub fn hold(self: &Arc<Self>, final_text: FinalText) -> u32 {
        self.add(Waiting { f: final_text, behind: false })
    }

    /// The same for an utterance that could go on at once, if there were not one without words before it. It goes on as
    /// soon as that one is given up, which may be to make room for it.
    pub fn hold_behind(self: &Arc<Self>, final_text: FinalText) -> u32 {
        let channel = final_text.channel;
        let id = self.add(Waiting { f: final_text, behind: true });
        if !self.has_wordless(Some(channel)) {
            self.give_up(id);
        }
        id
    }

    /// For an utterance that has nothing to wait for. One that another thread is handing on, or that waited behind it, comes
    /// first.
    pub fn pass(&self, final_text: FinalText) {
        let _turn = self.turn();
        (self.emit)(final_text, false);
    }

    fn add(self: &Arc<Self>, waiting: Waiting) -> u32 {
        loop {
            let oldest = {
                let w = self.waiting.lock().unwrap();
                if w.0.len() < self.max_waiting {
                    break;
                }
                *w.0.keys().next().unwrap()
            };
            self.give_up(oldest);
        }
        let id = {
            let mut w = self.waiting.lock().unwrap();
            let id = w.1;
            w.1 += 1;
            w.0.insert(id, waiting);
            id
        };
        let me = self.clone();
        let timeout = self.timeout;
        // Not tokio::spawn: utterances come in on the speech worker's reader thread, which has no tokio runtime.
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(timeout).await;
            me.give_up(id);
        });
        id
    }

    /// The second pass for `id` is done (`text` empty when it failed). Unknown ids (timed out) are ignored.
    pub fn resolve(&self, id: u32, text: &str) {
        let t = text.trim();
        let _turn = self.turn();
        self.release_in_turn(id, if t.is_empty() { None } else { Some(t.to_string()) });
    }

    /// The utterance as the live model wrote it, while it still waits.
    pub fn waiting(&self, id: u32) -> Option<FinalText> {
        self.waiting.lock().unwrap().0.get(&id).map(|w| w.f.clone())
    }

    /// Whether one of them has no words yet, on this side or on any.
    pub fn has_wordless(&self, channel: Option<u8>) -> bool {
        self.waiting.lock().unwrap().0.values().any(|w| w.f.text.is_empty() && channel.is_none_or(|c| c == w.f.channel))
    }

    /// Text still waiting on a channel, oldest first: shown in front of that channel's live words meanwhile.
    pub fn waiting_text(&self, channel: u8) -> String {
        self.waiting.lock().unwrap().0.values().map(|w| &w.f).filter(|f| f.channel == channel && !f.text.is_empty()).map(|f| f.text.clone()).collect::<Vec<_>>().join(" ")
    }

    pub fn size(&self) -> usize {
        self.waiting.lock().unwrap().0.len()
    }

    /// Everything waiting goes on now, as the live model wrote it. A line that another thread is handing on has
    /// arrived too when this returns.
    pub fn flush(&self) {
        let _turn = self.turn();
        let ids: Vec<u32> = self.waiting.lock().unwrap().0.keys().copied().collect();
        for id in ids {
            self.release_in_turn(id, None);
        }
    }

    /// It has waited long enough. Those behind it had nothing else to wait for, up to the next one without words.
    fn give_up(&self, id: u32) {
        let _turn = self.turn();
        let Some(channel) = self.waiting(id).map(|f| f.channel) else { return };
        self.release_in_turn(id, None);
        loop {
            let next = self.waiting.lock().unwrap().0.iter().find(|(_, w)| w.f.channel == channel).filter(|(_, w)| w.behind && !w.f.text.is_empty()).map(|(k, _)| *k);
            let Some(next) = next else { break };
            self.release_in_turn(next, None);
        }
    }

    /// One at a time: the timers run on other threads, and the next line must not overtake one on its way out.
    /// The lock guards no data, so a listener that panicked under it does no harm to the lines after.
    fn turn(&self) -> MutexGuard<'_, ()> {
        self.handing_on.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn release_in_turn(&self, id: u32, text: Option<String>) {
        let channel = match self.waiting.lock().unwrap().0.get(&id) {
            Some(w) => w.f.channel,
            None => return,
        };
        // Older utterances on the same channel go first, so a channel's lines never swap places.
        let older: Vec<u32> = self.waiting.lock().unwrap().0.iter().filter(|(k, w)| **k < id && w.f.channel == channel).map(|(k, _)| *k).collect();
        for o in older {
            self.release_in_turn(o, None);
        }
        let Some(Waiting { f, .. }) = self.waiting.lock().unwrap().0.remove(&id) else { return };
        match text {
            Some(t) => (self.emit)(FinalText { text: t, ..f }, true),
            None => (self.emit)(f, false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(timeout_ms: u64) -> (Arc<RefineQueue>, Arc<Mutex<Vec<(String, bool)>>>) {
        let out = Arc::new(Mutex::new(vec![]));
        let sink = out.clone();
        let q = RefineQueue::with(Arc::new(move |f: FinalText, refined| sink.lock().unwrap().push((f.text, refined))), Duration::from_millis(timeout_ms), 2);
        (q, out)
    }

    fn fin(channel: u8, text: &str) -> FinalText {
        FinalText { channel, text: text.into(), speech_final: true, ..Default::default() }
    }

    #[tokio::test]
    async fn keeps_order_per_channel_and_uses_the_better_text() {
        let (q, out) = queue(5000);
        let a = q.hold(fin(1, "helo"));
        let b = q.hold(fin(1, "wrld"));
        assert_eq!(q.waiting_text(1), "helo wrld");
        q.resolve(b, "world");
        assert_eq!(*out.lock().unwrap(), vec![("helo".to_string(), false), ("world".to_string(), true)]);
        q.resolve(a, "hello"); // already gone on: ignored
        assert_eq!(out.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn an_utterance_without_words_waits_like_the_others_and_shows_nothing() {
        let (q, _) = queue(5000);
        let silent = q.hold(fin(1, ""));
        q.hold(fin(1, "helo"));
        assert_eq!((q.waiting_text(1).as_str(), q.has_wordless(None), q.size()), ("helo", true, 2));
        q.resolve(silent, "Well,");
        assert_eq!((q.has_wordless(None), q.size()), (false, 1));
    }

    #[tokio::test]
    async fn what_only_waits_behind_a_wordless_one_goes_on_as_soon_as_that_is_given_up() {
        // The first one is too slow. Its follower has its words and nothing to wait for any more, the last one has.
        let (q, out) = queue(5000);
        let first = q.hold(fin(1, ""));
        q.hold_behind(fin(1, "and then"));
        q.give_up(first); // as its timer does
        assert_eq!(*out.lock().unwrap(), vec![(String::new(), false), ("and then".to_string(), false)]);

        // When the first one is written after all, its follower is written again, too.
        let (q, out) = queue(5000);
        let (first, second) = (q.hold(fin(1, "")), q.hold_behind(fin(1, "and then")));
        q.resolve(first, "Well,");
        assert_eq!((out.lock().unwrap().len(), q.size()), (1, 1));
        q.resolve(second, "And then?");
        assert_eq!(*out.lock().unwrap(), vec![("Well,".to_string(), true), ("And then?".to_string(), true)]);

        // Also when the second model has found nothing in the first one. It is at work, so the next one comes soon.
        let (q, out) = queue(5000);
        let (first, second) = (q.hold(fin(1, "")), q.hold_behind(fin(1, "and then")));
        q.resolve(first, "");
        assert_eq!(q.size(), 1);
        q.resolve(second, "And then?");
        assert_eq!(out.lock().unwrap().last(), Some(&("And then?".to_string(), true)));
    }

    #[tokio::test]
    async fn one_whose_only_reason_to_wait_goes_to_make_room_for_it_does_not_wait() {
        let texts = |out: &Mutex<Vec<(String, bool)>>| out.lock().unwrap().iter().map(|(text, _)| text.clone()).collect::<Vec<_>>();
        // Two wait at most. The one without words makes room, and nothing holds "c" any more. Left alone in the queue it
        // would come after the next one, which sees nobody to wait for.
        let (q, out) = queue(5000);
        q.hold(fin(1, ""));
        q.hold_behind(fin(1, "b"));
        q.hold_behind(fin(1, "c"));
        assert_eq!((texts(&out), q.size()), (vec!["".into(), "b".into(), "c".into()], 0));
        // With the other side in between.
        let (q, out) = queue(5000);
        q.hold(fin(1, ""));
        q.hold(fin(0, ""));
        q.hold_behind(fin(1, "a"));
        assert_eq!((texts(&out), q.size()), (vec!["".into(), "a".into()], 1));
        // There is still one without words before this one.
        let (q, out) = queue(5000);
        q.hold(fin(0, ""));
        q.hold(fin(1, ""));
        q.hold_behind(fin(1, "a"));
        assert_eq!((texts(&out), q.size()), (vec!["".into()], 2));
    }

    #[tokio::test]
    async fn too_many_waiting_or_too_slow_go_on_as_they_are() {
        let (q, out) = queue(30);
        q.hold(fin(0, "one"));
        q.hold(fin(1, "two"));
        q.hold(fin(1, "three")); // the oldest goes on
        assert_eq!(out.lock().unwrap()[0], ("one".to_string(), false));
        // A busy computer runs the timers late.
        for _ in 0..500 {
            if out.lock().unwrap().len() == 3 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!((out.lock().unwrap().len(), q.size()), (3, 0));
    }

    #[tokio::test]
    async fn too_slow_also_counts_from_the_speech_workers_own_thread() {
        let (q, out) = queue(30);
        let held = q.clone();
        std::thread::spawn(move || held.hold(fin(1, "live text"))).join().unwrap();
        for _ in 0..200 {
            if !out.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(*out.lock().unwrap(), vec![("live text".to_string(), false)]);
    }

    #[tokio::test]
    async fn a_line_still_being_handed_on_is_not_overtaken_by_the_next() {
        let out = Arc::new(Mutex::new(vec![]));
        let sink = out.clone();
        let (started, has_started) = std::sync::mpsc::channel();
        let q = RefineQueue::with(
            Arc::new(move |f: FinalText, _| {
                if f.text == "one" {
                    let _ = started.send(());
                    std::thread::sleep(Duration::from_millis(100));
                }
                sink.lock().unwrap().push(f.text);
            }),
            Duration::from_millis(30),
            4,
        );
        q.hold(fin(1, "one"));
        has_started.recv().unwrap(); // too slow: its timer is handing it on
        let next = q.hold(fin(1, "two"));
        q.resolve(next, "two");
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(*out.lock().unwrap(), vec!["one", "two"]);
    }

    #[tokio::test]
    async fn one_with_nothing_to_wait_for_does_not_overtake_those_that_are_just_given_up() {
        let out = Arc::new(Mutex::new(vec![]));
        let sink = out.clone();
        let (started, has_started) = std::sync::mpsc::channel();
        let emit: Emit = Arc::new(move |f: FinalText, _| {
            if f.text == "a" {
                let _ = started.send(());
                std::thread::sleep(Duration::from_millis(100));
            }
            sink.lock().unwrap().push(f.text);
        });
        let q = RefineQueue::with(emit, Duration::from_millis(5000), 4);
        let first = q.hold(fin(1, ""));
        q.hold_behind(fin(1, "a"));
        q.hold_behind(fin(1, "b"));
        let timer = q.clone();
        let giving_up = std::thread::spawn(move || timer.give_up(first));
        has_started.recv().unwrap();
        assert!(!q.has_wordless(Some(1)), "a new one sees nothing to wait for");
        q.pass(fin(1, "c"));
        giving_up.join().unwrap();
        assert_eq!(*out.lock().unwrap(), ["", "a", "b", "c"]);
    }

    #[tokio::test]
    async fn a_flush_waits_for_a_line_that_is_on_its_way_out() {
        let out = Arc::new(Mutex::new(vec![]));
        let sink = out.clone();
        let (started, has_started) = std::sync::mpsc::channel();
        let emit: Emit = Arc::new(move |f: FinalText, _| {
            let _ = started.send(());
            std::thread::sleep(Duration::from_millis(100));
            sink.lock().unwrap().push(f.text);
        });
        let q = RefineQueue::with(emit, Duration::from_millis(5000), 4);
        let id = q.hold(fin(1, "last words"));
        let other = q.clone();
        let handing_on = std::thread::spawn(move || other.resolve(id, "The last words."));
        has_started.recv().unwrap();
        assert_eq!(q.size(), 0, "nothing waits any more, yet the line has not arrived");
        q.flush(); // Finish saves the meeting right after this
        assert_eq!(*out.lock().unwrap(), vec!["The last words."]);
        handing_on.join().unwrap();
    }

    #[tokio::test]
    async fn a_listener_that_panics_costs_one_line_not_the_rest() {
        let out = Arc::new(Mutex::new(vec![]));
        let sink = out.clone();
        let emit: Emit = Arc::new(move |f: FinalText, _| {
            assert_ne!(f.text, "one", "a listener's own mistake");
            sink.lock().unwrap().push(f.text);
        });
        let q = RefineQueue::with(emit, Duration::from_millis(5000), 4);
        let (one, two, _three) = (q.hold(fin(1, "one")), q.hold(fin(1, "two")), q.hold(fin(1, "three")));
        let other = q.clone();
        assert!(std::thread::spawn(move || other.resolve(one, "one")).join().is_err());
        q.resolve(two, "two");
        q.flush();
        assert_eq!(*out.lock().unwrap(), vec!["two", "three"]);
    }
}
