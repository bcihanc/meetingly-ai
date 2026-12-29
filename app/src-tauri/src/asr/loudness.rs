//! Where in the sound words were said that only the live model has heard. The model says when it wrote a word, which is
//! up to a second later. How loud the sound was then tells the rest. Where the gate hears a sentence it knows better
//! (speech_gate.rs).

use super::speech_gate::{FRAME, SILENCE};
use std::collections::VecDeque;
use std::ops::Range;

/// A frame counts as sound when it is at most 30 dB below the loudest one and 6 dB above the quietest one.
const FAR: f32 = 0.001;
const ABOVE_ROOM: f32 = 4.0;
/// Sounds with a shorter break between them (288 ms) belong together.
const BREAK: usize = 18;

/// The power of the last frames of one channel.
pub struct Loudness {
    power: VecDeque<f32>,
    kept: usize,
    /// Of the frame that is not full yet.
    sum: f32,
    /// Samples pushed so far.
    pub total: usize,
}

impl Loudness {
    /// Keeps this many samples.
    pub fn new(samples: usize) -> Loudness {
        let kept = samples / FRAME;
        Loudness { power: VecDeque::with_capacity(kept), kept, sum: 0.0, total: 0 }
    }

    pub fn push(&mut self, sound: &[f32]) {
        for x in sound {
            self.sum += x * x;
            self.total += 1;
            if self.total % FRAME == 0 {
                if self.power.len() == self.kept {
                    self.power.pop_front();
                }
                self.power.push_back(std::mem::take(&mut self.sum) / FRAME as f32);
            }
        }
    }

    /// Where in this stretch the words were said, from the sound nearest to `first` to the one nearest to `last`. These
    /// are the moments at which the first and the last of them were said, as far as the model tells. They are the
    /// answer when nothing in the stretch is louder than the rest.
    pub fn spoken(&self, stretch: Range<usize>, first: usize, last: usize) -> Range<usize> {
        let last = last.max(first);
        let within = |sample: usize| sample.clamp(stretch.start, stretch.end.max(stretch.start));
        let sounds = self.sounds(&stretch);
        let nearest = |sample: usize| sounds.iter().min_by_key(|sound| sound.start.saturating_sub(sample).max(sample.saturating_sub(sound.end)));
        match (nearest(first), nearest(last)) {
            (Some(first), Some(last)) => within(first.start)..within(last.end),
            _ => within(first)..within(last),
        }
    }

    fn sounds(&self, stretch: &Range<usize>) -> Vec<Range<usize>> {
        let frames = self.total / FRAME;
        let oldest = frames - self.power.len();
        let to = (stretch.end / FRAME).clamp(oldest, frames);
        let from = (stretch.start / FRAME).clamp(oldest, to);
        let power = self.power.range(from - oldest..to - oldest);
        let audible: Vec<f32> = power.clone().copied().filter(|power| *power >= SILENCE).collect();
        let loudest = audible.iter().copied().fold(0.0, f32::max);
        let room = audible.iter().copied().fold(f32::MAX, f32::min) * ABOVE_ROOM;
        // An even sound is the room, unless there is digital silence around it.
        let least = if room > loudest && audible.len() < power.len() { SILENCE } else { room.max(loudest * FAR) };
        let mut sounds: Vec<Range<usize>> = vec![];
        for (frame, _) in (from..).zip(power).filter(|(_, power)| **power >= least) {
            match sounds.last_mut().filter(|sound| frame - sound.end < BREAK) {
                Some(sound) => sound.end = frame + 1,
                None => sounds.push(frame..frame + 1),
            }
        }
        sounds.into_iter().map(|sound| sound.start * FRAME..sound.end * FRAME).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: usize = 16;

    /// Sound from (ms, loudness) parts, in pieces that do not fit the frames.
    fn heard(parts: &[(usize, f32)]) -> Loudness {
        let mut loudness = Loudness::new(40_000 * MS);
        let sound: Vec<f32> = parts.iter().flat_map(|&(ms, a)| (0..ms * MS).map(move |i| if i % 2 == 0 { a } else { -a })).collect();
        sound.chunks(777).for_each(|piece| loudness.push(piece));
        loudness
    }

    fn spoken(parts: &[(usize, f32)], stretch: Range<usize>, first: usize, last: usize) -> Range<usize> {
        let at = heard(parts).spoken(stretch.start * MS..stretch.end * MS, first * MS, last * MS);
        at.start / MS..at.end / MS
    }

    #[test]
    fn words_are_where_the_nearest_sound_is() {
        // A cough, a sentence with short breaks in it, and a door.
        let parts = [(1600, 0.001), (160, 0.2), (800, 0.001), (640, 0.3), (160, 0.001), (640, 0.02), (960, 0.001), (160, 0.5), (640, 0.001)];
        let sentence = 2560..4000;
        for (first, last) in [(2700, 3900), (2500, 4100), (3000, 3000)] {
            assert_eq!(spoken(&parts, 0..5760, first, last), sentence, "{first} to {last}");
        }
        // Two sentences: from the beginning of one to the end of the other.
        let two = [(800, 0.0), (800, 0.3), (640, 0.0), (800, 0.3), (800, 0.0)];
        assert_eq!(spoken(&two, 0..3840, 1500, 3000), 800..3040);
        assert_eq!(spoken(&two, 0..3840, 3000, 3000), 2240..3040);
    }

    #[test]
    fn nothing_outside_the_stretch_counts() {
        let parts = [(3200, 0.3), (800, 0.0)];
        assert_eq!(spoken(&parts, 1000..3500, 1500, 1900), 1000..3200);
        assert_eq!(spoken(&[(800, 0.0), (3200, 0.3)], 0..2000, 1500, 1900), 800..2000);
        assert_eq!(spoken(&parts, 3500..3900, 0, 9000), 3500..3900, "nothing is heard in it");
        assert_eq!(spoken(&parts, 3900..3000, 3500, 3500), 3900..3900, "there is none");
    }

    #[test]
    fn in_an_even_noise_the_words_are_when_the_model_says() {
        for level in [0.0, 0.05] {
            assert_eq!(spoken(&[(5000, level)], 1000..4000, 2000, 3000), 2000..3000);
        }
        // Speech 12 dB above a fan is still found, also when the microphone is muted after it.
        assert_eq!(spoken(&[(1600, 0.02), (1600, 0.08), (1600, 0.02)], 0..4800, 3000, 3000), 1600..3200);
        assert_eq!(spoken(&[(1600, 0.02), (1600, 0.08), (800, 0.02), (1600, 0.0)], 0..5600, 3000, 3000), 1600..3200);
    }

    #[test]
    fn it_remembers_as_much_as_it_was_told_to() {
        let mut loudness = heard(&[(60_000, 0.0), (1600, 0.3), (38_400, 0.0)]);
        assert_eq!((loudness.total, loudness.power.len()), (100_000 * MS, 2500));
        assert_eq!(loudness.spoken(0..100_000 * MS, 61_000 * MS, 61_000 * MS), 60_000 * MS..61_600 * MS);
        loudness.push(&vec![0.0; 1600 * MS]);
        assert_eq!(loudness.spoken(0..61_600 * MS, 61_000 * MS, 61_000 * MS), 61_000 * MS..61_000 * MS, "forgotten");
    }
}
