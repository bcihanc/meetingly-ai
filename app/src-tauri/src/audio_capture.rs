//! Native audio capture (in the Electron app this ran in the panel's web page). Delivers 16 kHz stereo PCM16
//! chunks, interleaved: left = microphone (you), right = system audio (them), plus input levels for the toolbar.
//!
//! "microphone": the default or chosen input device. "system": what the user hears (WASAPI loopback on Windows,
//! a CoreAudio tap on macOS 14.6+, a "Monitor of …" input on Linux). "both": one per channel.
//! Not carried over from the browser: echo cancellation, noise suppression and automatic gain on the microphone.
//!
//! Devices come and go in the middle of a meeting. One thread owns the streams: it opens a side again when its device
//! is gone or another one is the right one now, and says so while a side is missing. Another thread mixes what comes
//! in, and goes on whatever the first one waits for. A missing side is silence, so the time line stays.
//! cpal reports a device that disappears on every system, and a changed sample rate. A new default device it reports
//! only on Windows: a stream of macOS stays with its device and hears nothing more, without an error, so the default
//! devices are looked at every second. On Linux "default" is a device of the sound server, which follows by itself.

use crate::i18n::{t, tv};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::Serialize;
use std::any::Any;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

const RATE: usize = 16_000;
/// One chunk: 100 ms of stereo audio.
const CHUNK_FRAMES: usize = 1600;
const LEVEL_EVERY: Duration = Duration::from_millis(120);
/// A captured side that falls this far behind the other is padded with silence instead of holding the chunk.
const MAX_LAG_FRAMES: usize = 4 * CHUNK_FRAMES;
/// When neither side delivers anything for this long, silence takes its place.
const MAX_LAG: Duration = Duration::from_millis(400);
/// The mixing thread looks for new sound this often, so it needs little longer to hand on its last.
const MIX_EVERY: Duration = Duration::from_millis(40);
const FINISH_LIMIT: Duration = Duration::from_millis(300);

/// How the devices are watched.
#[derive(Clone, Copy)]
struct Pace {
    look: Duration,
    /// After a device that could not be opened, doubled each time up to `retry_max`. Another device is tried at once.
    retry: Duration,
    retry_max: Duration,
    /// A side that is missing for longer is told to the user. A change of the device takes about this long.
    grace: Duration,
    /// A microphone always delivers something. One that does not for this long is opened again.
    stall: Duration,
    /// Digital silence, and nothing else, for this long after a side was opened can mean that a permission is missing.
    silence: Duration,
}

const PACE: Pace = Pace {
    look: Duration::from_secs(1),
    retry: Duration::from_secs(2),
    retry_max: Duration::from_secs(10),
    grace: Duration::from_secs(3),
    stall: Duration::from_secs(10),
    silence: Duration::from_secs(30),
};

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

#[derive(Clone, Copy, PartialEq, Debug)]
enum Side {
    Microphone,
    System,
}

/// Samples from a device callback, already mono, waiting for the mixing thread.
struct Inbox {
    samples: Vec<f32>,
    /// When the device delivered last, and whether that was ever more than digital silence.
    at: Instant,
    sounded: bool,
    /// Why nothing more comes.
    lost: Option<String>,
}

impl Default for Inbox {
    fn default() -> Inbox {
        Inbox { samples: vec![], at: Instant::now(), sounded: false, lost: None }
    }
}

impl Inbox {
    fn take_in(&mut self, samples: impl Iterator<Item = f32>) {
        let before = self.samples.len();
        self.samples.extend(samples);
        self.at = Instant::now();
        self.sounded = self.sounded || self.samples[before..].iter().any(|s| *s != 0.0);
    }

    fn report(&mut self, e: &cpal::Error) {
        match e.kind() {
            // WASAPI reports an overrun as a loopback stream starts: routine. The other two leave the stream running.
            cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied | cpal::ErrorKind::DeviceChanged => crate::debug!("audio", "stream error: {e}"),
            _ => self.lost = Some(e.to_string()),
        }
    }
}

/// A stream that runs, on this device.
struct Opened {
    id: String,
    inbox: Arc<Mutex<Inbox>>,
    rate: u32,
    since: Instant,
    /// Stops when it is dropped.
    _stream: Box<dyn Any>,
}

/// Why a device cannot be listened to.
struct Refused {
    why: String,
    /// What the user can do, when it is something special.
    text: Option<String>,
}

impl From<String> for Refused {
    fn from(why: String) -> Refused {
        Refused { why, text: None }
    }
}

/// The sound devices of the computer. The tests have their own.
trait Devices {
    /// The device that this side belongs on now, and whether it only stands in for the one that the user chose.
    fn wanted(&self, side: Side) -> Option<(String, bool)>;
    /// Listens to that device.
    fn open(&self, side: Side) -> Result<Opened, Refused>;
}

struct Computer {
    host: cpal::Host,
    /// The name of a microphone, or empty for the default one.
    microphone: String,
}

impl Computer {
    fn device(&self, side: Side) -> Option<(cpal::Device, bool)> {
        match side {
            // Loopback: an input stream opened on the output device records what the computer plays.
            Side::System => self.host.default_output_device().map(|d| (d, false)),
            Side::Microphone if self.microphone.is_empty() => self.host.default_input_device().map(|d| (d, false)),
            Side::Microphone => {
                let chosen = self.host.input_devices().ok().and_then(|mut all| all.find(|d| device_name(d) == self.microphone));
                chosen.map(|d| (d, false)).or_else(|| self.host.default_input_device().map(|d| (d, true)))
            }
        }
    }
}

