//! Utterance bookkeeping (port of Segmenter in electron/asr-worker.ts). Audio is fed to the model continuously in
//! 160 ms blocks and the model's own output decides what speech is: an utterance ends when its text stops growing,
//! after 0.7 s if it ends a sentence and after 1.5 s otherwise. With `keep_audio`, each final carries its utterance's
//! audio for the second pass.
//! With a gate (`by_sound`) the sound decides instead, and the model's output only shows what is being said. Words that
//! the gate does not hear still end as described above.
//! Each final says where in the sound it was said. The gate knows that. The model writes a word a while after it was
//! said, so for its words the loudness of the sound tells it (loudness.rs).

use super::engine::Engine;
use super::history::{utterance_window, AudioHistory, BEFORE_WORDS_MS, SAMPLES_PER_MS};
use super::loudness::Loudness;
use super::speech_gate::{GateEvent, SpeechGate, FRAME};
use regex::Regex;
use std::ops::Range;
use std::sync::OnceLock;

pub const SAMPLE_RATE: f64 = 16_000.0;
const BLOCK_SAMPLES: usize = 2560; // 160 ms per model call
const END_AFTER_SENTENCE_MS: f64 = 700.0;
const END_SILENCE_MS: f64 = 1500.0;
const MAX_UTTERANCE_MS: f64 = 30_000.0;
const PARTIAL_EVERY_MS: f64 = 150.0;
/// Below this RMS a block is digital silence (an idle loopback channel) and is not fed to the model.
const SILENCE_RMS: f64 = 1e-4;
/// Audio kept per channel for the second pass: the longest utterance plus room for its pre-roll.
const HISTORY_MS: usize = 40_000;
/// The model writes a word only after it has heard this much more (ATT_CONTEXT_RIGHT in engine.rs).
const LOOKAHEAD: usize = 480 * SAMPLES_PER_MS;
/// Its text is read after each block. With chunks of 100 ms a block has at most this many samples.
const READ_EVERY: usize = 3200;

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The words so far. Empty when the model has taken them all back.
    Partial { channel: u8, text: String },
    /// With a gate the text is empty when the model has heard nothing of the sentence, and `clear` says whether the
    /// gate is sure that somebody spoke. It was said from `from_ms` to `to_ms`, counted from the first sample.
    Final { channel: u8, text: String, speech_final: bool, audio: Option<Vec<i16>>, clear: Option<bool>, from_ms: u64, to_ms: u64 },
    /// Only with a gate: somebody has begun to speak, or goes on after a cut. A Final always follows.
    Speaking { channel: u8, from_ms: u64 },
}

#[derive(Default, Debug, Clone, serde::Serialize)]
pub struct Stats {
    pub chunks: u64,
    pub feeds: u64,
    pub skipped: u64,
    pub utterances: u64,
}

pub struct Segmenter<E: Engine> {
    asr: E,
    channel: u8,
    block: Vec<f32>,
    audio_ms: f64,
    text: String,
    last_change_ms: f64,
    utterance_start_ms: f64,
    last_partial_ms: f64,
    history: Option<AudioHistory>,
    loudness: Loudness,
    /// How much was heard until the last sentence ended, and where in it its last word was.
    prev_end: usize,
    prev_spoken: usize,
    /// How much was heard until the open sentence had words.
    first_text: Option<usize>,
    gate: Option<SpeechGate>,
    /// Only with a gate: how many words the open sentence had, each time with the samples heard until then.
    written: Vec<(usize, usize)>,
    /// With so many words the model's text begins that are in a sentence given out already. After a cut the model goes
    /// on in its text, because it never changes a word that it has written.
    given: usize,
    pub stats: Stats,
}

fn ms(sample: usize) -> u64 {
    (sample / SAMPLES_PER_MS) as u64
}

/// When a word was said that the model has written after this many samples.
fn said_before(written: usize) -> usize {
    written.saturating_sub(LOOKAHEAD + READ_EVERY)
}

