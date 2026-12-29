//! Finds speech by its sound, for the second pass: where a sentence begins and where it ends. Sound in, events out, one
//! gate per channel. The live model hears nothing in much of a conversation, and what it does not hear had no sentence.
//! The numbers below are measured (docs/turkish-speech.md). The detector is a small neural network without a runtime of
//! its own (the earshot crate); it tells voices from hum, music and typing, which the loudness alone does not.

use std::collections::VecDeque;
use std::ops::Range;

/// 16 ms at 16 kHz: what the detector takes at once. All times here are counted in these.
pub const FRAME: usize = earshot::FRAME_SIZE;
const fn frames(ms: usize) -> usize {
    ms * 16 / FRAME
}

/// A sentence begins when this many of the last WITHIN frames sound like a voice, and goes on for as long as one does.
const BEGIN_SCORE: f32 = 0.6;
const GO_ON_SCORE: f32 = 0.45;
const BEGIN_FRAMES: u32 = 6;
const WITHIN: usize = 10;
/// It ends after this pause.
const PAUSE: usize = frames(704);
/// What the second pass gets before the first and after the last voice.
const AROUND: usize = frames(256);
/// Whisper takes 30 s at once. A longer sentence is cut before this, at the quietest QUIET_POINT in its last three
/// quarters. That is short enough to lie completely within a pause of 150 ms.
const LONGEST: usize = frames(28_000);
const QUIET_POINT: usize = frames(128);
/// It also ends when for a while nothing came near its loudest moment. The speaker is done then, and what keeps the
/// detector busy is somebody in the background. That is a sentence of its own. Loudness is the power of the last WITHIN
/// frames. The softer the background, the sooner it is sure. When the live words rest too, they are a second witness.
const BACKGROUND: [Background; 3] = [
    Background { near: 0.0158, wait: frames(1008), at_rest: frames(1008) }, // 18 dB
    Background { near: 0.0631, wait: frames(2000), at_rest: frames(1008) }, // 12 dB
    Background { near: 0.1, wait: usize::MAX, at_rest: frames(1008) }, // 10 dB
];
struct Background {
    near: f32,
    wait: usize,
    at_rest: usize,
}
/// Below this power a frame is digital silence, whatever the detector says.
pub const SILENCE: f32 = 1e-8;
/// A sentence with this many frames that surely sound like a voice holds clear speech. In what goes on behind a speaker
/// only those count that come within 12 dB of the speaker: Whisper writes "Teşekkürler." over the rest of a murmur.
const SURE_SCORE: f32 = 0.9;
const SURE_FRAMES: usize = 10;
const SURE_NEAR: f32 = 0.0631;

#[derive(Debug, Clone, PartialEq)]
pub enum GateEvent {
    Nothing,
    /// Somebody has begun to speak. An end always follows.
    Started,
    /// A sentence, as samples counted from the first one of the channel. No sample is ever in two of them.
    Ended { audio: Range<usize> },
}

/// How much a frame sounds like a voice, from 0 to 1.
type Voice = Box<dyn FnMut(&[f32]) -> f32>;

struct Open {
    from: usize,
    /// After the last frame with a voice, and after the last one that was near the loudest, for each BACKGROUND.
    to: usize,
    strong: [usize; BACKGROUND.len()],
    loudest: f32,
    /// The loudest moment of the speaker behind whom it goes on. Zero when it began by itself.
    speaker: f32,
    sure: usize,
}

impl Open {
    fn new(from: usize, now: usize, speaker: f32) -> Open {
        Open { from, to: now, strong: [now; BACKGROUND.len()], loudest: 0.0, speaker, sure: 0 }
    }

    /// How loud the speaker is for what goes on behind this sentence: the one of this sentence, or when it was only a
    /// murmur the one before. A laugh does not count any more when somebody has spoken since.
    fn reference(&self) -> f32 {
        if self.sure >= SURE_FRAMES { self.loudest } else { self.speaker }
    }
}

pub struct SpeechGate {
    voice: Voice,
    /// What was not looked at yet.
    rest: VecDeque<f32>,
    /// Frames looked at so far, for the newest of them their power and whether a sentence goes on with them, and which
    /// of the last ones sounded like a voice (the newest in the lowest bit).
    now: usize,
    power: VecDeque<f32>,
    goes_on: VecDeque<bool>,
    voiced: u32,
    open: Option<Open>,
    /// The frame after the last sentence that was given out, and the frames in it in which somebody spoke.
    given: usize,
    spoken: Range<usize>,
    clear: bool,
    cut: bool,
    words_rest: bool,
}

impl Default for SpeechGate {
    fn default() -> Self {
        let mut detector = earshot::Detector::default_boxed();
        Self::with(Box::new(move |frame| detector.predict(frame).as_f32()))
    }
}