fn device_id(d: &cpal::Device) -> Option<String> {
    d.id().ok().map(|id| id.id().to_string())
}

impl Devices for Computer {
    fn wanted(&self, side: Side) -> Option<(String, bool)> {
        self.device(side).and_then(|(d, stands_in)| Some((device_id(&d)?, stands_in)))
    }

    fn open(&self, side: Side) -> Result<Opened, Refused> {
        let (device, _) = self.device(side).ok_or_else(|| "there is none".to_string())?;
        let name = device_name(&device);
        // cpal opens such a device as a microphone, and what the user says would be written as the other side.
        if cfg!(target_os = "macos") && side == Side::System && device.supports_input() {
            let text = tv("The sound of {device} cannot be recorded, because it is a microphone too. Choose another sound output for the computer and the call.", &[("device", name.clone())]);
            return Err(Refused { why: format!("{name} is an input too"), text: Some(text) });
        }
        let config = if side == Side::System { device.default_output_config() } else { device.default_input_config() }.map_err(|e| e.to_string())?;
        let rate = config.sample_rate();
        let id = device_id(&device).unwrap_or_default();
        let inbox = Arc::new(Mutex::new(Inbox::default()));
        let stream = open_input(&device, config, inbox.clone())?;
        crate::info!("audio", "{side:?}: {name} at {rate} Hz");
        Ok(Opened { id, inbox, rate, since: Instant::now(), _stream: Box::new(stream) })
    }
}

