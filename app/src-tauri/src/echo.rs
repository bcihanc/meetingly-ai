//! Takes the other side out of the microphone. Without headphones the microphone hears the loudspeaker too, and the
//! other side's words would be written as the user's as well.
//!
//! The work is done by the echo canceller of WebRTC (sonora). It learns the way from the loudspeaker to the microphone by
//! itself, up to half a second, and needs a few seconds of the other side for that. Nothing else of WebRTC is used: no
//! noise suppression and no gain. The app asks for it on a Mac with an Apple chip only (`features` in app.rs).

use crate::asr_spike::{read_wav16, write_wav_mono16};
use sonora::config::EchoCanceller;
use sonora::{AudioProcessing, Config, StreamConfig};
use std::panic::{catch_unwind, AssertUnwindSafe};

/// 10 ms at 16 kHz, the piece that the canceller works on.
const FRAME: usize = 160;
/// The canceller hands the sound on 8 ms later.
pub const HELD_BACK: usize = 128;
/// After so many failures in a row the reason will not pass. The sound goes on as it comes then.
const GIVE_UP: u32 = 10;

pub struct EchoRemover {
    canceller: AudioProcessing,
    /// In a row.
    failures: u32,
    /// Whether the log knows that it fails.
    told: bool,
}

fn canceller() -> AudioProcessing {
    let one_side = StreamConfig::new(16_000, 1);
    // Without the filter for low notes, nothing of the user's own sound changes while the other side is silent.
    let echo_canceller = Some(EchoCanceller { enforce_high_pass_filtering: false, ..Default::default() });
    let config = Config { echo_canceller, ..Default::default() };
    AudioProcessing::builder().config(config).capture_config(one_side).render_config(one_side).build()
}

impl EchoRemover {
    pub fn new() -> EchoRemover {
        EchoRemover { canceller: canceller(), failures: 0, told: false }
    }

    /// Takes `other` out of `microphone`. Both are of the same time and equally long, a multiple of 10 ms.
    pub fn clean(&mut self, microphone: &mut [f32], other: &[f32]) {
        for (microphone, other) in microphone.chunks_exact_mut(FRAME).zip(other.chunks_exact(FRAME)) {
            if self.failures == GIVE_UP {
                return;
            }
            // A lost sentence is worse than an echo, so nothing that goes wrong in there may stop the sound.
            match catch_unwind(AssertUnwindSafe(|| self.frame(microphone, other))).unwrap_or(Err("it broke off".into())) {
                Ok(clean) => {
                    microphone.copy_from_slice(&clean);
                    self.failures = 0;
                }
                Err(why) => {
                    if !std::mem::replace(&mut self.told, true) {
                        crate::warn!("echo", "not removed: {why}");
                    }
                    self.failures += 1;
                    if self.failures == GIVE_UP {
                        crate::warn!("echo", "given up until a side is opened again");
                    }
                    // What the old one has learnt can be broken too.
                    self.canceller = canceller();
                }
            }
        }
    }

    fn frame(&mut self, microphone: &[f32], other: &[f32]) -> Result<[f32; FRAME], String> {
        let (mut played, mut clean) = ([0.0; FRAME], [0.0; FRAME]);
        self.canceller.process_render_f32(&[other], &mut [&mut played]).map_err(|e| e.to_string())?;
        self.canceller.process_capture_f32(&[microphone], &mut [&mut clean]).map_err(|e| e.to_string())?;
        if clean.iter().all(|x| x.is_finite()) {
            Ok(clean)
        } else {
            Err("what came out is no sound".into())
        }
    }
}

