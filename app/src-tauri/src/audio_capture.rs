//! Native audio capture (in the Electron app this ran in the panel's web page). Delivers 16 kHz stereo PCM16
//! chunks, interleaved: left = microphone (you), right = system audio (them), plus input levels for the toolbar.
//!
//! "microphone": the default or chosen input device. "system": what the user hears (WASAPI loopback on Windows,
//! a CoreAudio tap on macOS 14.6+, a "Monitor of …" input on Linux). "both": one per channel.
//! Not carried over from the browser: echo cancellation, noise suppression and automatic gain on the microphone.

use crate::i18n::t;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::Serialize;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

const RATE: usize = 16_000;
/// One chunk: 100 ms of stereo audio.
const CHUNK_FRAMES: usize = 1600;
const LEVEL_EVERY: Duration = Duration::from_millis(120);
/// A captured side that falls this far behind the other is padded with silence instead of holding the chunk.
const MAX_LAG_FRAMES: usize = 4 * CHUNK_FRAMES;
/// The mixing thread looks for new sound this often, so it needs little longer to hand on its last.
const MIX_EVERY: Duration = Duration::from_millis(40);
const FINISH_LIMIT: Duration = Duration::from_millis(300);

#[derive(Serialize, Clone)]
pub struct InputDevice {
    pub id: String,
    pub label: String,
    #[serde(rename = "isMonitor")]
    pub is_monitor: bool,
}

fn device_name(d: &cpal::Device) -> String {
    d.description().map(|x| x.name().to_string()).unwrap_or_else(|_| "?".into())
}

fn is_monitor(label: &str) -> bool {
    let l = label.to_lowercase();
    ["monitor of", "blackhole", "loopback", "stereo mix", "what u hear"].iter().any(|k| l.contains(k))
}

/// Input devices (the device name is its id: stable across runs).
pub fn list_inputs() -> Vec<InputDevice> {
    let host = cpal::default_host();
    host.input_devices()
        .map(|ds| {
            ds.map(|d| {
                let name = device_name(&d);
                InputDevice { id: name.clone(), is_monitor: is_monitor(&name), label: name }
            })
            .collect()
        })
        .unwrap_or_default()
}

/// Turns one device's audio (any rate, any channel count) into 16 kHz mono: channels averaged, a box filter as
/// a simple anti-alias low-pass, then linear interpolation.
struct Resampler {
    ratio: f64,
    /// Position of the next output sample, counted from the last sample of the previous block.
    pos: f64,
    taps: usize,
    window: std::collections::VecDeque<f32>,
    prev: Option<f32>,
}

impl Resampler {
    fn new(rate: u32) -> Resampler {
        let ratio = rate as f64 / RATE as f64;
        Resampler { ratio, pos: 0.0, taps: ratio.ceil().max(1.0) as usize, window: Default::default(), prev: None }
    }

    fn process(&mut self, mono: &[f32], out: &mut Vec<f32>) {
        if mono.is_empty() {
            return;
        }
        // Box filter over `taps` samples, continuing across blocks.
        let mut buf = Vec::with_capacity(mono.len() + 1);
        buf.extend(self.prev);
        for &x in mono {
            self.window.push_back(x);
            if self.window.len() > self.taps {
                self.window.pop_front();
            }
            buf.push(self.window.iter().sum::<f32>() / self.window.len() as f32);
        }
        // Linear interpolation at the output rate; index 0 is the previous block's last sample.
        while self.pos + 1.0 < buf.len() as f64 {
            let i = self.pos.floor() as usize;
            let frac = (self.pos - i as f64) as f32;
            out.push(buf[i] * (1.0 - frac) + buf[i + 1] * frac);
            self.pos += self.ratio;
        }
        self.pos -= (buf.len() - 1) as f64;
        self.prev = buf.last().copied();
    }
}

/// Samples from a device callback, already mono, waiting for the mixing thread.
#[derive(Default)]
struct Inbox {
    samples: Vec<f32>,
}