impl SpeechGate {
    pub fn with(voice: Voice) -> Self {
        SpeechGate { voice, rest: VecDeque::new(), now: 0, power: VecDeque::with_capacity(LONGEST), goes_on: VecDeque::with_capacity(LONGEST), voiced: 0, open: None, given: 0, spoken: 0..0, clear: false, cut: false, words_rest: false }
    }

    /// The next sound of the channel. One event at a time: what comes after it in this block is looked at in the next call.
    pub fn push(&mut self, block: &[f32]) -> GateEvent {
        self.rest.extend(block);
        while self.rest.len() >= FRAME {
            let frame: Vec<f32> = self.rest.drain(..FRAME).collect();
            let event = self.look_at(&frame);
            if event != GateEvent::Nothing {
                return event;
            }
        }
        GateEvent::Nothing
    }

    /// No more sound comes: ends the open sentence. Nothing when there is none.
    pub fn finish(&mut self) -> GateEvent {
        loop {
            match self.push(&[]) {
                GateEvent::Started => {}
                GateEvent::Ended { audio } => return GateEvent::Ended { audio },
                GateEvent::Nothing => return self.open.take().map_or(GateEvent::Nothing, |open| self.end(open)),
            }
        }
    }

    /// Told before each block: the live model has words for the open sentence, and has written no new one for a while.
    pub fn words_rest(&mut self, rest: bool) {
        self.words_rest = rest;
    }