fn sentence_done(text: &str) -> bool {
    static END: OnceLock<Regex> = OnceLock::new();
    END.get_or_init(|| Regex::new(r#"[.?!。？！]["')\]]?$"#).unwrap()).is_match(text)
}

impl<E: Engine> Segmenter<E> {
    pub fn new(asr: E, channel: u8) -> Self {
        Self::with_audio(asr, channel, false)
    }

    pub fn with_audio(asr: E, channel: u8, keep_audio: bool) -> Self {
        Segmenter {
            asr,
            channel,
            block: Vec::with_capacity(BLOCK_SAMPLES * 2),
            audio_ms: 0.0,
            text: String::new(),
            last_change_ms: 0.0,
            utterance_start_ms: -1.0,
            last_partial_ms: -PARTIAL_EVERY_MS,
            history: keep_audio.then(|| AudioHistory::new(HISTORY_MS * SAMPLES_PER_MS)),
            loudness: Loudness::new(HISTORY_MS * SAMPLES_PER_MS),
            prev_end: 0,
            prev_spoken: 0,
            first_text: None,
            gate: None,
            written: vec![],
            given: 0,
            stats: Stats::default(),
        }
    }

    /// The gate decides by the sound where a sentence begins and ends, also when the model writes nothing. The words are
    /// still there at once.
    pub fn by_sound(asr: E, channel: u8, gate: SpeechGate) -> Self {
        Segmenter { gate: Some(gate), ..Self::with_audio(asr, channel, true) }
    }

    pub fn push(&mut self, pcm16: &[i16], out: &mut Vec<Event>) -> Result<(), String> {
        self.stats.chunks += 1;
        self.block.extend(pcm16.iter().map(|&s| s as f32 / 32768.0));
        if self.block.len() >= BLOCK_SAMPLES {
            self.flush_block(out)?;
        }
        Ok(())
    }

    fn flush_block(&mut self, out: &mut Vec<Event>) -> Result<(), String> {
        let joined = std::mem::take(&mut self.block);
        if self.gate.is_none() {
            return self.hear(&joined, GateEvent::Nothing, out);
        }
        let rest = !self.text.is_empty() && self.audio_ms - self.last_change_ms >= END_SILENCE_MS;
        if let Some(gate) = self.gate.as_mut() {
            gate.words_rest(rest);
        }
        // Up to each event of the gate and no further, so that the model hears the next sentence from its beginning.
        let (mut from, mut to) = (0, 0);
        for frame in joined.chunks(FRAME) {
            to += frame.len();
            let event = self.gate.as_mut().map_or(GateEvent::Nothing, |gate| gate.push(frame));
            if event != GateEvent::Nothing || to == joined.len() {
                self.hear(&joined[from..to], event, out)?;
                from = to;
            }
        }
        Ok(())
    }

    /// Takes in what was heard until the gate said something, or a whole block.
    fn hear(&mut self, sound: &[f32], event: GateEvent, out: &mut Vec<Event>) -> Result<(), String> {
        self.audio_ms += sound.len() as f64 / SAMPLE_RATE * 1000.0;
        self.keep(sound);
        self.feed(sound)?;
        self.read_words(out)?;
        match event {
            GateEvent::Nothing => {}
            GateEvent::Started => self.somebody_speaks(out),
            GateEvent::Ended { audio } => self.end_by_sound(audio, out)?,
        }
        // While somebody speaks the gate decides.
        if self.text.is_empty() || self.gate.as_ref().is_some_and(SpeechGate::is_open) {
            return Ok(());
        }
        let quiet_for = self.audio_ms - self.last_change_ms;
        // When somebody is just beginning to speak, the gate decides soon. A sound that flickers looks like that all the
        // time, so the limit counts all the same.
        let beginning = self.gate.as_ref().is_some_and(|gate| !gate.is_quiet());
        if !beginning && (quiet_for >= END_SILENCE_MS || (sentence_done(&self.text) && quiet_for >= END_AFTER_SENTENCE_MS)) {
            self.end_utterance(true, out)?;
        } else if self.audio_ms - self.utterance_start_ms >= MAX_UTTERANCE_MS {
            self.end_utterance(quiet_for >= END_SILENCE_MS, out)?;
        }
        Ok(())
    }

    fn keep(&mut self, sound: &[f32]) {
        self.loudness.push(sound);
        if let Some(h) = self.history.as_mut() {
            h.push(sound);
        }
    }

    fn somebody_speaks(&self, out: &mut Vec<Event>) {
        let from = self.gate.as_ref().and_then(SpeechGate::began).unwrap_or(self.loudness.total);
        out.push(Event::Speaking { channel: self.channel, from_ms: ms(from) });
    }

    fn feed(&mut self, joined: &[f32]) -> Result<(), String> {
        let rms = (joined.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>() / joined.len() as f64).sqrt();
        if rms < SILENCE_RMS {
            // Idle channel: no model call. A pending utterance still ends on time below; finalize flushes it.
            self.stats.skipped += 1;
        } else {
            self.asr.feed(joined)?;
            self.stats.feeds += 1;
        }
        Ok(())
    }

    /// Tells what the model has written since the last time.
    fn read_words(&mut self, out: &mut Vec<Event>) -> Result<(), String> {
        let text = self.asr.text()?;
        let text = self.own_words(text);
        if text != self.text {
            if self.text.is_empty() && !text.is_empty() {
                self.utterance_start_ms = self.audio_ms;
                self.first_text = Some(self.loudness.total);
            }
            self.text = text;
            if self.gate.is_some() {
                self.written.push((self.loudness.total, self.text.split_whitespace().count()));
            }
            self.last_change_ms = self.audio_ms;
            if self.text.is_empty() {
                self.first_text = None;
                out.push(Event::Partial { channel: self.channel, text: String::new() });
            } else if self.audio_ms - self.last_partial_ms >= PARTIAL_EVERY_MS {
                self.last_partial_ms = self.audio_ms;
                out.push(Event::Partial { channel: self.channel, text: self.text.clone() });
            }
        }
        Ok(())
    }

    /// The model's text without the words of the sentences before.
    fn own_words(&mut self, text: String) -> String {
        if self.given == 0 {
            return text;
        }
        self.given = self.given.min(text.split_whitespace().count());
        text.split_whitespace().skip(self.given).collect::<Vec<_>>().join(" ")
    }

    /// The gate has ended a sentence. When nobody speaks any more, the model begins again. Otherwise it goes on, and the
    /// moment at which it wrote a word tells to which sentence the word belongs.
    fn end_by_sound(&mut self, audio: Range<usize>, out: &mut Vec<Event>) -> Result<(), String> {
        let Some((goes_on, cut, clear, mut spoken)) = self.gate.as_ref().map(|gate| (gate.is_open(), gate.was_cut(), gate.was_clear(), gate.spoken())) else { return Ok(()) };
        let (text, rest, behind, given) = if goes_on {
            let by = audio.end + LOOKAHEAD + READ_EVERY;
            let words: Vec<&str> = self.text.split_whitespace().collect();
            let mine = self.written.iter().rev().find(|(at, _)| *at < by).map_or(0, |(_, words)| *words).min(words.len());
            let behind = self.written.iter().filter(|(_, words)| *words > mine).map(|(at, words)| (*at, words - mine)).collect();
            (words[..mine].join(" "), words[mine..].join(" "), behind, self.given + mine)
        } else {
            let all = self.asr.finalize()?;
            self.asr.begin()?;
            (self.own_words(all), String::new(), vec![], 0)
        };
        // Words that were there so early were said before the gate opened, too softly for it.
        let soft = self.first_text.filter(|first| *first < audio.start + LOOKAHEAD);
        let start = soft.map_or(audio.start, |first| utterance_window(audio.end, self.prev_end, Some(first)).0.max(self.prev_end).min(audio.start));
        if let Some(first) = soft {
            let said = said_before(first);
            spoken.start = self.loudness.spoken(start..spoken.start, said, said).start;
        }
        let sound = self.history.as_ref().map(|h| h.slice16(start, audio.end));
        self.forget_sentence(audio.end, spoken.end);
        self.given = given;
        self.stats.utterances += 1;
        out.push(Event::Final { channel: self.channel, text, speech_final: !cut, audio: sound, clear: Some(clear), from_ms: ms(spoken.start), to_ms: ms(spoken.end) });
        if goes_on {
            self.somebody_speaks(out);
        }
        if !rest.is_empty() {
            self.first_text = behind.first().map(|(at, _): &(usize, usize)| *at);
            self.written = behind;
            self.utterance_start_ms = self.audio_ms;
            self.last_partial_ms = self.audio_ms;
            self.text = rest;
            out.push(Event::Partial { channel: self.channel, text: self.text.clone() });
        }
        Ok(())
    }

    /// Where the open sentence was said, when only the model has heard it. `all` are its words, with those that came only
    /// at the end, and `window` is where its sound begins.
    fn spoken(&self, all: &str, window: usize) -> Range<usize> {
        let end = self.loudness.total;
        // Not in words, because Chinese and Japanese have no spaces between them.
        let letters = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).count();
        // What comes only now was said right before.
        let last = if letters(all) > letters(&self.text) { end } else { said_before((self.last_change_ms * SAMPLES_PER_MS as f64) as usize) };
        let first = self.first_text.map_or(last, said_before);
        // The window of a sentence of 30 s begins after its first word.
        let earliest = self.first_text.map_or(window, |first| first.saturating_sub(BEFORE_WORDS_MS * SAMPLES_PER_MS));
        self.loudness.spoken(earliest.max(self.prev_spoken)..end, first, last)
    }

    fn forget_sentence(&mut self, end: usize, spoken: usize) {
        self.prev_spoken = spoken;
        self.text.clear();
        self.written.clear();
        self.utterance_start_ms = -1.0;
        self.first_text = None;
        self.prev_end = end;
    }

    /// When the open sentence began, to compare the two channels. Without one it is later than any other.
    pub fn began_ms(&self) -> f64 {
        let words = if self.text.is_empty() { f64::MAX } else { self.utterance_start_ms };
        let sound = self.gate.as_ref().and_then(SpeechGate::began).map_or(f64::MAX, |sample| sample as f64 / SAMPLE_RATE * 1000.0);
        words.min(sound)
    }

    /// Nothing more will be said. Silence ends the open sentence as if the speaker had just stopped. Then comes what the
    /// model has heard and not written yet, such as one short word.
    pub fn finish(&mut self, out: &mut Vec<Event>) -> Result<(), String> {
        let block_ms = BLOCK_SAMPLES as f64 / SAMPLE_RATE * 1000.0;
        for _ in 0..(END_SILENCE_MS / block_ms).ceil() as usize {
            self.push(&[0; BLOCK_SAMPLES], out)?;
        }
        self.end_utterance(true, out)
    }

    pub fn end_utterance(&mut self, speech_final: bool, out: &mut Vec<Event>) -> Result<(), String> {
        if self.gate.is_some() && !self.block.is_empty() {
            self.flush_block(out)?;
        } else if !self.block.is_empty() {
            let rest = std::mem::take(&mut self.block);
            self.keep(&rest);
            self.asr.feed(&rest)?;
        }
        if let Some(GateEvent::Ended { audio }) = self.gate.as_mut().map(SpeechGate::finish) {
            self.end_by_sound(audio, out)?;
        }
        let text = self.asr.finalize()?;
        self.asr.begin()?;
        let had_words = !self.text.is_empty();
        let (start, end) = utterance_window(self.loudness.total, self.prev_end, self.first_text);
        if text.is_empty() {
            self.forget_sentence(end, self.prev_spoken);
            if had_words {
                out.push(Event::Partial { channel: self.channel, text });
            }
            return Ok(());
        }
        // With a gate no sound is in two sentences.
        let start = if self.gate.is_some() { start.max(self.prev_end) } else { start };
        let audio = self.history.as_ref().map(|h| h.slice16(start, end));
        if let Some(gate) = self.gate.as_mut() {
            gate.skip_to(end);
        }
        let spoken = self.spoken(&text, start);
        self.forget_sentence(end, spoken.end);
        self.stats.utterances += 1;
        out.push(Event::Final { channel: self.channel, text, speech_final, audio, clear: self.gate.is_some().then_some(false), from_ms: ms(spoken.start), to_ms: ms(spoken.end) });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake model that "hears" a scripted text growing word by word while audio is loud.
    struct Fake {
        words: Vec<&'static str>,
        heard: usize,
        feeds_per_word: usize,
        feeds: usize,
    }

    impl Engine for Fake {
        fn feed(&mut self, _pcm: &[f32]) -> Result<(), String> {
            self.feeds += 1;
            if self.feeds % self.feeds_per_word == 0 && self.heard < self.words.len() {
                self.heard += 1;
            }
            Ok(())
        }
        fn finalize(&mut self) -> Result<String, String> {
            let t = self.text()?;
            self.words.drain(..self.heard);
            self.heard = 0;
            Ok(t)
        }
        fn text(&mut self) -> Result<String, String> {
            Ok(self.words[..self.heard].join(" "))
        }
        fn begin(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    fn block(loud: bool) -> Vec<i16> {
        vec![if loud { 3000 } else { 0 }; BLOCK_SAMPLES]
    }

    #[test]
    fn a_finished_sentence_ends_after_700_ms_of_no_new_words() {
        let mut s = Segmenter::new(Fake { words: vec!["How", "are", "you?"], heard: 0, feeds_per_word: 1, feeds: 0 }, 1);
        let mut out = vec![];
        for _ in 0..3 {
            s.push(&block(true), &mut out).unwrap();
        }
        // 160 ms blocks of silence: the utterance ends once 700 ms passed without a change (5 blocks = 800 ms).
        for _ in 0..4 {
            s.push(&block(false), &mut out).unwrap();
        }
        assert!(!out.iter().any(|e| matches!(e, Event::Final { .. })), "ended too early: {out:?}");
        s.push(&block(false), &mut out).unwrap();
        assert_eq!(out.last(), Some(&Event::Final { channel: 1, text: "How are you?".into(), speech_final: true, audio: None, clear: None, from_ms: 0, to_ms: 480 }));
    }

    #[test]
    fn an_unfinished_sentence_waits_1_5_s() {
        let mut s = Segmenter::new(Fake { words: vec!["so", "how", "would"], heard: 0, feeds_per_word: 1, feeds: 0 }, 1);
        let mut out = vec![];
        for _ in 0..3 {
            s.push(&block(true), &mut out).unwrap();
        }
        for _ in 0..9 {
            s.push(&block(false), &mut out).unwrap(); // 1.44 s
        }
        assert!(!out.iter().any(|e| matches!(e, Event::Final { .. })));
        s.push(&block(false), &mut out).unwrap(); // 1.6 s
        assert!(matches!(out.last(), Some(Event::Final { text, .. }) if text == "so how would"));
    }

    #[test]
    fn words_that_the_model_takes_back_are_reported_as_gone() {
        /// Hears "uh" in the first block and nothing in the ones after it.
        struct Unsure(usize);
        impl Engine for Unsure {
            fn feed(&mut self, _pcm: &[f32]) -> Result<(), String> {
                self.0 += 1;
                Ok(())
            }
            fn finalize(&mut self) -> Result<String, String> {
                Ok(String::new())
            }
            fn text(&mut self) -> Result<String, String> {
                Ok(if self.0 == 1 { "uh".into() } else { String::new() })
            }
            fn begin(&mut self) -> Result<(), String> {
                self.0 += 1;
                Ok(())
            }
        }
        let partial = |text: &str| Event::Partial { channel: 1, text: text.into() };
        let mut out = vec![];
        let mut s = Segmenter::new(Unsure(0), 1);
        for _ in 0..3 {
            s.push(&block(true), &mut out).unwrap();
        }
        assert_eq!(out, [partial("uh"), partial("")], "told once");

        // Or only when the sentence ends.
        let mut out = vec![];
        let mut s = Segmenter::new(Unsure(0), 1);
        s.push(&block(true), &mut out).unwrap();
        for _ in 0..12 {
            s.push(&block(false), &mut out).unwrap();
        }
        assert_eq!(out, [partial("uh"), partial("")]);
    }

    #[test]
    fn at_the_end_the_open_sentence_is_finished_once() {
        let mut s = Segmenter::with_audio(Fake { words: vec!["We", "send", "it"], heard: 0, feeds_per_word: 1, feeds: 0 }, 1, true);
        let mut out = vec![];
        s.push(&block(true), &mut out).unwrap();
        s.push(&block(true), &mut out).unwrap();
        s.push(&vec![3000; 100], &mut out).unwrap(); // the last word is in a block that is not full yet
        s.finish(&mut out).unwrap();
        let finals: Vec<_> = out.iter().filter_map(|e| if let Event::Final { text, speech_final, audio, .. } = e { Some((text.as_str(), *speech_final, audio.as_ref().unwrap().len())) } else { None }).collect();
        // With silence behind it for the second pass, as when somebody just stops speaking.
        assert_eq!(finals, [("We send it", true, 2 * BLOCK_SAMPLES + 100 + 10 * BLOCK_SAMPLES)]);
        out.clear();
        s.finish(&mut out).unwrap();
        assert!(out.is_empty(), "{out:?}");
    }

    #[test]
    fn at_the_end_a_word_that_the_model_had_not_written_yet_comes_out() {
        /// Writes only what it is made to: a short word right before the end.
        struct Late(bool);
        impl Engine for Late {
            fn feed(&mut self, _pcm: &[f32]) -> Result<(), String> {
                self.0 = true;
                Ok(())
            }
            fn finalize(&mut self) -> Result<String, String> {
                Ok(if std::mem::take(&mut self.0) { "Yes.".into() } else { String::new() })
            }
            fn text(&mut self) -> Result<String, String> {
                Ok(String::new())
            }
            fn begin(&mut self) -> Result<(), String> {
                Ok(())
            }
        }
        let mut out = vec![];
        let mut s = Segmenter::new(Late(false), 0);
        s.push(&block(true), &mut out).unwrap();
        s.finish(&mut out).unwrap();
        assert_eq!(out, [Event::Final { channel: 0, text: "Yes.".into(), speech_final: true, audio: None, clear: None, from_ms: 0, to_ms: 160 }]);
    }

    #[test]
    fn a_word_from_long_ago_that_was_taken_back_does_not_widen_the_last_window() {
        /// Hears "uh" in its first block only, and at the end the word that was really said.
        struct Late(usize);
        impl Engine for Late {
            fn feed(&mut self, _pcm: &[f32]) -> Result<(), String> {
                self.0 += 1;
                Ok(())
            }
            fn finalize(&mut self) -> Result<String, String> {
                Ok("Yes.".into())
            }
            fn text(&mut self) -> Result<String, String> {
                Ok(if self.0 == 1 { "uh".into() } else { String::new() })
            }
            fn begin(&mut self) -> Result<(), String> {
                Ok(())
            }
        }
        for uh in [true, false] {
            let mut out = vec![];
            let mut s = Segmenter::with_audio(Late(if uh { 0 } else { 5 }), 0, true);
            for _ in 0..125 {
                s.push(&block(true), &mut out).unwrap(); // 20 s of noise
            }
            s.finish(&mut out).unwrap();
            match out.last() {
                Some(Event::Final { audio: Some(a), .. }) => {
                    let heard = a.iter().filter(|s| **s != 0).count();
                    assert_eq!((heard, a.len() - heard), (10 * SAMPLE_RATE as usize, 10 * BLOCK_SAMPLES), "10 s of what was heard, and the silence after it. Taken back: {uh}");
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn digital_silence_is_not_fed_to_the_model() {
        let mut s = Segmenter::new(Fake { words: vec![], heard: 0, feeds_per_word: 1, feeds: 0 }, 0);
        let mut out = vec![];
        for _ in 0..5 {
            s.push(&block(false), &mut out).unwrap();
        }
        assert_eq!(s.stats.feeds, 0);
        assert_eq!(s.stats.skipped, 5);
        assert!(out.is_empty());
    }
}

#[cfg(test)]
mod audio_tests {
    use super::*;

    struct Echo(String);
    impl Engine for Echo {
        fn feed(&mut self, _pcm: &[f32]) -> Result<(), String> {
            self.0 = "Hello there.".into();
            Ok(())
        }
        fn finalize(&mut self) -> Result<String, String> {
            Ok(std::mem::take(&mut self.0))
        }
        fn text(&mut self) -> Result<String, String> {
            Ok(self.0.clone())
        }
        fn begin(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn with_keep_audio_a_final_carries_its_utterance_audio() {
        let mut s = Segmenter::with_audio(Echo(String::new()), 1, true);
        let mut out = vec![];
        s.push(&vec![1000i16; BLOCK_SAMPLES], &mut out).unwrap();
        for _ in 0..5 {
            s.push(&vec![0i16; BLOCK_SAMPLES], &mut out).unwrap();
        }
        match out.last() {
            Some(Event::Final { audio: Some(a), text, .. }) => {
                assert_eq!(text, "Hello there.");
                assert_eq!(a.len(), 6 * BLOCK_SAMPLES, "from the start (within the 2 s pre-roll) to the end");
            }
            other => panic!("{other:?}"),
        }
    }
}

#[cfg(test)]
mod gate_tests {
    use super::*;

    const MS: usize = 16;
    /// How loud each kind of speech is in these tests. Word 7 is said with LOUD + 7.
    const LOUD: i16 = 3000; // the model and the gate hear it
    const MUMBLED: i16 = 2000; // only the gate
    const SOFT: i16 = 500; // only the model
    const ROOM: i16 = 30; // nobody

    /// Writes each word 480 ms after it was said, like the live model, and at the end what is left.
    #[derive(Default)]
    struct Listener {
        heard: Vec<i16>,
        fed: usize,
        broken: bool,
    }
    impl Listener {
        fn words(&self, wait: usize) -> String {
            let mut words = vec![];
            let mut at = 0;
            for run in self.heard.chunk_by(|a, b| a == b) {
                at += run.len();
                let word = match run[0] {
                    l if l >= LOUD => Some(format!("w{}", l - LOUD)),
                    l if (SOFT..MUMBLED).contains(&l) => Some(format!("s{}", l - SOFT)),
                    _ => None,
                };
                words.extend(word.filter(|_| run.len() >= 50 * MS && at + wait <= self.heard.len()));
            }
            words.join(" ")
        }
    }
    impl Engine for Listener {
        fn feed(&mut self, pcm: &[f32]) -> Result<(), String> {
            self.heard.extend(pcm.iter().map(|x| (x.abs() * 32768.0).round() as i16));
            self.fed += pcm.len();
            if self.broken { Err("broke".into()) } else { Ok(()) }
        }
        fn finalize(&mut self) -> Result<String, String> {
            let words = self.words(0);
            self.heard.clear();
            Ok(words)
        }
        fn text(&mut self) -> Result<String, String> {
            Ok(self.words(480 * MS))
        }
        fn begin(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    fn segmenter() -> Segmenter<Listener> {
        let gate = SpeechGate::with(Box::new(|frame| if frame[0].abs() > 1500.0 / 32768.0 { 0.95 } else { 0.1 }));
        Segmenter::by_sound(Listener::default(), 1, gate)
    }

    fn sound(parts: &[(usize, i16)]) -> Vec<i16> {
        parts.iter().flat_map(|&(ms, level)| (0..ms * MS).map(move |i| if i % 2 == 0 { level } else { -level })).collect()
    }

    fn hear(s: &mut Segmenter<Listener>, parts: &[(usize, i16)]) -> Vec<Event> {
        let mut out = vec![];
        for chunk in sound(parts).chunks(1600) {
            s.push(chunk, &mut out).unwrap();
        }
        out
    }

    /// (live text, first and last level of the audio, its length in ms, speech_final, clear)
    fn finals(events: &[Event]) -> Vec<(String, usize, bool, bool)> {
        events
            .iter()
            .filter_map(|e| match e {
                Event::Final { text, speech_final, audio, clear, .. } => Some((text.clone(), audio.as_ref().unwrap().len() / MS, *speech_final, clear.unwrap())),
                _ => None,
            })
            .collect()
    }

    fn begins(event: &Event) -> bool {
        matches!(event, Event::Speaking { channel: 1, .. })
    }

    fn holds(event: &Event, level: i16) -> bool {
        matches!(event, Event::Final { audio: Some(a), .. } if a.contains(&level))
    }

    #[test]
    fn the_sound_ends_a_sentence_and_the_words_are_there_before() {
        let mut s = segmenter();
        let out = hear(&mut s, &[(800, ROOM), (480, LOUD + 1), (320, ROOM), (480, LOUD + 2), (640, ROOM)]);
        let partials: Vec<_> = out.iter().filter_map(|e| if let Event::Partial { text, .. } = e { Some(text.as_str()) } else { None }).collect();
        assert_eq!(partials, ["w1", "w1 w2"]);
        assert_eq!(out[0], Event::Speaking { channel: 1, from_ms: 800 });
        assert!(finals(&out).is_empty(), "{out:?}");
        let out = hear(&mut s, &[(200, ROOM)]);
        assert_eq!(finals(&out), [("w1 w2".into(), 256 + 1280 + 256, true, true)]);
        assert_eq!(hear(&mut s, &[(8000, ROOM)]), []);
    }

    #[test]
    fn speech_that_the_model_does_not_hear_is_a_sentence_without_words() {
        let mut s = segmenter();
        let out = hear(&mut s, &[(800, ROOM), (960, MUMBLED), (1600, ROOM)]);
        assert_eq!((out.len(), finals(&out)), (2, vec![(String::new(), 256 + 960 + 256, true, true)]), "{out:?}");
        assert!(holds(&out[1], MUMBLED));
    }

    #[test]
    fn soft_words_that_only_the_model_hears_end_as_they_always_did() {
        let mut s = segmenter();
        let out = hear(&mut s, &[(3200, ROOM), (480, SOFT + 1), (3200, ROOM)]);
        let done = finals(&out);
        assert_eq!(done.len(), 1, "{out:?}");
        assert_eq!(done[0].0, "s1");
        assert!(holds(out.last().unwrap(), SOFT + 1) && !out.iter().any(begins));
        // The next sentence does not hold the sound of this one.
        let out = hear(&mut s, &[(480, LOUD + 2), (1600, ROOM)]);
        assert_eq!(finals(&out).iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["w2"]);
        assert!(!holds(out.last().unwrap(), SOFT + 1));
    }

    #[test]
    fn a_sound_that_flickers_does_not_hold_soft_words_for_ever() {
        // 1, 3 and 5 of 10 frames sound like a voice: too few for a sentence of the gate, and it is never quiet.
        for on in [16, 48, 80] {
            let flicker = [(on, MUMBLED), (160 - on, ROOM)];
            let mut s = segmenter();
            let mut out = hear(&mut s, &[(3200, ROOM), (480, SOFT + 1)]);
            out.extend(hear(&mut s, &flicker.repeat(175))); // 28 s
            assert!(finals(&out).is_empty() && !out.iter().any(begins), "{on} ms: {out:?}");
            // The limit for a long sentence counts all the same. Its words have ended long ago, so auto-answer hears it.
            out.extend(hear(&mut s, &flicker.repeat(25)));
            let done: Vec<_> = finals(&out).into_iter().map(|(text, _, speech_final, _)| (text, speech_final)).collect();
            assert_eq!(done, [("s1".to_string(), true)], "{on} ms");
            // Words that come all the time are cut there, and the sentence goes on.
            let mut s = segmenter();
            let talk: Vec<(usize, i16)> = (1..=40).flat_map(|word| [vec![(320, SOFT + word)], flicker.repeat(4)].concat()).collect();
            let out = hear(&mut s, &[vec![(3200, ROOM)], talk].concat());
            let done = finals(&out);
            assert_eq!((done.len(), done[0].2), (1, false), "{on} ms: {done:?}");
            assert!(done[0].0.starts_with("s1 s2 "), "{done:?}");
        }
    }

    #[test]
    fn a_loud_sentence_right_behind_a_soft_one_has_only_its_own_sound() {
        let mut s = segmenter();
        let mut out = hear(&mut s, &[(1520, ROOM), (480, SOFT + 1)]);
        for _ in 0..20 {
            if finals(&out).is_empty() {
                out = hear(&mut s, &[(200, ROOM)]);
            }
        }
        assert_eq!(finals(&out).len(), 1, "{out:?}");
        let out = hear(&mut s, &[(480, LOUD + 2), (1600, ROOM)]);
        assert_eq!(finals(&out), [("w2".into(), 480 + 256, true, true)], "nothing from before");
    }

    #[test]
    fn a_soft_beginning_and_what_follows_it_are_one_sentence() {
        let mut s = segmenter();
        let out = hear(&mut s, &[(1600, ROOM), (480, SOFT + 1), (640, ROOM), (960, LOUD + 2), (1600, ROOM)]);
        assert_eq!(finals(&out).iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["s1 w2"]);
        assert!(holds(out.last().unwrap(), SOFT + 1) && holds(out.last().unwrap(), LOUD + 2));
    }

    #[test]
    fn a_sentence_is_finished_although_somebody_softer_goes_on_behind_it() {
        let mut s = segmenter();
        let out = hear(&mut s, &[(800, ROOM), (1600, 20_000), (4800, MUMBLED)]);
        let done = finals(&out);
        assert_eq!((done.len(), done[0].0.as_str(), done[0].2), (1, "w17000", true), "auto-answer need not wait: {done:?}");
        assert!(out.last().is_some_and(begins), "somebody still speaks");
        assert!((256 + 1600..256 + 1600 + 1100).contains(&done[0].1), "{done:?}");
    }

    #[test]
    fn a_loud_background_does_not_hold_a_sentence_whose_words_have_ended() {
        // 11 dB softer than the speaker, and it goes on. The word is there 0.5 s after it was said, and 1.5 s later the
        // live words are at rest.
        let mut s = segmenter();
        let out = hear(&mut s, &[(800, ROOM), (1600, 10_000), (2600, MUMBLED + 800)]);
        let done = finals(&out);
        assert_eq!((done.len(), done[0].0.as_str(), done[0].2), (1, "w7000", true), "{done:?}");
        // As long as new words come, somebody still speaks.
        let mut s = segmenter();
        let parts: Vec<(usize, i16)> = (1..=8).flat_map(|word| [(320, LOUD + word), (640, MUMBLED + 800)]).collect();
        assert!(finals(&hear(&mut s, &[vec![(1600, 10_000)], parts].concat())).is_empty());
    }

    #[test]
    fn a_long_monologue_has_each_word_in_one_sentence() {
        let mut parts = vec![(800, ROOM)];
        for word in 1..=60 {
            parts.extend([(1000, LOUD + word), (if word == 20 { 160 } else { 48 }, ROOM)]);
        }
        parts.push((2000, ROOM));
        let mut s = segmenter();
        let out = hear(&mut s, &parts);
        let done = finals(&out);
        let words: Vec<String> = done.iter().flat_map(|f| f.0.split(' ').map(String::from).collect::<Vec<_>>()).collect();
        assert!(done.len() >= 3 && done.iter().all(|f| f.1 <= 28_000), "{done:?}");
        assert!(done[0].0.ends_with(" w20") && done[1].0.starts_with("w21 "), "in the only real pause: {done:?}");
        assert_eq!(done.iter().map(|f| f.2).collect::<Vec<_>>(), (1..=done.len()).map(|n| n == done.len()).collect::<Vec<_>>(), "only the last one is the end of what was said");
        assert_eq!(words, (1..=60).map(|n| format!("w{n}")).collect::<Vec<_>>(), "each once, also after the second and the third cut");
        assert!(done.iter().all(|f| !f.0.is_empty()));
        let audio: usize = done.iter().map(|f| f.1).sum();
        assert_eq!(audio, 256 + 60 * 1048 + 112 - 48 + 256, "all of the sound, and none of it twice");
        // Whoever waits for the end hears after each cut that somebody still speaks.
        assert_eq!(out.iter().filter(|e| begins(e)).count(), done.len());
    }

    #[test]
    fn after_a_cut_the_words_behind_it_are_shown_again_and_nothing_is_heard_twice() {
        let parts: Vec<(usize, i16)> = (1..=45).flat_map(|word| [(1000, LOUD + word), (if word == 9 { 304 } else { 48 }, ROOM)]).collect();
        let mut s = segmenter();
        let samples = sound(&parts);
        let (mut out, mut after) = (vec![], vec![]);
        for chunk in samples.chunks(1600) {
            let (fed, events) = (s.asr.fed, out.len());
            s.push(chunk, &mut out).unwrap();
            // Hearing 20 s again would stop both sides for seconds.
            assert!(s.asr.fed - fed <= 3200, "{} samples at once", s.asr.fed - fed);
            if let Some(at) = out[events..].iter().position(|e| matches!(e, Event::Final { .. })) {
                after.push(out[events + at..].to_vec());
            }
        }
        assert!(!after.is_empty());
        for events in after {
            let [Event::Final { text, .. }, Event::Speaking { .. }, Event::Partial { text: behind, .. }] = &events[..] else { panic!("{} events", events.len()) };
            let last: i16 = text.rsplit('w').next().unwrap().parse().unwrap();
            assert!(behind.starts_with(&format!("w{} ", last + 1)), "[{text}] [{behind}]");
        }
    }

    #[test]
    fn at_the_end_a_sentence_that_only_the_gate_hears_comes_out_once() {
        for (parts, text) in [(vec![(800, ROOM), (960, MUMBLED)], ""), (vec![(800, ROOM), (480, LOUD + 1), (160, LOUD + 2)], "w1 w2"), (vec![(800, ROOM), (240, SOFT + 1)], "s1")] {
            for stop in [false, true] {
                let mut s = segmenter();
                let mut out = hear(&mut s, &parts);
                assert!(finals(&out).is_empty());
                assert!(s.began_ms() < 2000.0 || text == "s1", "it is open");
                if stop { s.end_utterance(true, &mut out).unwrap() } else { s.finish(&mut out).unwrap() }
                assert_eq!(finals(&out).iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), [text], "{out:?}");
                assert_eq!(s.began_ms(), f64::MAX);
                out.clear();
                s.finish(&mut out).unwrap();
                assert_eq!(out, []);
            }
        }
    }

    /// The three ways in which a side is heard: with a gate, and without one with and without a second model.
    fn ways() -> [(&'static str, Segmenter<Listener>); 3] {
        [("gate", segmenter()), ("second model", Segmenter::with_audio(Listener::default(), 1, true)), ("live model alone", Segmenter::new(Listener::default(), 1))]
    }

    /// Hears it to the end. Gives each sentence with the ms where it begins and ends.
    fn placed(mut s: Segmenter<Listener>, parts: &[(usize, i16)]) -> Vec<(String, u64, u64)> {
        let mut out = hear(&mut s, parts);
        s.finish(&mut out).unwrap();
        let place = |e: Event| if let Event::Final { text, from_ms, to_ms, .. } = e { Some((text, from_ms, to_ms)) } else { None };
        out.into_iter().filter_map(place).collect()
    }

    /// Where a word begins and ends.
    fn place(parts: &[(usize, i16)], word: &str) -> (u64, u64) {
        let level = word[1..].parse::<i16>().unwrap() + if word.starts_with('w') { LOUD } else { SOFT };
        let at = parts.iter().position(|part| part.1 == level).unwrap();
        let from: usize = parts[..at].iter().map(|part| part.0).sum();
        (from as u64, (from + parts[at].0) as u64)
    }

    /// Each sentence is where its first and its last word are, give or take 200 ms.
    fn check_places(what: &str, parts: &[(usize, i16)], done: &[(String, u64, u64)]) {
        for (text, from, to) in done {
            let words: Vec<&str> = text.split(' ').collect();
            let (begins, ends) = (place(parts, words[0]).0, place(parts, words[words.len() - 1]).1);
            assert!(from.abs_diff(begins) <= 200 && to.abs_diff(ends) <= 200, "{what}: \"{text}\" was said from {begins} to {ends}, not from {from} to {to}");
        }
    }

    #[test]
    fn a_sentence_says_where_in_the_sound_it_was_said() {
        let sentence = |word| vec![(480, LOUD + word), (160, ROOM), (640, LOUD + word + 1)];
        for before in [vec![], vec![(800, ROOM)], vec![(30_000, ROOM)], vec![(30_000, 0)]] {
            for (way, s) in ways() {
                // Without a gate a sentence is still open 2.2 s after its last word.
                let parts = [before.clone(), sentence(1), vec![(3000, ROOM)], sentence(3), vec![(3000, 0)], sentence(5)].concat();
                let done = placed(s, &parts);
                let what = format!("{way}, {before:?}");
                assert_eq!(done.iter().map(|d| d.0.as_str()).collect::<Vec<_>>(), ["w1 w2", "w3 w4", "w5 w6"], "{what}");
                check_places(&what, &parts, &done);
                let end: usize = parts.iter().map(|part| part.0).sum();
                assert!(done[2].2 < (end + FRAME / MS) as u64, "{what}: the silence that ends it is not in the sound");
            }
        }
    }

    #[test]
    fn the_parts_of_a_long_monologue_are_where_they_were_said() {
        // The gate cuts before 28 s, in the pause of 600 ms and then in one of the short ones.
        let talk = (1..=60).flat_map(|word| [(1000, LOUD + word), (if word == 20 { 600 } else { 48 }, ROOM)]);
        let parts: Vec<(usize, i16)> = [(800, ROOM)].into_iter().chain(talk).collect();
        for (way, s) in ways() {
            let done = placed(s, &parts);
            assert!(done.len() >= 3, "{way}");
            assert!(done.windows(2).all(|two| two[1].1.abs_diff(two[0].2) <= 616), "{way}: nothing is between them but a pause, {done:?}");
            if way == "gate" {
                check_places(way, &parts, &done);
                continue;
            }
            // The limit of 30 s can cut a word in two. The model then writes it in both parts, and they meet inside it.
            for two in done.windows(2) {
                let (last, first) = (two[0].0.rsplit(' ').next().unwrap(), two[1].0.split(' ').next().unwrap());
                let ((from, to), next) = (place(&parts, last), place(&parts, first));
                if last == first {
                    assert!(two[0].2 == two[1].1 && (from..to).contains(&two[0].2), "{way}: {last} was said from {from} to {to}, {two:?}");
                } else {
                    assert!(two[0].2.abs_diff(to) <= 200 && two[1].1.abs_diff(next.0) <= 200, "{way}: {last} ended at {to} and {first} began at {}, {two:?}", next.0);
                }
            }
            let end = done.last().unwrap();
            assert!(done[0].1 == 800 && end.0.ends_with("w60") && end.2.abs_diff(place(&parts, "w60").1) <= 16, "{way}: {done:?}");
        }
    }

    #[test]
    fn a_word_right_before_the_end_is_where_it_was_said() {
        // The model has not written it when Finish comes, so nothing but the end brings it out.
        for (way, s) in ways() {
            let parts = [(800, ROOM), (480, LOUD + 1), (3000, ROOM), (900, LOUD + 2)];
            check_places(way, &parts, &placed(s, &parts));
        }
    }

    #[test]
    fn words_too_soft_for_the_gate_are_where_they_were_said_too() {
        for parts in [
            vec![(3200, ROOM), (480, SOFT + 1), (3200, ROOM)],
            vec![(1600, ROOM), (480, SOFT + 1), (640, ROOM), (960, LOUD + 2), (1600, ROOM)],
            vec![(1520, ROOM), (480, SOFT + 1), (1400, ROOM), (480, LOUD + 2), (1600, ROOM)],
        ] {
            let done = placed(segmenter(), &parts);
            assert!(!done.is_empty());
            check_places("soft", &parts, &done);
        }
        // Somebody softer who goes on behind a speaker is not in the speaker's sentence.
        let done = placed(segmenter(), &[(800, ROOM), (1600, 20_000), (4800, MUMBLED)]);
        assert!(done[0].1 == 800 && (2400..=2600).contains(&done[0].2), "{done:?}");
    }

    #[test]
    fn behind_a_louder_speaker_a_line_ends_after_it_begins_and_nothing_is_heard_twice() {
        // 2 s of a speaker, 25 s of somebody 12 dB softer who is cut at the limit, and 4 s for which there are no words.
        let words = (1..=24).flat_map(|word| [(1000, LOUD + word), (48, ROOM)]);
        let parts: Vec<(usize, i16)> = [(800, ROOM), (2000, 11_400)].into_iter().chain(words).chain([(4000, MUMBLED + 800), (1600, ROOM)]).collect();
        let mut s = segmenter();
        let mut out = hear(&mut s, &parts);
        s.finish(&mut out).unwrap();
        let lines: Vec<(String, usize, u64, u64)> = out.into_iter().filter_map(|e| if let Event::Final { text, audio, from_ms, to_ms, .. } = e { Some((text, audio.unwrap().len() / MS, from_ms, to_ms)) } else { None }).collect();
        assert!(lines.len() >= 2 && lines.iter().all(|(_, sound, from, to)| *sound as u64 >= to - from && from < to), "{lines:?}");
        assert!(lines.windows(2).all(|two| two[0].3 <= two[1].2), "{lines:?}");
        assert_eq!(lines.iter().map(|line| line.1).sum::<usize>(), 256 + 2000 + 24 * 1048 + 4000 + 256, "all of the sound, and none of it twice: {lines:?}");
        let said: Vec<&str> = lines.iter().flat_map(|line| line.0.split_whitespace()).collect();
        assert_eq!(said, ["w8400".to_string()].into_iter().chain((1..=24).map(|n| format!("w{n}"))).collect::<Vec<_>>(), "{lines:?}");
    }

    /// Whatever is said, in whatever order and however loud: each sound that the gate hears is in exactly one sentence,
    /// and so is each word that the model hears. Only a soft one can lie across the end of a loud sentence. The model
    /// then hears a half of it in both, and the sound of the whole word is in the second one.
    #[test]
    fn in_random_talk_nothing_is_lost_and_nothing_comes_twice() {
        let mut seed = 3u32;
        let mut random = move |n: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize % n
        };
        for round in 0..30 {
            let mut parts = vec![(800, ROOM)];
            for word in 1..=60 {
                parts.push((16 * (12 + random(60)), [LOUD, LOUD, MUMBLED, SOFT][random(4)] + word));
                parts.push((16 * [1 + random(20), 1 + random(20), 1 + random(150)][random(3)], ROOM));
            }
            let mut s = segmenter();
            let mut out = hear(&mut s, &parts);
            s.finish(&mut out).unwrap();
            let done = finals(&out);
            let words: Vec<&str> = done.iter().flat_map(|f| f.0.split_whitespace()).collect();
            let places: Vec<(u64, u64)> = out.iter().filter_map(|e| if let Event::Final { from_ms, to_ms, .. } = e { Some((*from_ms, *to_ms)) } else { None }).collect();
            assert!(places.iter().all(|(from, to)| from < to) && places.windows(2).all(|two| two[0].1 <= two[1].0), "round {round}: {places:?}");
            let mut at = 0;
            for (ms, level) in parts {
                let (from, to) = (at, at + ms as u64);
                at = to;
                let placed: u64 = places.iter().map(|place| place.1.min(to).saturating_sub(place.0.max(from))).sum();
                assert!(level < MUMBLED || placed == ms as u64, "round {round}: {placed} of {ms} ms at {from}, {places:?}");
                let samples = |event: &Event| if let Event::Final { audio: Some(a), .. } = event { a.iter().filter(|s| **s == level).count() } else { 0 };
                let times = match level {
                    l if l >= LOUD => words.iter().filter(|w| **w == format!("w{}", l - LOUD)).count(),
                    l if (SOFT..MUMBLED).contains(&l) => words.iter().filter(|w| **w == format!("s{}", l - SOFT)).count(),
                    _ => 1,
                };
                if level != ROOM {
                    let given: usize = out.iter().map(samples).sum();
                    assert!(level < MUMBLED || given == ms * MS / 2, "round {round}: {given} of {} samples of {level}", ms * MS / 2);
                    let most = if level >= LOUD { 1 } else { 2 };
                    assert!((1..=most).contains(&times), "round {round}: {times} times word {level}, {words:?}");
                }
            }
        }
    }

    #[test]
    fn a_model_that_breaks_still_reports_it() {
        let mut s = segmenter();
        s.asr.broken = true;
        assert!(s.push(&sound(&[(400, LOUD + 1)]), &mut vec![]).is_err());
    }
}

#[cfg(test)]
mod same_as_before {
    use super::*;
    use sha2::{Digest, Sha256};

    pub struct Random(pub u32);
    impl Random {
        pub fn below(&mut self, n: u32) -> u32 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (self.0 >> 8) % n
        }
    }

    /// Hears, corrects, takes back and finishes words as it likes, but the same ones each time.
    pub struct Moody {
        pub random: Random,
        pub words: Vec<String>,
    }
    impl Engine for Moody {
        fn feed(&mut self, pcm: &[f32]) -> Result<(), String> {
            let n = self.random.below(40) + (pcm[0].abs() * 1000.0) as u32 % 3;
            match n {
                0 => self.words.clear(),
                1..=3 => drop(self.words.pop()),
                4..=14 => self.words.push(format!("w{}", self.random.below(1000))),
                15..=18 => self.words.push(format!("w{}.", self.random.below(1000))),
                _ => {}
            }
            Ok(())
        }
        fn finalize(&mut self) -> Result<String, String> {
            if self.random.below(4) == 0 {
                self.words.push("late".into());
            }
            Ok(std::mem::take(&mut self.words).join(" "))
        }
        fn text(&mut self) -> Result<String, String> {
            Ok(self.words.join(" "))
        }
        fn begin(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    /// Languages whose sentences are not cut by sound: 20 random streams of about 90 seconds give the events, with their
    /// audio, that they gave before there was a gate. The number was written down then.
    #[test]
    fn without_a_gate_every_event_is_the_same() {
        let mut hash = Sha256::new();
        for stream in 0..20 {
            let mut random = Random(stream);
            let engine = Moody { random: Random(stream + 1000), words: vec![] };
            let mut s = Segmenter::with_audio(engine, (stream % 2) as u8, stream % 3 != 0);
            let mut out = vec![];
            for _ in 0..900 {
                let loud = if random.below(3) == 0 { 0 } else { 2000 };
                let chunk: Vec<i16> = (0..[1600, 1600, 1600, 777, 4000][random.below(5) as usize]).map(|_| random.below(loud + 1) as i16).collect();
                s.push(&chunk, &mut out).unwrap();
            }
            if stream % 4 == 0 { s.end_utterance(true, &mut out).unwrap() } else { s.finish(&mut out).unwrap() }
            assert!(out.iter().filter(|e| matches!(e, Event::Final { .. })).count() > 5);
            for e in &out {
                hash.update(match e {
                    Event::Partial { channel, text } => format!("{channel} {text}"),
                    Event::Final { channel, text, speech_final, audio, .. } => format!("{channel} {text} {speech_final} {audio:?}"),
                    Event::Speaking { .. } => panic!("no gate"),
                });
            }
            hash.update(format!("{:?}", s.stats));
        }
        assert_eq!(format!("{:x}", hash.finalize()), "b3847d3cb2ca6fa2c79c1441a451b87912785bc6f52fed198d78f7e48e5eb949");
    }
}

#[cfg(test)]
mod random_places {
    use super::same_as_before::{Moody, Random};
    use super::*;

    /// Whatever the model writes, and whoever is louder: no line ends before it begins, and those of one side are in order
    /// and never overlap. That holds with a gate and without one.
    #[test]
    fn the_lines_of_a_side_never_overlap_or_go_backwards() {
        let mut lines = 0;
        for stream in 0..90 {
            let mut random = Random(stream);
            let engine = Moody { random: Random(stream + 1000), words: vec![] };
            let mut s = match stream % 3 {
                0 => Segmenter::new(engine, 1),
                1 => Segmenter::with_audio(engine, 1, true),
                _ => Segmenter::by_sound(engine, 1, SpeechGate::with(Box::new(|frame| if frame.iter().any(|x| x.abs() > 1000.0 / 32768.0) { 0.95 } else { 0.1 }))),
            };
            let mut out = vec![];
            for _ in 0..4 {
                // A speaker, somebody 10 to 18 dB softer, and a pause that ends the sentence or does not.
                for (level, ms) in [(20_000, random.below(28_000)), ([6300, 5000, 3500, 2500][random.below(4) as usize], random.below(30_000)), (0, random.below(2000))] {
                    let mut heard = 0;
                    while heard < ms {
                        let (word, pause) = (96 + random.below(1200), 16 + random.below(300));
                        let room = random.below(90) as i16;
                        let sound: Vec<i16> = (0..word * 16).map(|_| level).chain((0..pause * 16).map(|_| room)).collect();
                        for chunk in sound.chunks([1600, 777, 4000][random.below(3) as usize]) {
                            s.push(chunk, &mut out).unwrap();
                        }
                        heard += word + pause;
                    }
                }
            }
            if stream % 4 == 0 { s.end_utterance(true, &mut out).unwrap() } else { s.finish(&mut out).unwrap() }
            let places: Vec<(u64, u64)> = out.iter().filter_map(|e| if let Event::Final { from_ms, to_ms, .. } = e { Some((*from_ms, *to_ms)) } else { None }).collect();
            // This model also writes words where nothing is heard. Such a word has a moment and no length.
            assert!(places.iter().all(|(from, to)| from <= to) && places.windows(2).all(|two| two[0].1 <= two[1].0), "stream {stream}: {places:?}");
            lines += places.len();
        }
        assert!(lines > 500, "{lines}");
    }
}