fn open_input(device: &cpal::Device, config: cpal::SupportedStreamConfig, inbox: Arc<Mutex<Inbox>>) -> Result<cpal::Stream, String> {
    let channels = config.channels().max(1) as usize;
    let errors = inbox.clone();
    let err = move |e: cpal::Error| errors.lock().unwrap().report(&e);
    macro_rules! build {
        ($t:ty, $conv:expr) => {{
            let inbox = inbox.clone();
            let mono = move |data: &[$t]| inbox.lock().unwrap().take_in(data.chunks(channels).map(|frame| frame.iter().map(|&s| $conv(s)).sum::<f32>() / frame.len() as f32));
            device.build_input_stream::<$t, _, _>(config.config(), move |data: &[$t], _| mono(data), err, Some(Duration::from_secs(5)))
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

/// A device that could not be opened: when to try it again, and how long to wait after that.
struct Failed {
    id: String,
    again: Instant,
    wait: Duration,
}

/// One side of the conversation, and the device on which it is heard.
struct Input {
    side: Side,
    open: Option<Opened>,
    missing_since: Option<Instant>,
    /// Why the last try failed.
    refused: Option<Refused>,
    failed: Option<Failed>,
    stands_in: bool,
}

/// Where the mixing thread hears this side from now on. None: nowhere for now.
type Change = (Side, Option<Track>);

impl Input {
    /// Opens the side for the first time.
    fn new(side: Side, devices: &dyn Devices, pace: &Pace) -> Input {
        let mut input = Input { side, open: None, missing_since: None, refused: None, failed: None, stands_in: false };
        input.look(devices, pace);
        if input.open.is_none() {
            // It is missing for sure, and not only while a device changes.
            input.missing_since = Instant::now().checked_sub(pace.grace);
        }
        input
    }

    /// Whether the open stream brings nothing more.
    fn is_lost(&self, pace: &Pace) -> bool {
        let Some(open) = &self.open else { return false };
        let inbox = open.inbox.lock().unwrap();
        if let Some(why) = &inbox.lost {
            crate::warn!("audio", "{:?} lost: {why}", self.side);
            return true;
        }
        // System audio may come in only while something plays (Windows).
        let stalled = self.side == Side::Microphone && inbox.at.elapsed() >= pace.stall;
        if stalled {
            crate::warn!("audio", "the microphone delivers nothing");
        }
        stalled
    }

    /// Looks whether the side is still on the right device, and puts it there. What the mixer has to change, if anything.
    fn look(&mut self, devices: &dyn Devices, pace: &Pace) -> Option<Change> {
        let mut changed = self.is_lost(pace);
        if changed {
            self.open = None;
        }
        let wanted = devices.wanted(self.side);
        self.stands_in = wanted.as_ref().is_some_and(|w| w.1);
        let id = wanted.map(|w| w.0).unwrap_or_default();
        let right = self.open.as_ref().is_some_and(|open| open.id == id || id.is_empty());
        let too_soon = self.failed.as_ref().is_some_and(|failed| failed.id == id && Instant::now() < failed.again);
        if !right && !too_soon {
            match devices.open(self.side) {
                Ok(open) => {
                    self.open = Some(open);
                    self.failed = None;
                    self.refused = None;
                    changed = true;
                }
                Err(refused) => {
                    if self.refused.as_ref().is_none_or(|before| before.why != refused.why) {
                        crate::warn!("audio", "{:?} cannot be opened: {}", self.side, refused.why);
                    }
                    // The old output plays nothing any more. An old microphone still hears the user.
                    if self.side == Side::System {
                        changed |= self.open.take().is_some();
                    }
                    let wait = self.failed.take().filter(|failed| failed.id == id).map_or(pace.retry, |failed| (failed.wait * 2).min(pace.retry_max));
                    self.failed = Some(Failed { id, again: Instant::now() + wait, wait });
                    self.refused = Some(refused);
                }
            }
        }
        self.missing_since = if self.open.is_some() { None } else { self.missing_since.or_else(|| Some(Instant::now())) };
        changed.then(|| (self.side, self.track()))
    }

    fn track(&self) -> Option<Track> {
        self.open.as_ref().map(|open| Track { inbox: open.inbox.clone(), resampler: Resampler::new(open.rate) })
    }

    fn is_missing(&self, pace: &Pace) -> bool {
        self.missing_since.is_some_and(|since| since.elapsed() >= pace.grace)
    }

    /// What the user should know about this side, and can do.
    fn notice(&self, pace: &Pace) -> Option<String> {
        if self.is_missing(pace) {
            return Some(self.missing_text());
        }
        if self.stands_in {
            return Some(t("The selected microphone was not found. Pick another one in Settings."));
        }
        let open = self.open.as_ref().filter(|open| self.side == Side::System && open.since.elapsed() >= pace.silence)?;
        let sounded = open.inbox.lock().unwrap().sounded;
        (!sounded).then(silent_hint)
    }

    fn missing_text(&self) -> String {
        let (why, text) = self.refused.as_ref().map_or(("", None), |r| (r.why.as_str(), r.text.clone()));
        match self.side {
            Side::Microphone => mic_error(why),
            Side::System => format!("{} {}", t("The other side is not heard."), text.unwrap_or_else(system_hint)),
        }
    }
}

fn mic_error(why: &str) -> String {
    if why.to_lowercase().contains("denied") || why.contains("0x80070005") {
        if cfg!(target_os = "macos") {
            t("Microphone access was denied. Allow Meetingly in System Settings → Privacy & Security → Microphone.")
        } else {
            t("Microphone access was denied. Allow it in Windows Settings → Privacy → Microphone.")
        }
    } else {
        t("Your microphone is not heard. Connect it again, or pick another one in Settings.")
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

/// Nobody may have spoken yet, so this only says what to look at if somebody has. Without the permission macOS hands out
/// silence, and no error. A call can also play on another device than the default one.
fn silent_hint() -> String {
    if cfg!(target_os = "macos") {
        t("No sound has come from the other side yet. If somebody is speaking, allow Meetingly in System Settings → Privacy & Security → Screen & System Audio Recording, and let the call play on the computer's default output.")
    } else {
        t("No sound has come from the other side yet. If somebody is speaking, let the call play on the computer's default output.")
    }
}

/// A device's sound on its way into the mixer.
struct Track {
    inbox: Arc<Mutex<Inbox>>,
    resampler: Resampler,
}

/// The two sides at 16 kHz, on their way into chunks. A captured side that lags far behind the other is padded with
/// silence, so that it never holds the other back.
struct Mixer {
    /// The microphone and the other side: where each comes from now, and what waits to go out.
    tracks: [Option<Track>; 2],
    waiting: [Vec<f32>; 2],
    /// When something came in last, or silence took its place.
    fed: Instant,
}

impl Mixer {
    fn new(tracks: [Option<Track>; 2]) -> Mixer {
        Mixer { tracks, waiting: Default::default(), fed: Instant::now() }
    }

    fn collect(&mut self) {
        let mut came = false;
        for (track, waiting) in self.tracks.iter_mut().zip(&mut self.waiting) {
            let Some(track) = track else { continue };
            let raw = std::mem::take(&mut track.inbox.lock().unwrap().samples);
            came |= !raw.is_empty();
            track.resampler.process(&raw, waiting);
        }
        // Time goes on when no device delivers anything: the sentence before ends then, and the next one comes later.
        let still = self.fed.elapsed();
        if !came && still < MAX_LAG {
            return;
        }
        self.fed = Instant::now();
        if !came {
            let passed = (still.as_secs_f64() * RATE as f64) as usize;
            let mic = &mut self.waiting[Side::Microphone as usize];
            mic.resize(mic.len() + passed, 0.0);
        }
    }

    /// What the device before has delivered stays.
    fn change(&mut self, (side, track): Change) {
        self.collect();
        self.tracks[side as usize] = track;
    }

    /// 100 ms of each side, once there is enough.
    fn next_chunk(&mut self) -> Option<(Vec<f32>, Vec<f32>)> {
        let ready = self.tracks.iter().zip(&self.waiting).all(|(track, waiting)| track.is_none() || waiting.len() >= CHUNK_FRAMES);
        let longest = self.waiting.iter().map(Vec::len).max().unwrap_or(0);
        if (ready && longest >= CHUNK_FRAMES) || longest >= MAX_LAG_FRAMES { self.last_chunk() } else { None }
    }

    /// The same when the capture ends and nothing more comes: whatever is left.
    fn last_chunk(&mut self) -> Option<(Vec<f32>, Vec<f32>)> {
        if self.waiting.iter().all(Vec::is_empty) {
            return None;
        }
        let take = |q: &mut Vec<f32>| -> Vec<f32> {
            let mut part: Vec<f32> = q.drain(..q.len().min(CHUNK_FRAMES)).collect();
            part.resize(CHUNK_FRAMES, 0.0);
            part
        };
        let [mic, sys] = &mut self.waiting;
        Some((take(mic), take(sys)))
    }
}

pub type OnChunk = Arc<dyn Fn(Vec<u8>) + Send + Sync>;

/// Who hears of the capture.
#[derive(Clone)]
pub struct Listeners {
    pub on_chunk: OnChunk,
    /// The input levels, None for a side that is not captured.
    pub on_levels: Arc<dyn Fn(Option<f32>, Option<f32>) + Send + Sync>,
    /// Whether the other side is captured. False when only the microphone is, or while system audio is missing.
    pub on_hears: Arc<dyn Fn(bool) + Send + Sync>,
    /// What the user should know about the sound. None when all is well again, and at the end.
    pub on_notice: Arc<dyn Fn(Option<String>) + Send + Sync>,
}

/// What was said last: whether the other side is captured, and the notice.
type Said = Option<(bool, Option<String>)>;

/// Says what the devices are like, when that changes. Silent from the end of the capture on.
struct Reports(Mutex<Option<(Listeners, Said)>>);

impl Reports {
    fn say(&self, hears: bool, notice: Option<String>) {
        let mut open = self.0.lock().unwrap();
        let Some((listeners, before)) = open.as_mut() else { return };
        let now = Some((hears, notice));
        if *before != now {
            *before = now;
            let (hears, notice) = before.clone().unwrap_or_default();
            (listeners.on_hears)(hears);
            (listeners.on_notice)(notice);
        }
    }

    fn end(&self) {
        if let Some((listeners, _)) = self.0.lock().unwrap().take() {
            (listeners.on_notice)(None);
        }
    }
}

pub struct AudioCapture {
    stop: Arc<AtomicBool>,
    /// Asks the mixer for the sound that it still holds. It drops what it got here when that is out.
    hand_on: mpsc::Sender<oneshot::Sender<()>>,
    reports: Arc<Reports>,
    /// The thread of the devices waits at the other end. It closes them when this end is gone.
    goes_on: Mutex<Option<mpsc::Sender<()>>>,
}

impl AudioCapture {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.goes_on.lock().unwrap().take();
        self.reports.end();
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

/// The capture that runs. The page starts one for each session and for each change of the source, and numbers them, so
/// that a late start or stop does nothing to a newer one. What ends a session stops only the sound of that session.
#[derive(Default)]
pub struct CurrentCapture(Mutex<Running>);

#[derive(Default)]
struct Running {
    newest: f64,
    /// With the number of its session.
    capture: Option<(u64, AudioCapture)>,
}

impl CurrentCapture {
    /// Makes room for this one. False when a newer one has begun.
    pub fn begin(&self, number: f64) -> bool {
        let mut running = self.0.lock().unwrap();
        let newer = number > running.newest;
        if newer {
            running.newest = number;
            running.capture = None;
        }
        newer
    }

    /// The devices of this one are open now.
    pub fn set(&self, number: f64, session: u64, capture: AudioCapture) {
        let mut running = self.0.lock().unwrap();
        if number == running.newest {
            running.capture = Some((session, capture));
        }
    }

    pub fn stop(&self, number: f64) {
        let mut running = self.0.lock().unwrap();
        if number == running.newest {
            running.capture = None;
        }
    }

    /// This session is over.
    pub fn session_over(&self, session: u64) {
        let mut running = self.0.lock().unwrap();
        if running.capture.as_ref().is_some_and(|(of, _)| *of <= session) {
            running.capture = None;
        }
    }

    pub fn take(&self) -> Option<AudioCapture> {
        self.0.lock().unwrap().capture.take().map(|(_, capture)| capture)
    }

    /// See `AudioCapture::hand_on`.
    pub fn hand_on(&self) -> Option<impl Future<Output = ()> + Send + 'static> {
        self.0.lock().unwrap().capture.as_ref().map(|(_, capture)| capture.hand_on())
    }
}

/// Mixes the sides until it is told to stop: resampled into their queues, and from there out in chunks. When somebody
/// asks for it, what does not fill a chunk goes out too.
fn mix(mut mixer: Mixer, stop: &AtomicBool, hand_on: &mpsc::Receiver<oneshot::Sender<()>>, changes: &mpsc::Receiver<Change>, to: &Listeners) {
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
        (to.on_chunk)(pcm);
        ((rms(&m) * 4.0).min(1.0), (rms(&s) * 4.0).min(1.0))
    };
    let hand_on_rest = |mixer: &mut Mixer| {
        let asked: Vec<_> = hand_on.try_iter().collect();
        if !asked.is_empty() {
            mixer.collect();
            while let Some(chunk) = mixer.last_chunk() {
                send(chunk);
            }
        }
    };
    while !stop.load(Ordering::SeqCst) {
        std::thread::sleep(MIX_EVERY);
        for change in changes.try_iter() {
            mixer.change(change);
        }
        hand_on_rest(&mut mixer);
        mixer.collect();
        while let Some(chunk) = mixer.next_chunk() {
            (mic_level, sys_level) = send(chunk);
        }
        if last_levels.elapsed() >= LEVEL_EVERY {
            last_levels = Instant::now();
            let [mic, sys] = &mixer.tracks;
            (to.on_levels)(mic.as_ref().map(|_| mic_level), sys.as_ref().map(|_| sys_level));
            peak = (peak.0.max(mic_level), peak.1.max(sys_level));
        }
        // The loudest level of each side every 10 s, in the debug log (diagnosing "it hears nothing").
        if last_report.elapsed() >= Duration::from_secs(10) {
            last_report = Instant::now();
            crate::debug!("audio", "peak levels: microphone {:.3}, system {:.3}", peak.0, peak.1);
            peak = (0.0, 0.0);
        }
    }
    hand_on_rest(&mut mixer);
}

/// Opens the sides. An error when none of them can be heard; one that is missing is tried again.
fn open_all(source: &str, devices: &dyn Devices, pace: &Pace) -> Result<Vec<Input>, String> {
    let sides = match source {
        "microphone" => vec![Side::Microphone],
        "system" => vec![Side::System],
        _ => vec![Side::Microphone, Side::System],
    };
    let inputs: Vec<Input> = sides.into_iter().map(|side| Input::new(side, devices, pace)).collect();
    if inputs.iter().any(|input| input.open.is_some()) {
        return Ok(inputs);
    }
    Err(inputs.iter().map(Input::missing_text).collect::<Vec<_>>().join(" "))
}

/// Keeps every side on its device until the capture ends.
fn watch(mut inputs: Vec<Input>, devices: &dyn Devices, pace: &Pace, goes_on: &mpsc::Receiver<()>, changes: &mpsc::Sender<Change>, reports: &Reports) {
    loop {
        let hears = inputs.iter().any(|input| input.side == Side::System && !input.is_missing(pace));
        let notices: Vec<String> = inputs.iter().filter_map(|input| input.notice(pace)).collect();
        reports.say(hears, (!notices.is_empty()).then(|| notices.join(" ")));
        if goes_on.recv_timeout(pace.look) != Err(mpsc::RecvTimeoutError::Timeout) {
            return;
        }
        for input in &mut inputs {
            if let Some(change) = input.look(devices, pace) {
                let _ = changes.send(change);
            }
        }
    }
}

/// Starts capturing. The streams live on a thread of their own (they can't move between threads everywhere).
pub fn start(source: &str, device_id: &str, listeners: Listeners) -> Result<AudioCapture, String> {
    let microphone = device_id.to_string();
    start_on(source, listeners, PACE, move || Computer { host: cpal::default_host(), microphone })
}

fn start_on<D: Devices>(source: &str, listeners: Listeners, pace: Pace, devices: impl FnOnce() -> D + Send + 'static) -> Result<AudioCapture, String> {
    let (ready, is_ready) = mpsc::channel();
    let (changes, changed) = mpsc::channel();
    let (goes_on, ended) = mpsc::channel();
    let reports = Arc::new(Reports(Mutex::new(Some((listeners.clone(), None)))));
    let (source, told) = (source.to_string(), reports.clone());
    std::thread::Builder::new()
        .name("audio-devices".into())
        .spawn(move || {
            let devices = devices();
            let inputs = match open_all(&source, &devices, &pace) {
                Ok(inputs) => inputs,
                Err(e) => return ready.send(Err(e)).unwrap_or(()),
            };
            let mut tracks = [None, None];
            for input in &inputs {
                tracks[input.side as usize] = input.track();
            }
            if ready.send(Ok(tracks)).is_ok() {
                watch(inputs, &devices, &pace, &ended, &changes, &told);
            }
            crate::info!("audio", "capture stopped");
        })
        .map_err(|e| e.to_string())?;
    // The first time, macOS asks the user to allow the microphone and system audio: opening waits for that answer.
    let tracks = is_ready.recv_timeout(Duration::from_secs(120)).unwrap_or_else(|_| Err(t("No audio source could be opened")))?;
    let stop = Arc::new(AtomicBool::new(false));
    let (hand_on, asked) = mpsc::channel();
    let stops = stop.clone();
    std::thread::Builder::new()
        .name("audio-mixer".into())
        .spawn(move || mix(Mixer::new(tracks), &stops, &asked, &changed, &listeners))
        .map_err(|e| e.to_string())?;
    Ok(AudioCapture { stop, hand_on, reports, goes_on: Mutex::new(Some(goes_on)) })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::session::tests::until;
    use std::collections::HashMap;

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

    fn track() -> Track {
        Track { inbox: Default::default(), resampler: Resampler::new(16_000) }
    }

    #[test]
    fn at_the_end_the_mixer_gives_out_what_it_held_back() {
        // The other side delivers nothing, so 350 ms of speech wait for it.
        let mut m = Mixer::new([Some(track()), Some(track())]);
        m.waiting[0] = (0..5600).map(|i| i as f32).collect();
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
        m.waiting[0] = vec![0.5; CHUNK_FRAMES];
        assert!(m.next_chunk().is_none());
        m.waiting[1] = vec![0.25; CHUNK_FRAMES];
        assert_eq!(m.next_chunk(), Some((vec![0.5; CHUNK_FRAMES], vec![0.25; CHUNK_FRAMES])));
        m.waiting[0] = vec![0.5; MAX_LAG_FRAMES];
        assert_eq!(m.next_chunk(), Some((vec![0.5; CHUNK_FRAMES], vec![0.0; CHUNK_FRAMES])));
        assert!(m.next_chunk().is_none(), "only until it is less far behind");
    }

    #[test]
    fn a_side_without_a_device_holds_nothing_back_and_loses_nothing() {
        let (mic, sys) = (track(), track());
        let (you, them) = (mic.inbox.clone(), sys.inbox.clone());
        let mut m = Mixer::new([Some(mic), Some(sys)]);
        you.lock().unwrap().samples = vec![0.5; 2 * CHUNK_FRAMES + 1];
        them.lock().unwrap().samples = vec![0.25; 401]; // right before its device went away
        m.change((Side::System, None));
        let (mine, theirs) = m.next_chunk().expect("the microphone does not wait");
        assert_eq!((mine, theirs[..400].to_vec(), theirs[400..].to_vec()), (vec![0.5; CHUNK_FRAMES], vec![0.25; 400], vec![0.0; 1200]));
        assert!(m.next_chunk().is_some() && m.next_chunk().is_none());
    }

    #[test]
    fn time_goes_on_when_nothing_is_heard_at_all() {
        let mut m = Mixer::new([None, None]);
        m.collect();
        assert!(m.next_chunk().is_none(), "a short gap is none");
        m.fed = Instant::now().checked_sub(Duration::from_secs(2)).unwrap();
        m.collect();
        let mut frames = 0;
        while let Some((mic, sys)) = m.last_chunk() {
            assert!(mic.iter().chain(&sys).all(|x| *x == 0.0));
            frames += mic.len();
        }
        assert!((32_000..36_000).contains(&frames), "2 s of silence, not {frames} samples");
    }

    /// The sound devices of a made-up computer. A device that plays or hears something delivers it to every stream that
    /// is open on it.
    #[derive(Default)]
    struct Desk {
        /// Which there are, and whether they can be opened.
        devices: HashMap<&'static str, bool>,
        input: &'static str,
        output: &'static str,
        streams: Vec<(&'static str, Arc<Mutex<Inbox>>)>,
        /// How often each was tried.
        tries: HashMap<&'static str, usize>,
    }

    #[derive(Clone, Default)]
    struct FakeDevices {
        desk: Arc<Mutex<Desk>>,
        chosen: &'static str,
    }

    /// Takes its stream away when the capture lets go of it.
    struct FakeStream(Arc<Mutex<Desk>>, Arc<Mutex<Inbox>>);

    impl Drop for FakeStream {
        fn drop(&mut self) {
            self.0.lock().unwrap().streams.retain(|(_, inbox)| !Arc::ptr_eq(inbox, &self.1));
        }
    }

    impl Devices for FakeDevices {
        fn wanted(&self, side: Side) -> Option<(String, bool)> {
            let desk = self.desk.lock().unwrap();
            let there = |id: &'static str| desk.devices.contains_key(id).then_some(id);
            let (id, stands_in) = match side {
                Side::System => (there(desk.output)?, false),
                Side::Microphone => there(self.chosen).map(|id| (id, false)).or_else(|| Some((there(desk.input)?, !self.chosen.is_empty())))?,
            };
            Some((id.into(), stands_in))
        }

        fn open(&self, side: Side) -> Result<Opened, Refused> {
            let id = self.wanted(side).ok_or_else(|| "there is none".to_string())?.0;
            let mut desk = self.desk.lock().unwrap();
            let (id, works) = desk.devices.iter().find(|(name, _)| **name == id).map(|(name, works)| (*name, *works)).unwrap();
            *desk.tries.entry(id).or_default() += 1;
            if !works {
                return Err("it does not work".to_string().into());
            }
            let inbox = Arc::new(Mutex::new(Inbox::default()));
            desk.streams.push((id, inbox.clone()));
            Ok(Opened { id: id.into(), inbox: inbox.clone(), rate: 16_000, since: Instant::now(), _stream: Box::new(FakeStream(self.desk.clone(), inbox)) })
        }
    }

    const QUICK: Pace = Pace {
        look: Duration::from_millis(10),
        retry: Duration::from_millis(20),
        retry_max: Duration::from_millis(40),
        grace: Duration::from_millis(100),
        stall: Duration::from_secs(60),
        silence: Duration::from_secs(60),
    };

    /// A capture on that desk, and what it says.
    struct Try {
        devices: FakeDevices,
        capture: Option<AudioCapture>,
        heard: Arc<Mutex<Vec<(i16, i16)>>>,
        hears: Arc<Mutex<Vec<bool>>>,
        notices: Arc<Mutex<Vec<Option<String>>>>,
    }

    fn listen(source: &str, chosen: &'static str, pace: Pace, there: &[&'static str]) -> Result<Try, String> {
        let devices = FakeDevices { desk: Default::default(), chosen };
        *devices.desk.lock().unwrap() = Desk { devices: there.iter().map(|id| (*id, true)).collect(), input: "built-in", output: "speakers", ..Default::default() };
        listen_on(source, pace, devices)
    }

    fn listen_on(source: &str, pace: Pace, devices: FakeDevices) -> Result<Try, String> {
        let (heard, hears, notices) = (Arc::new(Mutex::new(vec![])), Arc::new(Mutex::new(vec![])), Arc::new(Mutex::new(vec![])));
        let (h, e, n) = (heard.clone(), hears.clone(), notices.clone());
        let listeners = Listeners {
            on_chunk: Arc::new(move |pcm| h.lock().unwrap().extend(pcm.chunks_exact(4).map(|f| (i16::from_le_bytes([f[0], f[1]]), i16::from_le_bytes([f[2], f[3]]))))),
            on_levels: Arc::new(|_, _| {}),
            on_hears: Arc::new(move |hears| e.lock().unwrap().push(hears)),
            on_notice: Arc::new(move |notice| n.lock().unwrap().push(notice)),
        };
        let on = devices.clone();
        let capture = start_on(source, listeners, pace, move || on)?;
        Ok(Try { devices, capture: Some(capture), heard, hears, notices })
    }

    impl Try {
        fn desk(&self, change: impl FnOnce(&mut Desk)) {
            change(&mut self.devices.desk.lock().unwrap());
        }

        /// 100 ms of sound at this device. Nobody hears it when no stream is open there.
        fn sound(&self, at: &str, loudness: f32) {
            for (id, inbox) in &self.devices.desk.lock().unwrap().streams {
                if *id == at {
                    inbox.lock().unwrap().take_in(std::iter::repeat_n(loudness, CHUNK_FRAMES));
                }
            }
        }

        /// The device goes away while it is in use, as cpal reports it.
        fn unplug(&self, id: &'static str) {
            self.desk(|desk| {
                desk.devices.remove(id);
                for (at, inbox) in &desk.streams {
                    if *at == id {
                        inbox.lock().unwrap().report(&cpal::Error::with_message(cpal::ErrorKind::DeviceNotAvailable, "Device disconnected"));
                    }
                }
            });
        }

        fn open(&self) -> Vec<&'static str> {
            let mut open: Vec<_> = self.devices.desk.lock().unwrap().streams.iter().map(|(id, _)| *id).collect();
            open.sort_unstable();
            open
        }

        async fn is_on(&self, devices: &[&'static str]) {
            until(&format!("{devices:?}"), || self.open() == devices).await;
        }

        /// Samples of each side at about this loudness.
        fn count(&self, loudness: f32) -> (usize, usize) {
            let near = |s: i16| (f32::from(s) / 32767.0 - loudness).abs() < 0.01;
            let heard = self.heard.lock().unwrap();
            (heard.iter().filter(|f| near(f.0)).count(), heard.iter().filter(|f| near(f.1)).count())
        }

        fn notice(&self) -> Option<String> {
            self.notices.lock().unwrap().last().cloned().flatten()
        }

        async fn says(&self, words: &str) {
            until(words, || self.notice().is_some_and(|n| n.contains(words))).await;
        }
    }

    const ALL: [&str; 5] = ["built-in", "speakers", "airpods", "airpods-mic", "headset"];

    #[tokio::test]
    async fn another_output_or_input_in_the_middle_of_a_meeting_is_followed() {
        let t = listen("both", "", QUICK, &ALL).unwrap();
        t.is_on(&["built-in", "speakers"]).await;
        t.sound("built-in", 0.1);
        t.sound("speakers", 0.2);
        // The user connects a headset: macOS moves the sound there, and says nothing to the old streams.
        t.desk(|desk| (desk.input, desk.output) = ("airpods-mic", "airpods"));
        t.is_on(&["airpods", "airpods-mic"]).await;
        t.sound("airpods-mic", 0.3);
        t.sound("airpods", 0.4);
        t.sound("speakers", 0.9);
        until("both sides, before and after", || [t.count(0.1).0, t.count(0.2).1, t.count(0.3).0, t.count(0.4).1].iter().all(|n| *n >= CHUNK_FRAMES - 2)).await;
        assert_eq!(t.count(0.9), (0, 0));
        assert!(t.notices.lock().unwrap().iter().all(Option::is_none) && t.hears.lock().unwrap().iter().all(|hears| *hears), "a change is no reason to alarm anybody");
    }

    #[tokio::test]
    async fn a_device_that_goes_away_is_replaced_and_one_that_comes_back_is_used_again() {
        let t = listen("both", "headset", QUICK, &ALL).unwrap();
        t.is_on(&["headset", "speakers"]).await;
        t.unplug("headset");
        t.is_on(&["built-in", "speakers"]).await;
        t.says("The selected microphone was not found").await;
        t.sound("built-in", 0.3);
        until("the user", || t.count(0.3).0 >= CHUNK_FRAMES - 2).await;

        t.desk(|desk| { desk.devices.insert("headset", true); });
        t.is_on(&["headset", "speakers"]).await;
        until("no more notice", || t.notice().is_none()).await;
        t.sound("headset", 0.4);
        until("the user", || t.count(0.4).0 >= CHUNK_FRAMES - 2).await;
        assert!(t.hears.lock().unwrap().iter().all(|hears| *hears), "the other side was there all the time");
    }

    #[tokio::test]
    async fn while_a_side_is_missing_the_user_is_told_and_the_other_one_goes_on() {
        let t = listen("both", "", QUICK, &ALL).unwrap();
        t.is_on(&["built-in", "speakers"]).await;
        // A changed sample rate ends the stream too, and here the device does not come up again at once.
        t.desk(|desk| {
            desk.devices.insert("speakers", false);
            let inbox = desk.streams.iter().find(|(id, _)| *id == "speakers").unwrap().1.clone();
            inbox.lock().unwrap().report(&cpal::Error::new(cpal::ErrorKind::StreamInvalidated));
        });
        t.says("The other side is not heard").await;
        assert_eq!((t.hears.lock().unwrap().last(), t.open()), (Some(&false), vec!["built-in"]), "the user's own words can be answered now");
        t.sound("built-in", 0.3);
        until("the user", || t.count(0.3).0 >= CHUNK_FRAMES - 2).await;

        let tries = t.devices.desk.lock().unwrap().tries["speakers"];
        until("another try", || t.devices.desk.lock().unwrap().tries["speakers"] > tries + 1).await;
        t.desk(|desk| { desk.devices.insert("speakers", true); });
        t.is_on(&["built-in", "speakers"]).await;
        until("all well", || t.notice().is_none() && t.hears.lock().unwrap().last() == Some(&true)).await;

        // Without any microphone. The other side is still heard.
        t.desk(|desk| { desk.devices.remove("airpods-mic"); });
        t.unplug("built-in");
        t.says("Your microphone is not heard").await;
        t.sound("speakers", 0.4);
        until("the other side", || t.count(0.4).1 >= CHUNK_FRAMES - 2).await;
    }

    #[tokio::test]
    async fn a_meeting_begins_without_a_side_that_can_come_later() {
        let devices = FakeDevices::default();
        *devices.desk.lock().unwrap() = Desk { devices: [("built-in", true), ("speakers", false)].into(), input: "built-in", output: "speakers", ..Default::default() };
        assert!(listen_on("system", QUICK, devices.clone()).err().unwrap().starts_with("The other side is not heard."), "nothing at all can be heard");
        let t = listen_on("both", QUICK, devices).unwrap();
        t.says("The other side is not heard").await;
        assert_eq!(*t.hears.lock().unwrap(), [false], "said at once");
        t.desk(|desk| { desk.devices.insert("speakers", true); });
        t.is_on(&["built-in", "speakers"]).await;
        until("all well", || t.notice().is_none() && *t.hears.lock().unwrap() == [false, true]).await;
    }

    #[tokio::test]
    async fn a_microphone_that_delivers_nothing_is_opened_again() {
        let t = listen("both", "", Pace { stall: Duration::from_millis(50), ..QUICK }, &ALL).unwrap();
        until("a second try", || t.devices.desk.lock().unwrap().tries["built-in"] >= 2).await;
        assert_eq!(t.devices.desk.lock().unwrap().tries["speakers"], 1, "the other side may just be quiet");
    }

    #[tokio::test]
    async fn digital_silence_from_the_other_side_gets_a_hint_and_quiet_does_not() {
        for (loudness, hint) in [(0.0, true), (0.0001, false)] {
            let t = listen("both", "", Pace { silence: Duration::from_millis(150), ..QUICK }, &ALL).unwrap();
            t.sound("speakers", loudness);
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(t.notice(), None, "not at once");
            if hint {
                t.says("No sound has come from the other side yet").await;
                assert!(t.hears.lock().unwrap().iter().all(|hears| *hears), "it is there");
                t.sound("speakers", 0.2);
                until("no more hint", || t.notice().is_none()).await;
            } else {
                tokio::time::sleep(Duration::from_millis(300)).await;
                assert_eq!(t.notice(), None);
            }
        }
    }

    #[tokio::test]
    async fn the_end_of_the_capture_frees_the_devices_and_takes_the_notice_away() {
        let mut t = listen("both", "headset", QUICK, &["built-in", "speakers"]).unwrap();
        t.says("The selected microphone was not found").await;
        t.capture.take().unwrap().stop();
        assert_eq!(t.notices.lock().unwrap().last(), Some(&None));
        t.is_on(&[]).await;
        t.unplug("built-in");
        let said = t.notices.lock().unwrap().len();
        tokio::time::sleep(QUICK.grace * 2).await;
        assert_eq!(t.notices.lock().unwrap().len(), said, "it is silent now");
    }

    /// A capture whose devices do not change: the test puts the microphone's sound into the inbox. The other side stays
    /// empty.
    fn capture(on_chunk: OnChunk) -> (AudioCapture, Arc<Mutex<Inbox>>) {
        let (mic, sys) = (track(), track());
        let inbox = mic.inbox.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let (hand_on, asked) = mpsc::channel();
        let stops = stop.clone();
        let to = Listeners { on_chunk, on_levels: Arc::new(|_, _| {}), on_hears: Arc::new(|_| {}), on_notice: Arc::new(|_| {}) };
        let (_, changes) = mpsc::channel();
        std::thread::spawn(move || mix(Mixer::new([Some(mic), Some(sys)]), &stops, &asked, &changes, &to));
        (AudioCapture { stop, hand_on, reports: Arc::new(Reports(Mutex::new(None))), goes_on: Mutex::new(None) }, inbox)
    }

    /// A capture without devices, and whether it still runs.
    pub(crate) fn idle_capture() -> (AudioCapture, impl Fn() -> bool) {
        let (capture, _) = capture(Arc::new(|_| {}));
        let stop = capture.stop.clone();
        (capture, move || !stop.load(Ordering::SeqCst))
    }

    #[tokio::test]
    async fn only_the_newest_capture_counts_and_a_session_ends_only_its_own() {
        let current = CurrentCapture::default();
        let open = |number: f64, session: u64| {
            let (capture, runs) = idle_capture();
            current.set(number, session, capture);
            runs
        };
        assert!(current.begin(1.0));
        let first = open(1.0, 1);
        current.session_over(0);
        assert!(first(), "that session was over before this one began");

        // The next session has its own. Everything about the first comes late now.
        assert!(current.begin(2.0) && !first());
        let second = open(2.0, 2);
        assert!(!current.begin(1.0), "a start that was overtaken");
        assert!(!open(1.0, 1)(), "devices that opened too late are closed again");
        current.stop(1.0);
        current.session_over(1);
        assert!(second() && current.hand_on().is_some());
        current.session_over(2);
        assert!(!second() && current.take().is_none());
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
        let (hand_on, _never) = mpsc::channel();
        let hanging = AudioCapture { stop: Default::default(), hand_on, reports: Arc::new(Reports(Mutex::new(None))), goes_on: Mutex::new(None) };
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