fn open_input(device: &cpal::Device, config: cpal::SupportedStreamConfig, inbox: Arc<Mutex<Inbox>>) -> Result<cpal::Stream, String> {
    let channels = config.channels().max(1) as usize;
    // WASAPI reports an overrun as a loopback stream starts: routine, so only in the debug log.
    let err = |e| crate::debug!("audio", "stream error: {e}");
    macro_rules! build {
        ($t:ty, $conv:expr) => {{
            let inbox = inbox.clone();
            device.build_input_stream::<$t, _, _>(
                config.config(),
                move |data: &[$t], _| {
                    let mut b = inbox.lock().unwrap();
                    for frame in data.chunks(channels) {
                        let sum: f32 = frame.iter().map(|&s| $conv(s)).sum();
                        b.samples.push(sum / frame.len() as f32);
                    }
                },
                err,
                Some(Duration::from_secs(5)),
            )
        }};
    }
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => build!(f32, |s: f32| s),
        cpal::SampleFormat::I16 => build!(i16, |s: i16| s as f32 / 32768.0),
        cpal::SampleFormat::I32 => build!(i32, |s: i32| s as f32 / 2_147_483_648.0),
        cpal::SampleFormat::U16 => build!(u16, |s: u16| (s as f32 - 32768.0) / 32768.0),
        other => return Err(format!("unsupported sample format {other:?}")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

/// (is the microphone, inbox, resampler)
type Side = (bool, Arc<Mutex<Inbox>>, Resampler);

/// The two sides at 16 kHz, on their way into chunks. A captured side that lags far behind the other is padded with
/// silence, so that it never holds the other back.
#[derive(Default)]
struct Mixer {
    mic: Vec<f32>,
    sys: Vec<f32>,
    has_mic: bool,
    has_sys: bool,
}

impl Mixer {
    fn collect(&mut self, sides: &mut [Side]) {
        for (is_mic, inbox, resampler) in sides {
            let raw = std::mem::take(&mut inbox.lock().unwrap().samples);
            resampler.process(&raw, if *is_mic { &mut self.mic } else { &mut self.sys });
        }
    }

    /// 100 ms of each side, once there is enough.
    fn next_chunk(&mut self) -> Option<(Vec<f32>, Vec<f32>)> {
        let ready = (!self.has_mic || self.mic.len() >= CHUNK_FRAMES) && (!self.has_sys || self.sys.len() >= CHUNK_FRAMES);
        if ready || self.mic.len().max(self.sys.len()) >= MAX_LAG_FRAMES { self.last_chunk() } else { None }
    }

    /// The same when the capture ends and nothing more comes: whatever is left.
    fn last_chunk(&mut self) -> Option<(Vec<f32>, Vec<f32>)> {
        if self.mic.is_empty() && self.sys.is_empty() {
            return None;
        }
        let take = |q: &mut Vec<f32>| -> Vec<f32> {
            let mut part: Vec<f32> = q.drain(..q.len().min(CHUNK_FRAMES)).collect();
            part.resize(CHUNK_FRAMES, 0.0);
            part
        };
        Some((take(&mut self.mic), take(&mut self.sys)))
    }
}

pub type OnChunk = Arc<dyn Fn(Vec<u8>) + Send + Sync>;
pub type OnLevels = Arc<dyn Fn(Option<f32>, Option<f32>) + Send + Sync>;

pub struct AudioCapture {
    stop: Arc<AtomicBool>,
    /// Asks the mixer for the sound that it still holds. It drops what it got here when that is out.
    hand_on: std::sync::mpsc::Sender<oneshot::Sender<()>>,
    pub warnings: Vec<String>,
    /// Whether system audio (the other side) opened; false when only the microphone is captured.
    pub captures_system: bool,
}

impl AudioCapture {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// Hands on what came in before this call: the mixer holds the last 100 ms back, and 400 ms when one side delivers
    /// nothing. The future ends when all of it is out. The capture goes on.
    pub fn hand_on(&self) -> impl Future<Output = ()> + Send + 'static {
        let (is_out, out) = oneshot::channel();
        let _ = self.hand_on.send(is_out);
        async move {
            let _ = tokio::time::timeout(FINISH_LIMIT, out).await;
        }
    }

    /// The same, and stops.
    pub async fn finish(self) {
        let out = self.hand_on();
        self.stop();
        out.await
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

fn mic_error(e: &str) -> String {
    if e.to_lowercase().contains("denied") || e.contains("0x80070005") {
        if cfg!(target_os = "macos") {
            t("Microphone access was denied. Allow Meetingly in System Settings → Privacy & Security → Microphone.")
        } else {
            t("Microphone access was denied. Allow it in Windows Settings → Privacy → Microphone.")
        }
    } else {
        format!("Microphone error: {e}")
    }
}

fn system_hint() -> String {
    if cfg!(target_os = "macos") {
        t("System audio needs macOS 14.6 or newer and Screen & System Audio Recording permission for Meetingly (System Settings → Privacy & Security).")
    } else if cfg!(target_os = "linux") {
        t("On Linux, pick the \"Monitor of …\" input device in Settings to capture system audio.")
    } else {
        t("System audio capture is not available on this machine. It records the Windows default output device.")
    }
}

/// Mixes the sides until it is told to stop: resampled into their queues, and from there out in chunks. When somebody
/// asks for it, what does not fill a chunk goes out too.
fn mix(mut sides: Vec<Side>, stop: &AtomicBool, hand_on: &std::sync::mpsc::Receiver<oneshot::Sender<()>>, on_chunk: &OnChunk, on_levels: &OnLevels) {
    let mut mixer = Mixer { has_mic: sides.iter().any(|s| s.0), has_sys: sides.iter().any(|s| !s.0), ..Default::default() };
    let mut last_levels = Instant::now();
    let mut last_report = Instant::now();
    let mut peak = (0f32, 0f32);
    let (mut mic_level, mut sys_level) = (0f32, 0f32);
    let send = |(m, s): (Vec<f32>, Vec<f32>)| {
        let rms = |v: &[f32]| (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt();
        let to16 = |v: f32| {
            let s = v.clamp(-1.0, 1.0);
            (if s < 0.0 { s * 32768.0 } else { s * 32767.0 }) as i16
        };
        let mut pcm = Vec::with_capacity(CHUNK_FRAMES * 4);
        for i in 0..CHUNK_FRAMES {
            pcm.extend_from_slice(&to16(m[i]).to_le_bytes());
            pcm.extend_from_slice(&to16(s[i]).to_le_bytes());
        }
        on_chunk(pcm);
        ((rms(&m) * 4.0).min(1.0), (rms(&s) * 4.0).min(1.0))
    };
    let hand_on_rest = |mixer: &mut Mixer, sides: &mut [Side]| {
        let asked: Vec<_> = hand_on.try_iter().collect();
        if !asked.is_empty() {
            mixer.collect(sides);
            while let Some(chunk) = mixer.last_chunk() {
                send(chunk);
            }
        }
    };
    while !stop.load(Ordering::SeqCst) {
        std::thread::sleep(MIX_EVERY);
        hand_on_rest(&mut mixer, &mut sides);
        mixer.collect(&mut sides);
        while let Some(chunk) = mixer.next_chunk() {
            (mic_level, sys_level) = send(chunk);
        }
        if last_levels.elapsed() >= LEVEL_EVERY {
            last_levels = Instant::now();
            on_levels(mixer.has_mic.then_some(mic_level), mixer.has_sys.then_some(sys_level));
            peak = (peak.0.max(mic_level), peak.1.max(sys_level));
        }
        // The loudest level of each side every 10 s, in the debug log (diagnosing "it hears nothing").
        if last_report.elapsed() >= Duration::from_secs(10) {
            last_report = Instant::now();
            crate::debug!("audio", "peak levels: microphone {:.3}, system {:.3}", peak.0, peak.1);
            peak = (0.0, 0.0);
        }
    }
    hand_on_rest(&mut mixer, &mut sides);
}

/// Starts capturing. The streams live on a thread of their own (they can't move between threads everywhere).
pub fn start(source: &str, device_id: &str, on_chunk: OnChunk, on_levels: OnLevels) -> Result<AudioCapture, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(Vec<String>, bool), String>>();
    let (hand_on, asked) = std::sync::mpsc::channel();
    let (source, device_id, stop_flag) = (source.to_string(), device_id.to_string(), stop.clone());
    std::thread::Builder::new()
        .name("audio-capture".into())
        .spawn(move || {
            let host = cpal::default_host();
            let mut warnings = vec![];
            let mut streams = vec![];
            let mut sides: Vec<Side> = vec![];
            if source == "microphone" || source == "both" {
                crate::info!("audio", "opening the microphone");
                let device = if device_id.is_empty() {
                    host.default_input_device()
                } else {
                    host.input_devices().ok().and_then(|mut ds| ds.find(|d| device_name(d) == device_id)).or_else(|| {
                        warnings.push(t("The selected microphone was not found. Pick another one in Settings."));
                        host.default_input_device()
                    })
                };
                let opened = device.ok_or_else(|| "no microphone".to_string()).and_then(|d| {
                    let config = d.default_input_config().map_err(|e| e.to_string())?;
                    let inbox = Arc::new(Mutex::new(Inbox::default()));
                    let rate = config.sample_rate();
                    let s = open_input(&d, config, inbox.clone())?;
                    crate::info!("audio", "microphone: {} at {rate} Hz", device_name(&d));
                    Ok((s, inbox, rate))
                });
                match opened {
                    Ok((s, inbox, rate)) => {
                        streams.push(s);
                        sides.push((true, inbox, Resampler::new(rate)));
                    }
                    Err(e) if source == "microphone" => return ready_tx.send(Err(mic_error(&e))).unwrap_or(()),
                    Err(e) => warnings.push(mic_error(&e)),
                }
            }
            if source == "system" || source == "both" {
                crate::info!("audio", "opening system audio");
                // Loopback: an input stream opened on the output device records what the computer plays.
                let opened = host.default_output_device().ok_or_else(|| "no output device".to_string()).and_then(|d| {
                    let config = d.default_output_config().map_err(|e| e.to_string())?;
                    let inbox = Arc::new(Mutex::new(Inbox::default()));
                    let rate = config.sample_rate();
                    let s = open_input(&d, config, inbox.clone())?;
                    crate::info!("audio", "system audio: {} at {rate} Hz", device_name(&d));
                    Ok((s, inbox, rate))
                });
                match opened {
                    Ok((s, inbox, rate)) => {
                        streams.push(s);
                        sides.push((false, inbox, Resampler::new(rate)));
                    }
                    Err(e) => {
                        crate::warn!("audio", "system audio failed: {e}");
                        if source == "system" || sides.is_empty() {
                            return ready_tx.send(Err(system_hint())).unwrap_or(());
                        }
                        warnings.push(system_hint());
                    }
                }
            }
            if sides.is_empty() {
                return ready_tx.send(Err(t("No audio source could be opened"))).unwrap_or(());
            }
            let has_sys = sides.iter().any(|s| !s.0);
            let _ = ready_tx.send(Ok((warnings, has_sys)));

            mix(sides, &stop_flag, &asked, &on_chunk, &on_levels);
            drop(streams);
            crate::info!("audio", "capture stopped");
        })
        .map_err(|e| e.to_string())?;
    // The first time, macOS asks the user to allow the microphone and system audio: opening waits for that answer.
    match ready_rx.recv_timeout(Duration::from_secs(120)) {
        Ok(Ok((warnings, captures_system))) => Ok(AudioCapture { stop, hand_on, warnings, captures_system }),
        Ok(Err(e)) => Err(e),
        Err(_) => {
            stop.store(true, Ordering::SeqCst);
            Err(t("No audio source could be opened"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_48k_to_16k_and_keeps_a_tone() {
        let mut r = Resampler::new(48_000);
        let mut out = vec![];
        // 1 s of a 440 Hz tone in 10 ms blocks.
        for block in 0..100 {
            let input: Vec<f32> = (0..480).map(|i| ((block * 480 + i) as f32 * 2.0 * std::f32::consts::PI * 440.0 / 48_000.0).sin() * 0.5).collect();
            r.process(&input, &mut out);
        }
        assert!((out.len() as i64 - 16_000).abs() <= 2, "{}", out.len());
        let rms = (out.iter().map(|x| x * x).sum::<f32>() / out.len() as f32).sqrt();
        assert!(rms > 0.3 && rms < 0.37, "{rms}"); // 0.5 amplitude sine: rms 0.354, barely touched by the filter
    }

    #[test]
    fn at_the_end_the_mixer_gives_out_what_it_held_back() {
        // The other side delivers nothing, so 350 ms of speech wait for it.
        let mut m = Mixer { has_mic: true, has_sys: true, ..Default::default() };
        m.mic = (0..5600).map(|i| i as f32).collect();
        assert!(m.next_chunk().is_none());
        let mut out = vec![];
        while let Some((mic, sys)) = m.last_chunk() {
            assert_eq!((mic.len(), sys), (CHUNK_FRAMES, vec![0.0; CHUNK_FRAMES]));
            out.extend(mic);
        }
        assert_eq!(out[..5600], (0..5600).map(|i| i as f32).collect::<Vec<_>>());
        assert!(out.len() == 4 * CHUNK_FRAMES && out[5600..].iter().all(|x| *x == 0.0), "filled up with silence");
        assert!(m.last_chunk().is_none());

        // While it runs, a chunk waits for both sides, but not forever.
        m.mic = vec![0.5; CHUNK_FRAMES];
        assert!(m.next_chunk().is_none());
        m.sys = vec![0.25; CHUNK_FRAMES];
        assert_eq!(m.next_chunk(), Some((vec![0.5; CHUNK_FRAMES], vec![0.25; CHUNK_FRAMES])));
        m.mic = vec![0.5; MAX_LAG_FRAMES];
        assert_eq!(m.next_chunk(), Some((vec![0.5; CHUNK_FRAMES], vec![0.0; CHUNK_FRAMES])));
        assert!(m.next_chunk().is_none(), "only until it is less far behind");
    }

    /// A capture without devices: the test puts the microphone's sound into the inbox. The other side stays empty.
    fn capture(on_chunk: OnChunk) -> (AudioCapture, Arc<Mutex<Inbox>>) {
        let inbox = Arc::new(Mutex::new(Inbox::default()));
        let sides: Vec<Side> = vec![(true, inbox.clone(), Resampler::new(16_000)), (false, Default::default(), Resampler::new(16_000))];
        let stop = Arc::new(AtomicBool::new(false));
        let (hand_on, asked) = std::sync::mpsc::channel();
        let stops = stop.clone();
        std::thread::spawn(move || mix(sides, &stops, &asked, &on_chunk, &(Arc::new(|_, _| {}) as OnLevels)));
        (AudioCapture { stop, hand_on, warnings: vec![], captures_system: true }, inbox)
    }

    #[tokio::test]
    async fn finish_hands_on_all_that_was_said_before_it_and_stop_does_not() {
        for finish in [true, false] {
            let heard = Arc::new(Mutex::new(vec![]));
            let h = heard.clone();
            let (capture, inbox) = capture(Arc::new(move |pcm| h.lock().unwrap().extend(pcm.chunks_exact(4).map(|f| i16::from_le_bytes([f[0], f[1]])))));
            inbox.lock().unwrap().samples = vec![0.5; 3200];
            tokio::time::sleep(MIX_EVERY * 3).await;
            assert!(heard.lock().unwrap().is_empty(), "it waits for the other side");
            inbox.lock().unwrap().samples = vec![0.5; 800]; // right before the press
            if finish { capture.finish().await } else { drop(capture) }
            let at_once = heard.lock().unwrap().len();
            tokio::time::sleep(MIX_EVERY * 3).await;
            let loud = heard.lock().unwrap().iter().filter(|s| **s > 10_000).count();
            assert_eq!(heard.lock().unwrap().len(), at_once, "nothing comes later");
            assert!(if finish { (3990..=4000).contains(&loud) } else { loud == 0 }, "{loud} samples");
        }
    }

    #[tokio::test]
    async fn what_the_mixer_holds_can_go_out_while_the_capture_goes_on() {
        let heard = Arc::new(Mutex::new(vec![]));
        let h = heard.clone();
        let (capture, inbox) = capture(Arc::new(move |pcm| h.lock().unwrap().extend(pcm.chunks_exact(4).map(|f| i16::from_le_bytes([f[0], f[1]])))));
        let loud = || heard.lock().unwrap().iter().filter(|s| **s > 10_000).count();
        for n in 1..=3 {
            inbox.lock().unwrap().samples = vec![0.5; 2000];
            capture.hand_on().await;
            assert!((n * 2000 - 10..=n * 2000).contains(&loud()), "{} samples, time {n}", loud());
        }
        // And it does not hold back less for the others now.
        inbox.lock().unwrap().samples = vec![0.5; 800];
        tokio::time::sleep(MIX_EVERY * 3).await;
        assert!(loud() <= 6000);
    }

    #[tokio::test]
    async fn finish_does_not_wait_forever() {
        let (hand_on, _never) = std::sync::mpsc::channel();
        let hanging = AudioCapture { stop: Default::default(), hand_on, warnings: vec![], captures_system: false };
        let began = Instant::now();
        hanging.finish().await;
        assert!((FINISH_LIMIT..FINISH_LIMIT * 4).contains(&began.elapsed()), "{:?}", began.elapsed());
    }

    #[test]
    fn resamples_44_1k() {
        let mut r = Resampler::new(44_100);
        let mut out = vec![];
        for _ in 0..10 {
            r.process(&vec![0.25; 4410], &mut out);
        }
        assert!((out.len() as i64 - 16_000).abs() <= 3, "{}", out.len());
        assert!(out.iter().skip(10).all(|&x| (x - 0.25).abs() < 1e-4));
    }
}