    /// Whether the sentence that ended last was only too long, and the same person goes on.
    pub fn was_cut(&self) -> bool {
        self.cut
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Nobody speaks, and nobody is just beginning to.
    pub fn is_quiet(&self) -> bool {
        self.open.is_none() && self.voiced == 0
    }

    /// Where somebody spoke in the sentence that ended last. Its sound begins a little before that and ends a little after.
    pub fn spoken(&self) -> Range<usize> {
        self.spoken.start * FRAME..self.spoken.end * FRAME
    }

    /// Where somebody began to speak in the open sentence.
    pub fn began(&self) -> Option<usize> {
        self.open.as_ref().map(|open| self.voice_in(open.from..self.now).start * FRAME)
    }

    /// Whether the sentence that ended last held clear speech, or only a sound that is a little like it.
    pub fn was_clear(&self) -> bool {
        self.clear
    }

    /// Everything up to here was given out in another way, and is in no sentence of the gate.
    pub fn skip_to(&mut self, sample: usize) {
        self.given = self.given.max(sample.div_ceil(FRAME));
    }

    fn look_at(&mut self, frame: &[f32]) -> GateEvent {
        let power = frame.iter().map(|x| x * x).sum::<f32>() / FRAME as f32;
        let score = (self.voice)(frame);
        let score = if power < SILENCE { 0.0 } else { score };
        if self.power.len() == LONGEST {
            self.power.pop_front();
            self.goes_on.pop_front();
        }
        self.power.push_back(power);
        self.goes_on.push_back(score >= GO_ON_SCORE);
        self.now += 1;
        let loudness: f32 = self.power.iter().rev().take(WITHIN).sum();
        let begins = score >= BEGIN_SCORE;
        self.voiced = (self.voiced << 1 | u32::from(begins)) & ((1 << WITHIN) - 1);
        let Some(open) = self.open.as_mut() else {
            if !begins || self.voiced.count_ones() < BEGIN_FRAMES {
                return GateEvent::Nothing;
            }
            let first = self.now - (u32::BITS - self.voiced.leading_zeros()) as usize;
            let from = first.saturating_sub(AROUND).max(self.given);
            let mut open = Open::new(from, self.now, 0.0);
            open.loudest = loudness;
            open.sure = usize::from(score >= SURE_SCORE);
            self.open = Some(open);
            return GateEvent::Started;
        };
        open.sure += usize::from(score >= SURE_SCORE && loudness >= SURE_NEAR * open.speaker);
        open.loudest = open.loudest.max(loudness);
        if score >= GO_ON_SCORE {
            open.to = self.now;
            for (background, strong) in BACKGROUND.iter().zip(&mut open.strong) {
                if loudness >= background.near * open.loudest {
                    *strong = self.now;
                }
            }
        }
        if self.now - open.to >= PAUSE {
            let open = self.open.take().expect("open");
            return self.end(open);
        }
        let wait = |b: &Background| if self.words_rest { b.at_rest } else { b.wait };
        let done = BACKGROUND.iter().zip(open.strong).find(|(b, strong)| self.now - strong >= wait(b)).map(|(_, strong)| strong);
        if done.is_some_and(|strong| strong < open.from + WITHIN) {
            // This part begins at a cut, and nothing of the speaker is in it (the loudness reaches back by WITHIN frames).
            // So nothing ends here: the part is the sentence of whoever goes on.
            *open = Open { to: open.to, ..Open::new(open.from, self.now, open.reference()) };
        } else if let Some(strong) = done {
            let open = self.open.take().expect("open");
            if self.voiced.count_ones() < BEGIN_FRAMES {
                return self.end(open);
            }
            let at = self.quietest(strong);
            self.clear = open.sure >= SURE_FRAMES;
            self.cut = false;
            self.open = Some(Open::new(at, self.now, open.reference()));
            return self.give(open.from, strong, at);
        }
        if self.open.as_ref().is_some_and(|open| self.now - open.from >= LONGEST) { self.cut() } else { GateEvent::Nothing }
    }

    /// Gives out a sentence whose speaker was done at `done`.
    fn give(&mut self, from: usize, done: usize, to: usize) -> GateEvent {
        self.given = to;
        self.spoken = self.voice_in(from..done);
        GateEvent::Ended { audio: from * FRAME..to * FRAME }
    }

    /// From the first to the last of these frames with a voice.
    fn voice_in(&self, frames: Range<usize>) -> Range<usize> {
        let oldest = self.now - self.goes_on.len();
        let mut voices = frames.clone().filter(|frame| *frame >= oldest && self.goes_on[frame - oldest]);
        let Some(first) = voices.next() else { return frames };
        first..voices.next_back().unwrap_or(first) + 1
    }

    /// The middle of the quietest moment since this frame.
    fn quietest(&mut self, since: usize) -> usize {
        let oldest = self.now - self.power.len();
        let power = &self.power.make_contiguous()[since - oldest..];
        let quietest = power.windows(QUIET_POINT).map(|w| w.iter().sum::<f32>()).enumerate().min_by(|a, b| a.1.total_cmp(&b.1));
        since + quietest.map_or(0, |(i, _)| i) + QUIET_POINT / 2
    }

    fn end(&mut self, open: Open) -> GateEvent {
        self.clear = open.sure >= SURE_FRAMES;
        self.cut = false;
        self.give(open.from, open.to, (open.to + AROUND).min(self.now))
    }

    /// Gives out the longer part of a sentence that goes on.
    fn cut(&mut self) -> GateEvent {
        let Some(mut open) = self.open.take() else { return GateEvent::Nothing };
        let (from, at) = (open.from, self.quietest(open.from + LONGEST / 4));
        self.clear = open.sure >= SURE_FRAMES;
        self.cut = open.strong[0] > at;
        // With only somebody in the background behind the cut, the speaker was done before it.
        let done = if open.to > at { open.strong[0].min(at) } else { open.to };
        if self.cut {
            // The rest counts as clear when the whole was. Whoever was not heard in it yet was done at the cut.
            open.from = at;
            open.strong = open.strong.map(|strong| strong.max(at));
            self.open = Some(open);
        } else if open.to > at {
            self.open = Some(Open { to: open.to, ..Open::new(at, self.now, open.reference()) });
        }
        self.give(from, done, at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: usize = 16;

    /// A gate for which everything loud is a voice.
    fn gate() -> SpeechGate {
        SpeechGate::with(Box::new(|frame| if frame.iter().any(|x| x.abs() > 0.05) { 0.95 } else { 0.1 }))
    }

    /// Sound from (ms, loudness) parts.
    fn sound(parts: &[(usize, f32)]) -> Vec<f32> {
        parts.iter().flat_map(|&(ms, a)| (0..ms * MS).map(move |i| if i % 2 == 0 { a } else { -a })).collect()
    }

    fn events(gate: &mut SpeechGate, sound: &[f32], block: usize) -> Vec<(usize, GateEvent)> {
        let mut out = vec![];
        for (n, part) in sound.chunks(block).enumerate() {
            let event = gate.push(part);
            if event != GateEvent::Nothing {
                out.push(((n * block + part.len()) / MS, event));
            }
        }
        out
    }

    fn sentences(events: &[(usize, GateEvent)]) -> Vec<Range<usize>> {
        events.iter().filter_map(|(_, e)| if let GateEvent::Ended { audio } = e { Some(audio.start / MS..audio.end / MS) } else { None }).collect()
    }

    #[test]
    fn a_sentence_ends_after_a_pause_and_has_a_little_sound_around_it() {
        let mut g = gate();
        let heard = events(&mut g, &sound(&[(960, 0.001), (1600, 0.3), (2000, 0.001)]), FRAME);
        assert_eq!(heard, [(960 + 96, GateEvent::Started), (2560 + 704, GateEvent::Ended { audio: (960 - 256) * MS..(2560 + 256) * MS })]);
        assert!(g.was_clear() && g.is_quiet());
    }

    /// Where somebody spoke in each sentence, in ms.
    fn spoken(gate: &mut SpeechGate, sound: &[f32]) -> Vec<Range<usize>> {
        let ended = |gate: &mut SpeechGate, event| matches!(event, GateEvent::Ended { .. }).then(|| gate.spoken().start / MS..gate.spoken().end / MS);
        let mut all: Vec<_> = sound.chunks(FRAME).filter_map(|frame| { let event = gate.push(frame); ended(gate, event) }).collect();
        let last = gate.finish();
        all.extend(ended(gate, last));
        all
    }

    #[test]
    fn a_sentence_knows_where_its_voice_is() {
        assert_eq!(spoken(&mut gate(), &sound(&[(960, 0.001), (1600, 0.3), (2000, 0.001), (800, 0.3)])), [960..2560, 4560..5360], "without the sound around it");
        // Cut in a pause: the first part ends before it, and the second begins behind it.
        let long = [(800, 0.001), (20_000, 0.3), (640, 0.001), (12_000, 0.3), (1600, 0.001)];
        assert_eq!(spoken(&mut gate(), &sound(&long)), [800..20_800, 21_440..33_440]);
        // Cut in the middle of a word.
        let cut = spoken(&mut gate(), &sound(&[(40_000, 0.3), (1600, 0.001)]));
        assert!(cut.len() >= 2 && cut[0].start == 0 && cut.windows(2).all(|two| two[0].end == two[1].start) && cut.last().unwrap().end == 40_000, "{cut:?}");
        // It begins with the voice, and not a little before it.
        let mut g = gate();
        events(&mut g, &sound(&[(960, 0.001), (800, 0.3)]), FRAME);
        assert_eq!(g.began(), Some(960 * MS));
    }

    #[test]
    fn a_sentence_is_over_when_its_speaker_is_and_not_when_the_background_is() {
        // The end is known a second later, or two. The loudness counts the last 160 ms.
        for softer in [0.02, 0.1] {
            let said = spoken(&mut fine_gate(), &sound(&[(800, 0.0), (3200, 0.5), (6400, softer)]));
            assert!(said[0].start == 800 && (4000..=4160).contains(&said[0].end), "{said:?}");
            assert!(said[1].start >= said[0].end && said.last().unwrap().end == 10_400, "{said:?}");
        }
        // The same when it is too long, and only the background is left at the limit.
        let said = spoken(&mut fine_gate(), &sound(&[(27_200, 0.5), (304, 0.02), (144, 0.0005), (3200, 0.02), (1600, 0.0)]));
        assert!((27_200..=27_360).contains(&said[0].end) && said[1] == (27_648..30_848), "{said:?}");
    }

    #[test]
    fn a_short_pause_is_in_the_sentence_and_a_long_one_is_between_two() {
        let mut g = gate();
        let said = sound(&[(800, 0.3), (640, 0.001), (800, 0.3), (720, 0.001), (320, 0.3), (1600, 0.001)]);
        assert_eq!(sentences(&events(&mut g, &said, 2560)), [0..2240 + 256, 2960 - 256..3280 + 256]);
    }

    #[test]
    fn a_click_is_no_sentence_but_a_short_yes_is_one() {
        let mut g = gate();
        for _ in 0..5 {
            assert_eq!(events(&mut g, &sound(&[(80, 0.9), (320, 0.0)]), FRAME), []);
        }
        let heard = events(&mut g, &sound(&[(160, 0.2), (1600, 0.0)]), FRAME);
        assert_eq!((heard.len(), sentences(&heard).len()), (2, 1), "{heard:?}");
    }

    #[test]
    fn a_long_monologue_is_cut_in_a_pause_and_nothing_is_lost_or_given_twice() {
        // Words of 1.2 s with 80 ms between them, and one pause of 150 ms.
        let words = |n: usize| std::iter::repeat_n([(1200, 0.3), (80, 0.02)], n).flatten().collect::<Vec<_>>();
        let mut parts = words(12);
        parts.extend([(1200, 0.3), (150, 0.02)]);
        let pause = 12 * 1280 + 1200..12 * 1280 + 1350;
        parts.extend(words(20));
        parts.push((2000, 0.001));
        let mut g = gate();
        let heard = events(&mut g, &sound(&parts), 3200);
        let cut = sentences(&heard);
        assert!(cut.len() >= 2 && cut.iter().all(|r| r.len() <= 28_000), "{cut:?}");
        assert!(pause.contains(&cut[0].end), "{cut:?}");
        assert!(cut.windows(2).all(|w| w[0].end == w[1].start), "{cut:?}");
        let end = 12 * 1280 + 1350 + 20 * 1280 - 80 + 256;
        assert!(cut[0].start == 0 && cut.last().unwrap().end.abs_diff(end) <= 16, "{cut:?}, the end is at {end}");
        assert_eq!(heard.iter().filter(|(_, e)| *e == GateEvent::Started).count(), 1, "it is one sentence for whoever waits for its end");
        assert!(!g.was_cut(), "not the last part");
    }

    #[test]
    fn without_any_pause_the_cut_is_at_the_quietest_point() {
        let mut g = gate();
        let cut = sentences(&events(&mut g, &sound(&[(15_008, 0.3), (160, 0.1), (20_000, 0.3), (2000, 0.0)]), 2560));
        assert!((15_008..15_168).contains(&cut[0].end), "{cut:?}");
        assert_eq!(cut[1].start, cut[0].end);
        let mut g = gate();
        events(&mut g, &sound(&[(28_160, 0.3)]), 2560);
        assert!(g.was_cut() && g.is_open());
    }

    #[test]
    fn a_cut_in_the_pause_at_the_end_leaves_no_empty_sentence() {
        // The limit comes 480 ms after the last word.
        let mut g = gate();
        let heard = events(&mut g, &sound(&[(27_520, 0.3), (5000, 0.001)]), 2560);
        assert_eq!(sentences(&heard).len(), 1, "{heard:?}");
        assert!(sentences(&heard)[0].end >= 27_520 && g.is_quiet(), "{heard:?}");
        // And the next one begins like any other.
        assert_eq!(events(&mut g, &sound(&[(800, 0.3), (1600, 0.001)]), 2560).len(), 2);
    }

    #[test]
    fn at_the_end_the_open_sentence_ends_once() {
        let mut g = gate();
        assert_eq!(events(&mut g, &sound(&[(800, 0.3)]), 2560).len(), 1);
        assert_eq!(g.finish(), GateEvent::Ended { audio: 0..800 * MS });
        assert_eq!((g.finish(), g.is_open()), (GateEvent::Nothing, false));
        // Also what came in one large block, of which it has only looked at the beginning.
        let mut g = gate();
        assert_eq!(g.push(&sound(&[(800, 0.3), (1600, 0.001), (800, 0.3)])), GateEvent::Started);
        assert_eq!(g.finish(), GateEvent::Ended { audio: 0..1056 * MS });
        assert_eq!(g.finish(), GateEvent::Ended { audio: 2144 * MS..3200 * MS });
        assert_eq!(g.finish(), GateEvent::Nothing);
    }

    #[test]
    fn what_was_given_out_in_another_way_is_in_no_sentence() {
        let mut g = gate();
        events(&mut g, &sound(&[(1600, 0.001)]), FRAME);
        g.skip_to(1500 * MS);
        let next = sentences(&events(&mut g, &sound(&[(800, 0.3), (1600, 0.001)]), FRAME));
        assert_eq!(next, [1504..2400 + 256]);
    }

    /// A gate that also hears voices in the background.
    fn fine_gate() -> SpeechGate {
        SpeechGate::with(Box::new(|frame| if frame.iter().any(|x| x.abs() > 0.005) { 0.95 } else { 0.1 }))
    }

    #[test]
    fn voices_in_the_background_do_not_keep_a_sentence_open() {
        let mut g = fine_gate();
        let heard = events(&mut g, &sound(&[(800, 0.0), (3200, 0.5), (6400, 0.02)]), FRAME);
        let (at, first) = heard.iter().find(|(_, e)| matches!(e, GateEvent::Ended { .. })).unwrap();
        assert!((4000 + 960..=4000 + 1200).contains(at), "{heard:?}");
        assert!(matches!(first, GateEvent::Ended { audio } if (4000..4000 + 1100).contains(&(audio.end / MS))), "{heard:?}");
        assert!(g.is_open() && !g.was_cut(), "whoever speaks there goes on, and the first one is done");
        // The background is a sentence of its own, and nothing between the two is lost.
        let rest = g.finish();
        assert!(matches!((first, &rest), (GateEvent::Ended { audio: a }, GateEvent::Ended { audio: b }) if a.end == b.start && b.end / MS == 10_400), "{rest:?}");
    }

    /// How long after the speaker the sentence is finished, with a background that is so many dB softer.
    fn finished_after(softer: f32, words_rest: bool) -> usize {
        let mut g = fine_gate();
        let level = 0.5 * 10f32.powf(-softer / 20.0);
        g.words_rest(words_rest);
        let heard = events(&mut g, &sound(&[(3200, 0.5), (40_000, level)]), FRAME);
        let end = heard.iter().find(|(_, e)| matches!(e, GateEvent::Ended { .. })).unwrap().0;
        end - 3200
    }

    #[test]
    fn what_goes_on_softly_behind_a_speaker_is_not_clear_speech() {
        // The second sentence, which begins behind the speaker, and whether it is clear.
        let second = |behind: &[(usize, f32)]| {
            let mut g = fine_gate();
            let mut clear = vec![];
            for frame in sound(&[&[(3200, 0.5)], behind, &[(1600, 0.001)]].concat()).chunks(FRAME) {
                if matches!(g.push(frame), GateEvent::Ended { .. }) {
                    clear.push(g.was_clear());
                }
            }
            assert_eq!((clear.len(), clear[0]), (2, true), "{behind:?}");
            clear[1]
        };
        let softer = |db: f32| 0.5 * 10f32.powf(-db / 20.0);
        // Voices in the background, 14 and 20 dB below.
        assert!(!second(&[(4000, softer(14.0))]) && !second(&[(4000, softer(20.0))]));
        // Somebody answers almost as loudly there, or the speaker comes back.
        assert!(second(&[(2400, softer(14.0)), (640, softer(11.0))]));
        assert!(second(&[(2400, softer(20.0)), (640, 0.5)]));
        // After a pause a soft voice is somebody else, who may speak like that all the time.
        assert!(second(&[(1600, 0.001), (1600, softer(20.0))]));
    }

    #[test]
    fn a_murmur_that_is_cut_again_is_still_behind_the_same_speaker() {
        // It gets softer for a while, so its first part ends. When it is as loud as before, it is still a murmur.
        let mut g = fine_gate();
        let mut clear = vec![];
        for frame in sound(&[(3200, 0.5), (3200, 0.07), (2400, 0.008), (1600, 0.07), (1600, 0.0001)]).chunks(FRAME) {
            if matches!(g.push(frame), GateEvent::Ended { .. }) {
                clear.push(g.was_clear());
            }
        }
        assert_eq!(clear, [true, false, false]);
    }

    #[test]
    fn a_laugh_a_while_ago_does_not_make_a_soft_answer_unclear() {
        // The murmur of the room never stops, so the gate stays open. The answer is 17 dB softer than the laugh, and 9 dB
        // softer than the one who asked.
        let mut g = fine_gate();
        let mut clear = vec![];
        for frame in sound(&[(1600, 0.5), (2400, 0.01), (3200, 0.2), (2400, 0.01), (800, 0.07), (2400, 0.01)]).chunks(FRAME) {
            if matches!(g.push(frame), GateEvent::Ended { .. }) {
                clear.push(g.was_clear());
            }
        }
        assert_eq!(clear, [true, true, true]);
    }

    #[test]
    fn the_louder_the_background_the_longer_the_gate_wants_to_be_sure() {
        // The loudness counts the last 160 ms.
        let about = |ms: usize| ms..ms + 200;
        assert!(about(1008).contains(&finished_after(20.0, false)));
        assert!(about(2000).contains(&finished_after(14.0, false)));
        assert!(finished_after(11.0, false) > 20_000, "that can be the speaker");
        // The live words have ended, too.
        for softer in [20.0, 14.0, 11.0] {
            assert!(about(1008).contains(&finished_after(softer, true)), "{softer} dB");
        }
        assert!(finished_after(8.0, true) > 20_000);
    }

    #[test]
    fn somebody_who_lowers_the_voice_for_a_moment_or_always_speaks_softly_is_not_cut() {
        for parts in [vec![(1600, 0.5), (640, 0.02), (1600, 0.5)], vec![(6400, 0.02)], vec![(1600, 0.5), (4800, 0.2)], vec![(1600, 0.5), (1600, 0.1), (1600, 0.5)]] {
            let mut g = fine_gate();
            let length: usize = parts.iter().map(|p| p.0).sum();
            let heard = events(&mut g, &sound(&[parts.clone(), vec![(1600, 0.0)]].concat()), 2560);
            assert_eq!(sentences(&heard), [0..length + 256], "{parts:?}");
        }
    }

    #[test]
    fn digital_silence_is_no_speech_whatever_the_detector_says() {
        let mut g = SpeechGate::with(Box::new(|_| 0.95));
        assert_eq!(events(&mut g, &sound(&[(3000, 0.0)]), 2560), []);
        // An idle channel ends the sentence before it.
        assert_eq!(sentences(&events(&mut g, &sound(&[(800, 0.3), (1600, 0.0)]), 2560)), [3000 - 256 - 8..3800 + 256 + 8]);
    }

    #[test]
    fn a_sound_that_is_only_a_little_like_a_voice_is_not_clear() {
        for (score, clear) in [(0.7, false), (0.95, true)] {
            let mut g = SpeechGate::with(Box::new(move |frame| if frame[0].abs() > 0.05 { score } else { 0.1 }));
            assert_eq!(events(&mut g, &sound(&[(800, 0.3), (1600, 0.001)]), 2560).len(), 2);
            assert_eq!(g.was_clear(), clear);
        }
    }

    #[test]
    fn a_soft_last_word_stays_in_its_sentence() {
        // Quieter before it than after it.
        let mut g = fine_gate();
        let heard = events(&mut g, &sound(&[(1600, 0.5), (320, 0.0005), (560, 0.02), (1600, 0.001)]), FRAME);
        assert!(matches!(sentences(&heard)[..], [ref all] if all.start == 0 && (2480..=2480 + 256).contains(&all.end)), "{heard:?}");
    }

    #[test]
    fn a_long_sentence_that_is_cut_where_only_the_background_goes_on_leaves_no_scrap() {
        let mut g = fine_gate();
        let heard = events(&mut g, &sound(&[(27_200, 0.5), (304, 0.02), (144, 0.0005), (3200, 0.02), (1600, 0.0)]), FRAME);
        let cut = sentences(&heard);
        assert_eq!(cut.len(), 2, "{cut:?}");
        assert!((27_504..27_648).contains(&cut[0].end) && cut[1].start == cut[0].end && cut[1].end >= 30_848, "{cut:?}");
        assert!(!g.was_clear(), "what goes on is not clear beside the speaker");
    }

    /// Hears the sound to its end. Before a frame `rest` says whether the live words rest. Gives (sound, voice, clear) of
    /// each sentence in ms, which are in order, never overlap, and end after they begin.
    fn in_order(what: &str, sound: &[f32], rest: impl Fn(usize) -> bool) -> Vec<(Range<usize>, Range<usize>, bool)> {
        let mut g = fine_gate();
        let ms = |r: Range<usize>| r.start / MS..r.end / MS;
        let mut all = vec![];
        for (n, frame) in sound.chunks(FRAME).enumerate() {
            g.words_rest(rest(n * FRAME / MS));
            if let GateEvent::Ended { audio } = g.push(frame) {
                all.push((ms(audio), ms(g.spoken()), g.was_clear()));
            }
        }
        while let GateEvent::Ended { audio } = g.finish() {
            all.push((ms(audio), ms(g.spoken()), g.was_clear()));
        }
        for (audio, voice, _) in &all {
            assert!(audio.start <= voice.start && voice.start < voice.end && voice.end <= audio.end && audio.len() <= 28_000, "{what}: {voice:?} in {audio:?}, {all:?}");
        }
        assert!(all.windows(2).all(|two| two[0].0.end <= two[1].0.start), "{what}: {all:?}");
        all
    }

    #[test]
    fn a_softer_voice_that_is_there_at_the_cut_is_heard_once() {
        // The speaker stops before the limit, and somebody goes on so loudly that the cut cannot tell them apart yet.
        for softer in 10..=18 {
            for stops in [2000, 24_000, 26_000, 27_500] {
                for rests in [0, 26_000, 29_000, 40_000] {
                    let what = format!("{softer} dB softer from {stops} on, the words rest from {rests} on");
                    let level = 0.5 * 10f32.powf(-(softer as f32) / 20.0);
                    // Words with short pauses, so that there is a quietest point.
                    let words = |ms: usize, level: f32| std::iter::repeat_n([(944, level), (56, 0.001)], ms / 1000).flatten();
                    let parts: Vec<(usize, f32)> = words(stops, 0.5).chain(words(45_000 - stops, level)).chain([(1600, 0.0)]).collect();
                    let all = in_order(&what, &sound(&parts), |at| at >= rests);
                    assert!(all.windows(2).all(|two| two[0].0.end == two[1].0.start), "{what}: nothing is lost, {all:?}");
                    assert!(all.iter().all(|(audio, ..)| audio.len() > 1000), "{what}: a scrap, {all:?}");
                }
            }
        }
    }

    /// The same for talk of any kind: long, with few pauses, and with voices that are 10 to 18 dB apart.
    #[test]
    fn whoever_goes_on_behind_whom_the_sentences_are_in_order() {
        let mut seed = 5u32;
        let mut random = move |n: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize % n
        };
        for round in 0..60 {
            let mut parts: Vec<(usize, f32)> = vec![];
            let mut rests: Vec<Range<usize>> = vec![];
            let mut at = 0;
            // Three times a speaker, and behind them somebody who is softer.
            for softer in [0, 10 + random(9), 0, 10 + random(9), 0, 10 + random(9)] {
                let level = 0.5 * 10f32.powf(-(softer as f32) / 20.0);
                let end = at + if softer == 0 { random(28_000) } else { 5000 + random(30_000) };
                while at < end {
                    let (word, pause) = (16 * (6 + random(80)), 16 * (1 + random(20)));
                    // The room is not the same all the time, so the quietest pause can be anywhere.
                    parts.extend([(word, level), (pause, (1 + random(20)) as f32 * 0.0002)]);
                    at += word + pause;
                }
                if softer > 0 {
                    // At some time the live model has no new words for the softer one.
                    rests.push(at.saturating_sub(random(30_000))..at);
                    parts.push((1600, 0.001));
                    at += 1600;
                }
            }
            let all = in_order(&format!("round {round}"), &sound(&parts), |at| rests.iter().any(|rest| rest.contains(&at)));
            let mut at = 0;
            for (ms, level) in parts {
                if level > 0.005 {
                    let missed = (at..at + ms).step_by(16).filter(|t| !all.iter().any(|(audio, ..)| audio.contains(t))).count();
                    assert_eq!(missed, 0, "round {round}: a voice of {level} at {at} for {ms} ms, {all:?}");
                }
                at += ms;
            }
        }
    }

    /// The same with voices of any loudness, some of them in the background, and sentences that are too long.
    #[test]
    fn loud_and_soft_voices_are_never_lost_or_given_twice() {
        let mut seed = 11u32;
        let mut random = move |n: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize % n
        };
        for round in 0..200 {
            let mut parts: Vec<(usize, f32)> = vec![];
            for _ in 0..60 {
                let (long, short) = ([20, 60, 300][random(3)], [4, 10, 60][random(3)]);
                parts.push((16 * (6 + random(long)), [0.5, 0.3, 0.06, 0.02, 0.008][random(5)]));
                parts.push((16 * (1 + random(short)), 0.001));
            }
            let mut g = fine_gate();
            let mut all = sentences(&events(&mut g, &sound(&parts), 2560));
            while let GateEvent::Ended { audio } = g.finish() {
                all.push(audio.start / MS..audio.end / MS);
            }
            assert!(all.iter().all(|r| r.start < r.end && r.len() <= 28_000) && all.windows(2).all(|w| w[0].end <= w[1].start), "round {round}: {all:?}");
            let mut at = 0;
            for (ms, level) in parts {
                if level > 0.005 {
                    let missed = (at..at + ms).step_by(16).filter(|t| !all.iter().any(|r| r.contains(t))).count();
                    assert_eq!(missed, 0, "round {round}: a voice of {level} at {at} for {ms} ms, {all:?}");
                }
                at += ms;
            }
        }
    }

    /// Whatever is said, and in whatever blocks it comes: the sentences are in order, never overlap, are never too long,
    /// and hold every voice that is long enough. The blocks change nothing.
    #[test]
    fn random_speech_is_never_lost_or_given_twice() {
        let mut seed = 7u32;
        let mut random = move |n: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize % n
        };
        for _ in 0..40 {
            let parts: Vec<(usize, f32)> = (0..30).map(|i| if i % 2 == 0 { (16 * (6 + random(300)), 0.3) } else { (16 * (1 + random(90)), 0.001) }).collect();
            let said = sound(&parts);
            let mut results = vec![];
            for block in [FRAME, 2560, 3200, 777] {
                let mut g = gate();
                let mut all = sentences(&events(&mut g, &said, block));
                while let GateEvent::Ended { audio } = g.finish() {
                    all.push(audio.start / MS..audio.end / MS);
                }
                results.push(all);
            }
            assert!(results.windows(2).all(|w| w[0] == w[1]), "{results:?}");
            let all = &results[0];
            assert!(all.windows(2).all(|w| w[0].end <= w[1].start) && all.iter().all(|r| r.len() <= 28_000 && !r.is_empty()), "{all:?}");
            let mut at = 0;
            for (ms, loud) in parts {
                if loud > 0.05 {
                    let missed = (at..at + ms).step_by(16).filter(|t| !all.iter().any(|r| r.contains(t))).count();
                    assert_eq!(missed, 0, "voice at {at} for {ms} ms, {all:?}");
                }
                at += ms;
            }
        }
    }