/// Cleans a recording as the app cleans a meeting, to measure what it does (docs/echo.md). The input is a stereo WAV with
/// the microphone on the left and the other side on the right, the output only the microphone. Both 16 kHz, 16-bit.
///   meetingly --clean-echo <in.wav> <out.wav>
pub fn clean_file(args: &[String]) -> Result<(), String> {
    let [from, to] = args else { return Err("usage: --clean-echo <in.wav> <out.wav>".into()) };
    let both = read_wav16(from, 2)?;
    let mut sides = [0, 1].map(|side| both.iter().skip(side).step_by(2).map(|s| f32::from(*s) / 32_768.0).collect::<Vec<_>>());
    let [microphone, other] = &mut sides;
    EchoRemover::new().clean(microphone, other);
    write_wav_mono16(to, &microphone.iter().map(|s| (s * 32_768.0) as i16).collect::<Vec<_>>())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const SECOND: usize = 16_000;

    impl EchoRemover {
        /// Hands on the microphone as it comes.
        pub(crate) fn that_gave_up() -> EchoRemover {
            EchoRemover { failures: GIVE_UP, ..EchoRemover::new() }
        }
    }

    /// Always the same numbers, from 0 to 1.
    pub(crate) struct Dice(pub(crate) u32);

    impl Dice {
        pub(crate) fn roll(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0 as f32 / u32::MAX as f32
        }
    }

    /// Noise that swells and fades like syllables, with a pause after every few of them. Most of it is between 100 and
    /// 800 Hz, as in a voice.
    pub(crate) fn speech(seconds: usize, seed: u32) -> Vec<f32> {
        let mut dice = Dice(seed);
        let mut out = Vec::with_capacity(seconds * SECOND);
        let (mut low, mut rumble) = (0.0, 0.0);
        while out.len() < seconds * SECOND {
            for _ in 0..4 + (dice.roll() * 5.0) as usize {
                let (length, loudness) = (1600 + (dice.roll() * 2400.0) as usize, 0.1 + dice.roll() * 0.2);
                for i in 0..length {
                    low += 0.25 * (dice.roll() * 2.0 - 1.0 - low);
                    rumble += 0.04 * (low - rumble);
                    out.push((low - rumble) * loudness * (std::f32::consts::PI * i as f32 / length as f32).sin());
                }
            }
            out.resize(out.len() + 3200 + (dice.roll() * 6400.0) as usize, 0.0);
        }
        out.truncate(seconds * SECOND);
        out
    }

    /// What a microphone hears of a loudspeaker: the sound itself after `delay_ms`, and 60 reflections that fade within
    /// 200 ms. At a third of the loudness, with the faint noise of a microphone.
    pub(crate) fn through_a_room(sound: &[f32], delay_ms: usize) -> Vec<f32> {
        let mut dice = Dice(12_345);
        let mut copies = vec![(delay_ms * 16, 1.0)];
        for _ in 0..60 {
            let (behind, sign) = (dice.roll() * 3200.0, if dice.roll() > 0.5 { 1.0 } else { -1.0 });
            copies.push((delay_ms * 16 + behind as usize, sign * 0.5 * (-behind / 900.0).exp()));
        }
        let heard = |i: usize| copies.iter().filter(|(d, _)| *d <= i).map(|(d, gain)| gain * sound[i - d]).sum::<f32>();
        (0..sound.len()).map(|i| 0.3 * heard(i) + (dice.roll() - 0.5) * 0.0006).collect()
    }

    /// How much louder a is than b.
    pub(crate) fn decibels(a: &[f32], b: &[f32]) -> f32 {
        let power = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32;
        10.0 * (power(a) / power(b)).log10()
    }

    fn cleaned(microphone: &[f32], other: &[f32], block: usize) -> Vec<f32> {
        let mut remover = EchoRemover::new();
        let mut out = microphone.to_vec();
        for (microphone, other) in out.chunks_mut(block).zip(other.chunks(block)) {
            remover.clean(microphone, other);
        }
        out
    }

    #[test]
    fn the_other_side_alone_is_gone() {
        let other = speech(15, 1);
        // The last one is as late as an echo can come when the mixer lets the microphone wait and the room is slow.
        for delay in [30, 120, 250, 450] {
            let microphone = through_a_room(&other, delay);
            let left = decibels(&cleaned(&microphone, &other, 1600)[5 * SECOND..], &microphone[5 * SECOND..]);
            assert!(left < -25.0, "{delay} ms behind: {left} dB");
        }
    }

    #[test]
    fn the_users_own_voice_stays() {
        // The other side speaks for 10 s, then the user answers.
        let mut other = speech(20, 1);
        other[10 * SECOND..].fill(0.0);
        let mut you = speech(20, 2);
        you[..11 * SECOND].fill(0.0);
        let microphone: Vec<f32> = through_a_room(&other, 120).iter().zip(&you).map(|(echo, you)| echo + you).collect();
        let change = decibels(&cleaned(&microphone, &other, 1600)[11 * SECOND..], &you[11 * SECOND..]);
        assert!(change.abs() < 1.0, "{change} dB");
    }

    #[test]
    fn a_silent_other_side_changes_nothing() {
        let you = speech(10, 2);
        let out = cleaned(&you, &vec![0.0; you.len()], 1600);
        // It comes 8 ms later. Otherwise it is the same sound.
        let error: Vec<f32> = you.iter().zip(&out[128..]).map(|(before, after)| before - after).collect();
        assert!(decibels(&error, &you) < -60.0, "{} dB", decibels(&error, &you));
    }

    #[test]
    fn both_sides_keep_their_length() {
        let other = speech(3, 1);
        let microphone = through_a_room(&other, 30);
        let out = cleaned(&microphone, &other, FRAME);
        assert_eq!(out.len(), microphone.len());
        assert!(out == cleaned(&microphone, &other, 1600), "it does not matter how much comes at once");
        assert!(out != microphone);
    }

    #[test]
    fn what_cannot_be_cleaned_goes_on_as_it_came_and_is_logged_once() {
        let says = |what: &str| crate::logger::lines().iter().filter(|line| line.contains(&format!("[echo] {what}"))).count();
        let other = speech(12, 1);
        let mut microphone = through_a_room(&other, 30);
        microphone[2 * SECOND..2 * SECOND + FRAME].fill(f32::NAN);
        // And one bad block now and then, which is no reason to give up.
        (0..GIVE_UP as usize * 2).for_each(|n| microphone[2 * SECOND + (n + 2) * 4 * FRAME] = f32::NAN);
        let out = cleaned(&microphone, &other, 1600);
        assert!(out[2 * SECOND..2 * SECOND + FRAME].iter().all(|x| x.is_nan()), "that block");
        assert_eq!(out.iter().filter(|x| x.is_nan()).count(), microphone.iter().filter(|x| x.is_nan()).count(), "and no other");
        assert!(decibels(&out[7 * SECOND..], &microphone[7 * SECOND..]) < -25.0, "the next ones are cleaned again");
        assert_eq!((says("not removed"), says("given up")), (1, 0));
        // A whole second of it: it is given up, and the user is still heard.
        microphone[..SECOND].fill(f32::NAN);
        let out = cleaned(&microphone, &other, 1600);
        assert!(out[SECOND..2 * SECOND] == microphone[SECOND..2 * SECOND]);
        assert_eq!((says("not removed"), says("given up")), (2, 1), "once for each remover");
    }

    #[test]
    fn a_recording_is_cleaned_as_a_meeting_is() {
        let dir = crate::test_dir::test_dir("echo");
        std::fs::create_dir_all(&dir).unwrap();
        let [both, one, out] = ["both.wav", "one.wav", "out.wav"].map(|name| dir.join(name).to_string_lossy().into_owned());
        let other = speech(8, 1);
        let microphone = through_a_room(&other, 30);
        let sample = |x: &f32| (x * 32_768.0) as i16;
        write_wav_mono16(&one, &microphone.iter().zip(&other).flat_map(|(you, them)| [sample(you), sample(them)]).collect::<Vec<_>>()).unwrap();
        // The same file with two channels in its header.
        let mut bytes = std::fs::read(&one).unwrap();
        bytes[22] = 2;
        std::fs::write(&both, bytes).unwrap();
        clean_file(&[both.clone(), out.clone()]).unwrap();
        let cleaned: Vec<f32> = crate::asr_spike::read_wav_mono16(&out).unwrap().iter().map(|s| f32::from(*s) / 32_768.0).collect();
        assert_eq!(cleaned.len(), microphone.len());
        assert!(decibels(&cleaned[5 * SECOND..], &microphone[5 * SECOND..]) < -25.0);
        assert!(clean_file(&[one, out]).unwrap_err().contains("2 ch"), "one side alone cannot be cleaned");
    }
}