    /// The real detector, with sounds that go on for as long as a meeting.
    #[test]
    fn hum_noise_and_silence_are_no_speech() {
        let mut seed = 1u32;
        let mut noise = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as f32 / 32_768.0 - 1.0
        };
        let tone = |i: usize, hz: f32| (i as f32 / 16_000.0 * hz * std::f32::consts::TAU).sin();
        for (name, minutes) in [("silence", 10), ("hum", 3), ("fan", 3), ("dialling tone", 3)] {
            let mut g = SpeechGate::default();
            let mut found = vec![];
            for second in 0..minutes * 60 {
                let block: Vec<f32> = (0..16_000)
                    .map(|i| match name {
                        "silence" => 0.0,
                        "hum" => 0.1 * tone(i, 50.0) + 0.05 * tone(i, 100.0) + 0.03 * tone(i, 150.0),
                        "fan" => 0.03 * noise(),
                        _ => 0.2 * tone(i, 440.0) + 0.2 * tone(i, 480.0),
                    })
                    .collect();
                for part in block.chunks(2560) {
                    if let GateEvent::Ended { audio } = g.push(part) {
                        found.push((second, audio.len() / MS));
                    }
                }
            }
            // The first moment of a sound can surprise the detector. It gets used to it.
            assert!(found.len() <= 1 && found.iter().all(|(second, ms)| *second < 3 && *ms < 1500) && g.is_quiet(), "{name}: {found:?}");
        }
    }
}
