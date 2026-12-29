//! Native audio capture (in the Electron app this ran in the panel's web page). Delivers 16 kHz stereo PCM16
//! chunks, interleaved: left = microphone (you), right = system audio (them), plus input levels for the toolbar.
//!
//! "microphone": the default or chosen input device. "system": what the user hears (WASAPI loopback on Windows,
//! a CoreAudio tap on macOS 14.6+, see system_tap.rs, nothing on Linux). "both": one per channel. On Linux the other side
//! is heard through a "Monitor of …" device that is chosen as the microphone.
//! On a Mac with an Apple chip, what the microphone hears of the other side is taken out while both are captured (echo.rs).
//! Not carried over from the browser: noise suppression and automatic gain on the microphone, and elsewhere the echo too.
//!
//! Devices come and go in the middle of a meeting. One thread owns the streams: it opens a side again when its device
//! is gone or another one is the right one now, and says so while a side is missing. Another thread mixes what comes
//! in, and goes on whatever the first one waits for. A missing side is silence, so the time line stays.
//! cpal reports a device that disappears on every system, and a changed sample rate. A new default device it reports
//! only on Windows: a stream of macOS stays with its device and hears nothing more, without an error, so the default
//! devices are looked at every second. The tap of a Mac hears every output, but a new output can bring another rate. On
//! Linux "default" is a device of the sound server, which follows by itself.

use crate::echo::{EchoRemover, HELD_BACK};
use crate::i18n::t;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::Serialize;
use std::collections::HashSet;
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
/// Where the microphone belongs, behind the other side: 100 ms.
const APART_FRAMES: usize = CHUNK_FRAMES;
/// A side is out of its place when it has brought so much sound without being in it once. Less is only late.
const OUT_OF_PLACE_FRAMES: usize = RATE;
/// Nobody speaks on a side while no sample is louder.
const QUIET: f32 = 0.01;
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
    /// The same for a device that has just been opened, and nothing was wrong before. Bluetooth headphones need a while
    /// for their microphone.
    first: Duration,
    /// A microphone and a tap always deliver something. One that does not for this long is opened again.
    stall: Duration,
    /// A tap without any sound is opened again after `stall`, then after twice that, and so on up to this.
    again_max: Duration,
    /// The rate at which a tap delivers is counted over this time.
    count: Duration,
    /// Digital silence, and nothing else, for this long after a side was opened can mean that a permission is missing.
    silence: Duration,
}

const PACE: Pace = Pace {
    look: Duration::from_secs(1),
    retry: Duration::from_secs(2),
    retry_max: Duration::from_secs(10),
    grace: Duration::from_secs(3),
    first: Duration::from_secs(5),
    stall: Duration::from_secs(10),
    again_max: Duration::from_secs(300),
    count: Duration::from_secs(4),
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

/// The log's line about a device that is open now. It says what kind of device it is and never its name, because that
/// can hold a person's ("Ayşe’s AirPods"). `which`: how it was picked. `connection`: from the system, where cpal does not
/// know it.
fn log_opened(side: Side, which: &str, device: Option<&cpal::DeviceDescription>, connection: Option<&str>, rate: u32, channels: u16) {
    let kind = device.map(|d| d.device_type()).filter(|kind| *kind != cpal::DeviceType::Unknown).map(|kind| kind.to_string());
    let wire = device.map(|d| d.interface_type()).filter(|wire| *wire != cpal::InterfaceType::Unknown).map(|wire| wire.to_string());
    let both = device.is_some_and(|d| d.direction() == cpal::DeviceDirection::Duplex).then(|| "it plays and records".to_string());
    let known: String = [kind, connection.map(String::from).or(wire), both].into_iter().flatten().map(|fact| format!("{fact}, ")).collect();
    crate::info!("audio", "{side:?}: {which}, {known}{rate} Hz, channels: {channels}");
}

/// How a device is connected, by its id. cpal does not say it on a Mac.
fn connection(id: &str) -> Option<&'static str> {
    #[cfg(target_os = "macos")]
    return crate::system_tap::connection(id);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = id;
        None
    }
}

fn is_monitor(label: &str) -> bool {
    let l = label.to_lowercase();
    ["monitor of", "blackhole", "loopback", "stereo mix", "what u hear"].iter().any(|k| l.contains(k))
}

/// While a Mac hears the other side, the device that it reads for that is among those that this process sees.
fn is_own_tap(d: &cpal::Device) -> bool {
    #[cfg(target_os = "macos")]
    return device_id(d).is_some_and(|id| id.starts_with(crate::system_tap::UID));
    #[cfg(not(target_os = "macos"))]
    {
        let _ = d;
        false
    }
}

/// Input devices (the device name is its id: stable across runs).
pub fn list_inputs() -> Vec<InputDevice> {
    let host = cpal::default_host();
    host.input_devices()
        .map(|ds| {
            ds.filter(|d| !is_own_tap(d)).map(|d| {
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
    /// Since when samples are counted, and how many have come after that.
    counted: Option<(Instant, usize)>,
    /// Why nothing more comes.
    lost: Option<String>,
}

impl Default for Inbox {
    fn default() -> Inbox {
        Inbox { samples: vec![], at: Instant::now(), sounded: false, counted: None, lost: None }
    }
}

impl Inbox {
    fn take_in(&mut self, samples: impl Iterator<Item = f32>) {
        let before = self.samples.len();
        self.samples.extend(samples);
        self.at = Instant::now();
        self.counted = Some(self.counted.map_or((self.at, 0), |(since, n)| (since, n + self.samples.len() - before)));
        self.sounded = self.sounded || self.samples[before..].iter().any(|s| *s != 0.0);
    }

    fn report(&mut self, e: &cpal::Error) {
        match e.kind() {
            // WASAPI reports an overrun as a loopback stream starts: routine. The other two leave the stream running.
            cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied | cpal::ErrorKind::DeviceChanged => crate::debug!("audio", "stream error: {e}"),
            _ => self.lost = Some(e.to_string()),
        }
    }

    /// The usual rate that is nearest to what has come in this time, once it is over. The next count begins then.
    fn delivered_rate(&mut self, time: Duration) -> Option<u32> {
        let (since, n) = self.counted.filter(|(since, _)| self.at - *since >= time)?;
        self.counted = Some((self.at, 0));
        let rate = n as f64 / (self.at - since).as_secs_f64();
        [8_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 88_200, 96_000, 176_400, 192_000].into_iter().find(|usual| (rate / f64::from(*usual) - 1.0).abs() < 0.03)
    }
}

/// A stream that runs, on this device.
struct Opened {
    id: String,
    inbox: Arc<Mutex<Inbox>>,
    rate: u32,
    /// The rate that it named itself, when it was asked last.
    named: u32,
    /// It delivers all the time, also silence, and may name a rate that it does not have (a Mac's tap).
    steady: bool,
    /// Another rate that was counted once. A gap in the sound can look like that, so it takes two counts.
    suspected: Option<u32>,
    /// Stops when it is dropped.
    stream: Box<dyn Stream>,
}

/// What a device is listened to with.
trait Stream {
    /// Whether it has ended without a report.
    fn is_gone(&self) -> bool {
        false
    }
    /// The rate that it names now, when that can change without a report.
    fn rate(&self) -> Option<u32> {
        None
    }
}

impl Stream for cpal::Stream {}

#[cfg(target_os = "macos")]
impl Stream for crate::system_tap::SystemTap {
    fn is_gone(&self) -> bool {
        !self.is_alive()
    }
    fn rate(&self) -> Option<u32> {
        crate::system_tap::SystemTap::rate(self)
    }
}

/// The sound devices of the computer. The tests have their own.
trait Devices {
    /// The device that this side belongs on now, and whether it only stands in for the one that the user chose.
    fn wanted(&self, side: Side) -> Option<(String, bool)>;
    /// Listens to that device.
    fn open(&self, side: Side) -> Result<Opened, String>;
}

struct Computer {
    host: cpal::Host,
    /// The name of a microphone, or empty for the default one.
    microphone: String,
    loopback: bool,
}

/// Whether the sound of the computer can be captured as such. On Linux cpal knows one default device for both directions,
/// and what it hands out is the default microphone: the user's own words would be the other side's.
const LOOPBACK: bool = cfg!(any(windows, target_os = "macos"));

/// What is captured of the chosen source. A "Monitor of …" device as the microphone is the other side itself, so where
/// there is no loopback nothing is missing then.
fn source_with<'a>(source: &'a str, microphone: &str, loopback: bool) -> &'a str {
    if !loopback && source == "both" && is_monitor(microphone) { "microphone" } else { source }
}

impl Computer {
    /// The device that cpal opens for this side. On a Mac never for the other side.
    fn device(&self, side: Side) -> Option<(cpal::Device, bool)> {
        match side {
            Side::System if !self.loopback => None,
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

/// Why nothing can be opened after macOS has asked about system audio in vain.
const UNANSWERED: &str = "the question about system audio was not answered";

fn is_unanswered() -> bool {
    #[cfg(target_os = "macos")]
    return crate::system_tap::is_unanswered();
    #[cfg(not(target_os = "macos"))]
    false
}

impl Devices for Computer {
    fn wanted(&self, side: Side) -> Option<(String, bool)> {
        #[cfg(target_os = "macos")]
        if side == Side::System && self.loopback {
            return crate::system_tap::output().map(|id| (id, false));
        }
        self.device(side).and_then(|(d, stands_in)| Some((device_id(&d)?, stands_in)))
    }

    fn open(&self, side: Side) -> Result<Opened, String> {
        self.open_side(side).map_err(|why| if is_unanswered() { UNANSWERED.into() } else { why })
    }
}

impl Computer {
    fn open_side(&self, side: Side) -> Result<Opened, String> {
        #[cfg(target_os = "macos")]
        if side == Side::System && self.loopback {
            return open_tap();
        }
        let (device, stands_in) = self.device(side).ok_or("there is none")?;
        let config = if side == Side::System { device.default_output_config() } else { device.default_input_config() }.map_err(|e| e.to_string())?;
        let (rate, channels) = (config.sample_rate(), config.channels());
        let id = device_id(&device).unwrap_or_default();
        let inbox = Arc::new(Mutex::new(Inbox::default()));
        let stream = open_input(&device, config, inbox.clone())?;
        let which = match side {
            Side::System => "default output",
            Side::Microphone if self.microphone.is_empty() => "default input",
            Side::Microphone if stands_in => "default input in place of the chosen one",
            Side::Microphone => "chosen input",
        };
        log_opened(side, which, device.description().ok().as_ref(), connection(&id), rate, channels);
        Ok(Opened { id, inbox, rate, named: rate, steady: false, suspected: None, stream: Box::new(stream) })
    }
}

#[cfg(target_os = "macos")]
fn open_tap() -> Result<Opened, String> {
    let id = crate::system_tap::output().ok_or("there is no output")?;
    let mut tap = crate::system_tap::SystemTap::make()?;
    let rate = tap.rate().ok_or("the tap has no rate")?;
    let inbox = Arc::new(Mutex::new(Inbox::default()));
    let sound = inbox.clone();
    tap.listen(Box::new(move |samples, channels| {
        // On Core Audio's thread nothing may panic.
        if let Ok(mut inbox) = sound.lock() {
            inbox.take_in(mono(samples, channels));
        }
    }))?;
    crate::info!("audio", "System: a tap at {rate} Hz, default output: {}", crate::system_tap::output_connection().unwrap_or("unknown"));
    Ok(Opened { id, inbox, rate, named: rate, steady: true, suspected: None, stream: Box::new(tap) })
}

/// The channels of each frame averaged.
fn mono(samples: &[f32], channels: usize) -> impl Iterator<Item = f32> + '_ {
    samples.chunks(channels).map(|frame| frame.iter().sum::<f32>() / frame.len() as f32)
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

/// What has been heard in a session: "" for the other side, and each microphone by its id. It outlasts a pause and a
/// change of the device, because nobody needs a hint about a side that was heard before.
pub type Heard = Arc<Mutex<HashSet<String>>>;

/// One side of the conversation, and the device on which it is heard.
struct Input {
    side: Side,
    open: Option<Opened>,
    /// Since when nothing works here. An open stream that has never delivered does not count as working.
    missing_since: Option<Instant>,
    /// Why the last try failed.
    refused: Option<String>,
    failed: Option<Failed>,
    stands_in: bool,
    /// The right device at the last look. A headset that connects can jump there and back.
    seen: String,
    /// Since when this one has been listened to, as `Heard` names it. Opening it again does not start that anew.
    listening: Option<(String, Instant)>,
    heard: Heard,
    /// When a tap without any sound is opened again, and how long that waited.
    again: Option<(Instant, Duration)>,
    /// After a loss: how many looks the new stream has lasted. None once it has proved itself.
    after_loss: Option<u32>,
    /// What the log says is the matter with it.
    logged: Option<Trouble>,
}

/// What the user should know, with the most urgent first. The toolbar has room for one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Trouble {
    MicrophoneMissing,
    OtherSideMissing,
    MicrophoneSilent,
    OtherSideSilent,
    // From the first moment on, so it has been read when another line comes.
    StandsIn,
}

/// Where the mixing thread hears this side from now on. None: nowhere for now.
type Change = (Side, Option<Track>);

impl Input {
    /// Opens the side for the first time.
    fn new(side: Side, devices: &dyn Devices, pace: &Pace, heard: Heard) -> Input {
        let mut input = Input { side, open: None, missing_since: None, refused: None, failed: None, stands_in: false, seen: String::new(), listening: None, heard, again: None, after_loss: None, logged: None };
        input.look(devices, pace);
        if input.open.is_none() {
            // It is missing for sure, and not only while a device changes.
            input.missing_since = Instant::now().checked_sub(pace.grace);
        }
        input
    }

    /// Whether this stream hands out something all the time. The loopback of Windows does while something plays.
    fn always_delivers(&self, open: &Opened) -> bool {
        self.side == Side::Microphone || open.steady
    }

    /// Whether the open stream has shown that it works. One piece of sound is not enough for one that takes the place of a
    /// lost one: it can be lost at once as well, each time after its first piece.
    fn works(&self, pace: &Pace) -> bool {
        let Some(open) = self.open.as_ref().filter(|_| self.after_loss.is_none()) else { return false };
        let inbox = open.inbox.lock().unwrap();
        inbox.counted.is_some() || (!self.always_delivers(open) && inbox.lost.is_none() && inbox.at.elapsed() >= pace.grace)
    }

    /// Whether the open stream brings nothing more.
    fn is_lost(&self, pace: &Pace) -> bool {
        let Some(open) = &self.open else { return false };
        let gone = open.stream.is_gone();
        let inbox = open.inbox.lock().unwrap();
        if gone || inbox.lost.is_some() {
            crate::warn!("audio", "{:?} lost: {}", self.side, inbox.lost.as_deref().unwrap_or("its device is gone"));
            return true;
        }
        let stalled = self.always_delivers(open) && inbox.at.elapsed() >= pace.stall;
        if stalled {
            crate::warn!("audio", "{:?} delivers nothing", self.side);
        }
        stalled
    }

    /// Looks whether the side is still on the right device, and puts it there. What the mixer has to change, if anything.
    fn look(&mut self, devices: &dyn Devices, pace: &Pace) -> Option<Change> {
        self.note_heard();
        let mut changed = self.is_lost(pace);
        if changed {
            self.open = None;
            self.after_loss = Some(0);
        } else if self.open.is_some() {
            self.after_loss = self.after_loss.map(|looks| looks + 1).filter(|looks| *looks < 2);
        }
        let wanted = devices.wanted(self.side);
        self.stands_in = wanted.as_ref().is_some_and(|w| w.1);
        let id = wanted.map(|w| w.0).unwrap_or_default();
        let right = self.open.as_ref().is_some_and(|open| open.id == id || id.is_empty()) && !self.is_worth_another_try(pace);
        let unsettled = self.open.is_some() && self.seen != id;
        let too_soon = self.failed.as_ref().is_some_and(|failed| failed.id == id && Instant::now() < failed.again);
        self.seen = id.clone();
        if !right && !unsettled && !too_soon {
            match devices.open(self.side) {
                Ok(open) => {
                    let name = if self.side == Side::System { String::new() } else { open.id.clone() };
                    if self.listening.as_ref().is_none_or(|(before, _)| *before != name) {
                        self.listening = Some((name, Instant::now()));
                    }
                    self.open = Some(open);
                    self.failed = None;
                    self.refused = None;
                    changed = true;
                }
                Err(refused) => {
                    if self.refused.as_ref() != Some(&refused) {
                        crate::warn!("audio", "{:?} cannot be opened: {refused}", self.side);
                    }
                    // The old output plays nothing any more. An old microphone still hears the user, and an old tap
                    // hears every output.
                    if self.side == Side::System && !self.open.as_ref().is_some_and(|open| open.steady) {
                        changed |= self.open.take().is_some();
                    }
                    let wait = self.failed.take().filter(|failed| failed.id == id).map_or(pace.retry, |failed| (failed.wait * 2).min(pace.retry_max));
                    self.failed = Some(Failed { id, again: Instant::now() + wait, wait });
                    self.refused = Some(refused);
                }
            }
        }
        changed |= self.has_another_rate(pace);
        self.missing_since = if self.works(pace) { None } else { self.missing_since.or_else(|| Some(Instant::now())) };
        changed.then(|| (self.side, self.track()))
    }

    /// A tap without the permission delivers silence, and nobody tells when the user gives it. A new one is made before the
    /// old one goes. It may also be a quiet meeting in one room, so the tries get rare.
    fn is_worth_another_try(&mut self, pace: &Pace) -> bool {
        if !self.open.as_ref().is_some_and(|open| open.steady) || !self.is_silent(pace) {
            self.again = None;
            return false;
        }
        let (at, waited) = *self.again.get_or_insert_with(|| (Instant::now() + pace.stall, pace.stall));
        let now = Instant::now() >= at;
        if now {
            let wait = (waited * 2).min(pace.again_max);
            self.again = Some((Instant::now() + wait, wait));
        }
        now
    }

    /// With a wrong rate everybody would speak too fast or too slowly, and be written wrong. The stream stays: a new one
    /// could go the same way.
    fn has_another_rate(&mut self, pace: &Pace) -> bool {
        let Some(open) = self.open.as_mut().filter(|open| open.steady) else { return false };
        if let Some(named) = open.stream.rate().filter(|named| *named != open.named) {
            open.named = named;
            open.suspected = None;
            // What has come at the old rate does not count for the new one.
            let mut inbox = open.inbox.lock().unwrap();
            inbox.counted = inbox.counted.map(|_| (inbox.at, 0));
            let other = open.rate != named;
            if other {
                crate::info!("audio", "{:?} is at {named} Hz now and not at {}", self.side, open.rate);
            }
            open.rate = named;
            return other;
        }
        let Some(counted) = open.inbox.lock().unwrap().delivered_rate(pace.count) else { return false };
        let other = (counted != open.rate).then_some(counted);
        if other.is_none() || open.suspected.replace(counted) != other {
            open.suspected = other;
            return false;
        }
        crate::info!("audio", "{:?} comes at {counted} Hz and not at {}", self.side, open.rate);
        open.rate = counted;
        true
    }

    fn track(&self) -> Option<Track> {
        self.open.as_ref().map(|open| Track { inbox: open.inbox.clone(), resampler: Resampler::new(open.rate) })
    }

    fn is_missing(&self, pace: &Pace) -> bool {
        let limit = if self.open.is_some() && self.after_loss.is_none() { pace.first } else { pace.grace };
        self.missing_since.is_some_and(|since| since.elapsed() >= limit) && !self.works(pace)
    }

    /// What the user should know about this side, and can do.
    fn trouble(&self, pace: &Pace) -> Option<(Trouble, String)> {
        let microphone = self.side == Side::Microphone;
        if self.is_missing(pace) {
            return Some((if microphone { Trouble::MicrophoneMissing } else { Trouble::OtherSideMissing }, self.missing_text()));
        }
        if self.is_silent(pace) {
            return Some(if microphone { (Trouble::MicrophoneSilent, silent_mic_hint()) } else { (Trouble::OtherSideSilent, silent_hint()) });
        }
        self.stands_in.then(|| (Trouble::StandsIn, t("The selected microphone was not found. Pick another one in Settings.")))
    }

    /// What the log has to say when something else is the matter with this side now than at the last look. The notice on
    /// the screen has no trace there otherwise, and a permission that is missing has no error.
    fn news(&mut self, now: Option<Trouble>) -> Option<&'static str> {
        if std::mem::replace(&mut self.logged, now) == now {
            return None;
        }
        Some(match now {
            Some(Trouble::MicrophoneMissing | Trouble::OtherSideMissing) => "is not heard",
            Some(Trouble::MicrophoneSilent | Trouble::OtherSideSilent) => "nothing but digital silence so far, as without the permission",
            Some(Trouble::StandsIn) => "the chosen device is not there",
            None => "all is well again",
        })
    }

    fn note_heard(&self) {
        if let (Some((name, _)), Some(open)) = (&self.listening, &self.open) {
            if open.inbox.lock().unwrap().sounded {
                self.heard.lock().unwrap().insert(name.clone());
            }
        }
    }

    /// Whether nothing but digital silence has come for a while, and nothing before that in this session.
    fn is_silent(&self, pace: &Pace) -> bool {
        self.listening.as_ref().is_some_and(|(name, since)| since.elapsed() >= pace.silence && !self.heard.lock().unwrap().contains(name))
    }

    fn missing_text(&self) -> String {
        if self.refused.as_deref() == Some(UNANSWERED) {
            return t("macOS asked about system audio and got no answer, so it hands out no sound now. Quit Meetingly, start it again and answer the question.");
        }
        match self.side {
            Side::Microphone => mic_error(self.refused.as_deref().unwrap_or("")),
            Side::System => format!("{} {}", t("The other side is not heard."), system_hint()),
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
    // A missing permission is silence and never an error, so with an error or without any sound it is something else.
    #[cfg(target_os = "macos")]
    if crate::system_tap::is_possible() {
        return t("Press Pause and then Resume. If that does not help, restart Meetingly.");
    }
    if cfg!(target_os = "macos") {
        t("System audio needs macOS 14.6 or newer and Screen & System Audio Recording permission for Meetingly (System Settings → Privacy & Security).")
    } else if cfg!(target_os = "linux") {
        t("On Linux, pick the \"Monitor of …\" input device in Settings to capture system audio.")
    } else {
        t("System audio capture is not available on this machine. It records the Windows default output device.")
    }
}

/// Every microphone has a little noise of its own. Digital silence is a mute switch, or a Mac without the permission.
fn silent_mic_hint() -> String {
    if cfg!(target_os = "macos") {
        t("Nothing has come from your microphone yet. Unmute it, pick another one in Settings, or allow Meetingly in System Settings → Privacy & Security → Microphone.")
    } else {
        t("Nothing has come from your microphone yet. Unmute it, or pick another one in Settings.")
    }
}

/// Nobody may have spoken yet, so this only says what to look at if somebody has. Without the permission macOS hands out
/// silence, and no error. Pause and Resume open the tap at once, and not only at the next try. Elsewhere a call can play on another device than the default one.
fn silent_hint() -> String {
    if cfg!(target_os = "macos") {
        t("No sound has come from the other side yet. If somebody is speaking, allow Meetingly in System Settings → Privacy & Security → Screen & System Audio Recording, then press Pause and Resume.")
    } else {
        t("No sound has come from the other side yet. If somebody is speaking, let the call play on the computer's default output.")
    }
}

/// A device's sound on its way into the mixer.
struct Track {
    inbox: Arc<Mutex<Inbox>>,
    resampler: Resampler,
}

/// A side that is more than 50 ms from its place.
struct Lack {
    side: Side,
    /// The least that it has lacked, and how much sound it has brought since it does.
    frames: usize,
    brought: usize,
}

/// The two sides at 16 kHz, on their way into chunks. A captured side that lags far behind the other is padded with
/// silence, so that it never holds the other back.
struct Mixer {
    /// The microphone and the other side: where each comes from now, and what waits to go out.
    tracks: [Option<Track>; 2],
    waiting: [Vec<f32>; 2],
    /// When something came in last, or silence took its place.
    fed: Instant,
    /// Takes the other side out of the microphone, while both are captured and the user wants it.
    echo: Option<EchoRemover>,
    /// The side that will get silence when this goes on.
    lack: Option<Lack>,
    /// For the log: by how many frames the microphone was behind the other side, least and most, and how many of silence
    /// each side got.
    behind: Option<(i64, i64)>,
    silence: [usize; 2],
}

impl Mixer {
    fn new(tracks: [Option<Track>; 2]) -> Mixer {
        Mixer { tracks, waiting: Default::default(), fed: Instant::now(), echo: None, lack: None, behind: None, silence: [0; 2] }
    }

    fn collect(&mut self) {
        let mut came = false;
        let before = [0, 1].map(|side| self.waiting[side].len());
        for (track, waiting) in self.tracks.iter_mut().zip(&mut self.waiting) {
            let Some(track) = track else { continue };
            let raw = std::mem::take(&mut track.inbox.lock().unwrap().samples);
            came |= !raw.is_empty();
            track.resampler.process(&raw, waiting);
        }
        if self.echo.is_some() {
            let behind = self.waiting[0].len() as i64 - self.waiting[1].len() as i64;
            let (least, most) = self.behind.unwrap_or((behind, behind));
            self.behind = Some((least.min(behind), most.max(behind)));
            self.keep_in_step(before);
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
            self.silence[Side::Microphone as usize] += passed;
        }
    }

    /// An echo is found only behind its sound, and up to half a second behind it. A side that opens later than the other, or
    /// loses sound on the way, comes too early from then on, and the echo is out of reach for the rest of the capture. So
    /// silence takes the place of what is missing, in front of what that side has just brought. The microphone belongs 100 ms
    /// behind the other side and is moved when it is about 200 ms behind: that leaves an echo 300 ms for its way.
    ///
    /// Sound that is only late looks the same at first, and would get silence again and again. So it has to be missing
    /// for a second on end, and the least that was missing counts. Two clocks that drift apart need some silence too, every
    /// few minutes. That waits for a moment in which the side is quiet, while it is at most 100 ms from its place.
    ///
    /// When both sides bring large pieces by turns, of about 80 ms or more, no look finds sound of both, and nothing is
    /// corrected.
    fn keep_in_step(&mut self, before: [usize; 2]) {
        let [mic, sys] = [0, 1].map(|side| self.waiting[side].len());
        if mic == before[0] || sys == before[1] {
            return; // where a side stands shows only when it has just brought something
        }
        let place = sys + APART_FRAMES;
        let (side, frames) = if mic < place { (Side::Microphone, place - mic) } else { (Side::System, mic - place) };
        let (waiting, new) = (&mut self.waiting[side as usize], before[side as usize]);
        let mut lack = self.lack.take().filter(|lack| lack.side == side).unwrap_or(Lack { side, frames, brought: 0 });
        lack.frames = lack.frames.min(frames);
        lack.brought += waiting.len() - new;
        if lack.frames <= APART_FRAMES / 2 {
            return;
        }
        let quiet = || waiting[new..].iter().all(|sample| sample.abs() < QUIET);
        if lack.brought >= OUT_OF_PLACE_FRAMES && (lack.frames > APART_FRAMES || quiet()) {
            waiting.splice(new..new, std::iter::repeat_n(0.0, lack.frames));
            self.silence[side as usize] += lack.frames;
        } else if lack.brought < 2 * OUT_OF_PLACE_FRAMES {
            self.lack = Some(lack);
        } // or it starts again, because meanwhile the side can lack more
    }

    /// How the sides stood since this was asked last. None when nothing holds them in step.
    fn how_in_step(&mut self) -> Option<String> {
        let (behind, silence) = (self.behind.take(), std::mem::take(&mut self.silence));
        let (least, most) = behind?;
        let ms = |frames: i64| (frames as f64 * 1000.0 / RATE as f64).round() as i64;
        let [mic, sys] = silence.map(|frames| ms(frames as i64));
        Some(format!("microphone {} to {} ms behind system, silence put in: microphone {mic} ms, system {sys} ms", ms(least), ms(most)))
    }

    /// Before all that waits goes out. What the remover still holds of the microphone comes out behind it.
    fn collect_the_rest(&mut self) {
        self.collect();
        if self.echo.is_some() {
            self.waiting[Side::Microphone as usize].extend([0.0; HELD_BACK]);
        }
    }

    /// What the device before has delivered stays. Another device is heard on another way, which has to be learnt anew.
    fn change(&mut self, (side, track): Change) {
        self.collect();
        self.tracks[side as usize] = track;
        self.echo = None;
    }

    /// Whether the other side is taken out of the microphone from now on. With one side there is nothing to take out.
    fn remove_echo(&mut self, wanted: bool) {
        if !wanted || self.tracks.iter().any(Option::is_none) {
            self.echo = None;
        } else if self.echo.is_none() {
            self.echo = Some(EchoRemover::new());
            self.lack = None;
        }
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
        let mut take = |side: Side| -> Vec<f32> {
            let q = &mut self.waiting[side as usize];
            let mut part: Vec<f32> = q.drain(..q.len().min(CHUNK_FRAMES)).collect();
            self.silence[side as usize] += CHUNK_FRAMES - part.len();
            part.resize(CHUNK_FRAMES, 0.0);
            part
        };
        let (mut mic, sys) = (take(Side::Microphone), take(Side::System));
        if let Some(echo) = &mut self.echo {
            echo.clean(&mut mic, &sys);
        }
        Some((mic, sys))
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
    /// Asked all the time: whether the other side is to be taken out of the microphone (echo.rs).
    pub removes_echo: Arc<dyn Fn() -> bool + Send + Sync>,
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

/// Lives as long as the thread of the devices. When that breaks, both sides are gone, and nobody else would say so.
struct Watched(Arc<Reports>);

impl Drop for Watched {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.say(false, Some(t("The sound was interrupted by an error. Press Pause and then Resume.")));
        }
    }
}

pub struct AudioCapture {
    stop: Arc<AtomicBool>,
    /// Asks the mixer for the sound that it still holds. It drops what it got here when that is out.
    hand_on: mpsc::Sender<oneshot::Sender<()>>,
    /// Nobody waits longer than this for that sound.
    limit: Duration,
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
        let limit = self.limit;
        async move {
            let _ = tokio::time::timeout(limit, out).await;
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
pub struct CurrentCapture {
    running: Mutex<Running>,
    /// Held by `finish` until the last words have gone out.
    finishing: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Running {
    newest: f64,
    /// With the number of its session.
    capture: Option<(u64, AudioCapture)>,
    heard: (u64, Heard),
}

impl CurrentCapture {
    /// Makes room for this one. False when a newer one has begun.
    pub fn begin(&self, number: f64) -> bool {
        let mut running = self.running.lock().unwrap();
        let newer = number > running.newest;
        if newer {
            running.newest = number;
            running.capture = None;
        }
        newer
    }

    /// What this session has heard, for all its captures.
    pub fn heard(&self, session: u64) -> Heard {
        let mut running = self.running.lock().unwrap();
        if running.heard.0 != session {
            running.heard = (session, Heard::default());
        }
        running.heard.1.clone()
    }

    /// The devices of this one are open now.
    pub fn set(&self, number: f64, session: u64, capture: AudioCapture) {
        let mut running = self.running.lock().unwrap();
        if number == running.newest {
            running.capture = Some((session, capture));
        }
    }

    pub fn stop(&self, number: f64) {
        let mut running = self.running.lock().unwrap();
        if number == running.newest {
            running.capture = None;
        }
    }

    /// This session is over.
    pub fn session_over(&self, session: u64) {
        let mut running = self.running.lock().unwrap();
        if running.capture.as_ref().is_some_and(|(of, _)| *of <= session) {
            running.capture = None;
        }
    }

    fn take(&self) -> Option<AudioCapture> {
        self.running.lock().unwrap().capture.take().map(|(_, capture)| capture)
    }

    /// See `AudioCapture::finish`. Finish, Quit and a log out can come together: each goes on once the words are out.
    pub async fn finish(&self) {
        let _alone = self.finishing.lock().await;
        if let Some(capture) = self.take() {
            capture.finish().await;
        }
    }

    /// See `AudioCapture::hand_on`.
    pub fn hand_on(&self) -> Option<impl Future<Output = ()> + Send + 'static> {
        self.running.lock().unwrap().capture.as_ref().map(|(_, capture)| capture.hand_on())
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
            mixer.collect_the_rest();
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
        mixer.remove_echo((to.removes_echo)());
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
            // Always written, unlike the levels: how evenly devices deliver shows only on the user's computer.
            if let Some(how) = mixer.how_in_step() {
                crate::info!("audio", "{how}");
            }
        }
    }
    hand_on_rest(&mut mixer);
}

/// Opens the sides. An error when none of them can be heard; one that is missing is tried again.
fn open_all(source: &str, devices: &dyn Devices, pace: &Pace, heard: &Heard) -> Result<Vec<Input>, String> {
    let sides = match source {
        "microphone" => vec![Side::Microphone],
        "system" => vec![Side::System],
        _ => vec![Side::Microphone, Side::System],
    };
    let inputs: Vec<Input> = sides.into_iter().map(|side| Input::new(side, devices, pace, heard.clone())).collect();
    if inputs.iter().any(|input| input.open.is_some()) {
        return Ok(inputs);
    }
    Err(inputs.iter().map(Input::missing_text).collect::<Vec<_>>().join(" "))
}

/// Keeps every side on its device until the capture ends.
fn watch(mut inputs: Vec<Input>, devices: &dyn Devices, pace: &Pace, goes_on: &mpsc::Receiver<()>, changes: &mpsc::Sender<Change>, reports: &Reports) {
    loop {
        let hears = inputs.iter().any(|input| input.side == Side::System && !input.is_missing(pace));
        let mut troubles = vec![];
        for input in &mut inputs {
            let trouble = input.trouble(pace);
            if let Some(news) = input.news(trouble.as_ref().map(|(trouble, _)| *trouble)) {
                crate::info!("audio", "{:?}: {news}", input.side);
            }
            troubles.extend(trouble);
        }
        let trouble = troubles.into_iter().min_by_key(|(trouble, _)| *trouble);
        reports.say(hears, trouble.map(|(_, line)| line));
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
pub fn start(source: &str, device_id: &str, heard: Heard, listeners: Listeners) -> Result<AudioCapture, String> {
    let microphone = device_id.to_string();
    start_on(source_with(source, device_id, LOOPBACK), heard, listeners, PACE, move || Computer { host: cpal::default_host(), microphone, loopback: LOOPBACK })
}

fn start_on<D: Devices>(source: &str, heard: Heard, listeners: Listeners, pace: Pace, devices: impl FnOnce() -> D + Send + 'static) -> Result<AudioCapture, String> {
    let (ready, is_ready) = mpsc::channel();
    let (changes, changed) = mpsc::channel();
    let (goes_on, ended) = mpsc::channel();
    let reports = Arc::new(Reports(Mutex::new(Some((listeners.clone(), None)))));
    let (source, told) = (source.to_string(), reports.clone());
    std::thread::Builder::new()
        .name("audio-devices".into())
        .spawn(move || {
            let _watched = Watched(told.clone());
            let devices = devices();
            let inputs = match open_all(&source, &devices, &pace, &heard) {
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
    Ok(AudioCapture { stop, hand_on, limit: FINISH_LIMIT, reports, goes_on: Mutex::new(Some(goes_on)) })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::echo::tests::{decibels, speech, through_a_room, Dice};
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

    /// Says in the log that a microphone with this name is open.
    pub(crate) fn a_microphone_opens(name: &str) {
        let device = cpal::DeviceDescriptionBuilder::new(name).manufacturer(name).address(name).direction(cpal::DeviceDirection::Duplex).build();
        log_opened(Side::Microphone, "chosen input", Some(&device), Some("Bluetooth"), 24_000, 1);
    }

    #[test]
    fn the_log_says_what_kind_of_device_is_open() {
        use cpal::{DeviceDescriptionBuilder, DeviceType, InterfaceType};
        let says = |line: &str| assert!(crate::logger::lines().iter().any(|l| l.contains(&format!("[audio] {line}\n"))), "{line}");
        a_microphone_opens("AirPods");
        says("Microphone: chosen input, Bluetooth, it plays and records, 24000 Hz, channels: 1");
        // Windows knows the kind and the wire. A device of which nobody knows anything has its rate and channels.
        let headset = DeviceDescriptionBuilder::new("Jabra").device_type(DeviceType::Headset).interface_type(InterfaceType::Usb).build();
        log_opened(Side::System, "default output", Some(&headset), None, 48_000, 2);
        says("System: default output, Headset, USB, 48000 Hz, channels: 2");
        log_opened(Side::Microphone, "default input", None, None, 44_100, 2);
        says("Microphone: default input, 44100 Hz, channels: 2");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_mac_says_how_its_devices_are_connected_and_nothing_about_one_that_is_not_there() {
        assert_eq!(connection("com.meetingly.no-such-device"), None);
        // Reads properties only. Not every Mac has a microphone of its own.
        let ids: Vec<String> = cpal::default_host().input_devices().into_iter().flatten().filter_map(|d| device_id(&d)).collect();
        for id in ids.iter().filter(|id| *id == "BuiltInMicrophoneDevice") {
            assert_eq!(connection(id), Some("built-in"));
        }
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
        /// Those that open and deliver nothing, and those that are lost right after that.
        dead: Vec<&'static str>,
        /// Microphones that give digital silence.
        muted: Vec<&'static str>,
        breaking: Vec<&'static str>,
        /// Whether the other side is a tap.
        steady: bool,
        /// Why a device cannot be opened.
        unanswered: bool,
        /// Of all devices, at the opening.
        rate: Rate,
        /// What an open stream says of its rate later on.
        settles: Option<u32>,
        /// The devices are gone, and nobody reports it.
        gone: bool,
        /// How often each was tried.
        tries: HashMap<&'static str, usize>,
    }

    #[derive(PartialEq)]
    struct Rate(u32);

    impl Default for Rate {
        fn default() -> Rate {
            Rate(16_000)
        }
    }

    #[derive(Clone, Default)]
    struct FakeDevices {
        desk: Arc<Mutex<Desk>>,
        chosen: &'static str,
    }

    /// Takes its stream away when the capture lets go of it.
    struct FakeStream(Arc<Mutex<Desk>>, Arc<Mutex<Inbox>>);

    impl Stream for FakeStream {
        fn is_gone(&self) -> bool {
            self.0.lock().unwrap().gone
        }
        fn rate(&self) -> Option<u32> {
            self.0.lock().unwrap().settles
        }
    }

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

        fn open(&self, side: Side) -> Result<Opened, String> {
            let id = self.wanted(side).ok_or("there is none")?.0;
            let mut desk = self.desk.lock().unwrap();
            let (id, works) = desk.devices.iter().find(|(name, _)| **name == id).map(|(name, works)| (*name, *works)).unwrap();
            *desk.tries.entry(id).or_default() += 1;
            if !works {
                return Err(if desk.unanswered { UNANSWERED } else { "it does not work" }.into());
            }
            let inbox = Arc::new(Mutex::new(Inbox::default()));
            if !desk.dead.contains(&id) {
                // The first moment of a quiet room, or of a call in which nobody speaks.
                inbox.lock().unwrap().take_in([if side == Side::System || desk.muted.contains(&id) { 0.0 } else { 0.0001 }].into_iter());
            }
            if desk.breaking.contains(&id) {
                inbox.lock().unwrap().report(&cpal::Error::new(cpal::ErrorKind::StreamInvalidated));
            }
            desk.streams.push((id, inbox.clone()));
            Ok(Opened { id: id.into(), inbox: inbox.clone(), rate: desk.rate.0, named: desk.rate.0, steady: desk.steady, suspected: None, stream: Box::new(FakeStream(self.desk.clone(), inbox)) })
        }
    }

    const QUICK: Pace = Pace {
        look: Duration::from_millis(10),
        retry: Duration::from_millis(20),
        retry_max: Duration::from_millis(40),
        grace: Duration::from_millis(100),
        first: Duration::from_millis(100),
        stall: Duration::from_secs(60),
        again_max: Duration::from_secs(60),
        count: Duration::from_millis(100),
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
        let on = devices.clone();
        try_on(source, pace, devices, move || on)
    }

    fn try_on<D: Devices>(source: &str, pace: Pace, devices: FakeDevices, on: impl FnOnce() -> D + Send + 'static) -> Result<Try, String> {
        try_again(source, pace, devices, on, Heard::default())
    }

    /// A capture of a session that has heard this much before.
    fn try_again<D: Devices>(source: &str, pace: Pace, devices: FakeDevices, on: impl FnOnce() -> D + Send + 'static, heard_before: Heard) -> Result<Try, String> {
        let (heard, hears, notices) = (Arc::new(Mutex::new(vec![])), Arc::new(Mutex::new(vec![])), Arc::new(Mutex::new(vec![])));
        let (h, e, n) = (heard.clone(), hears.clone(), notices.clone());
        let listeners = Listeners {
            on_chunk: Arc::new(move |pcm| h.lock().unwrap().extend(pcm.chunks_exact(4).map(|f| (i16::from_le_bytes([f[0], f[1]]), i16::from_le_bytes([f[2], f[3]]))))),
            on_levels: Arc::new(|_, _| {}),
            on_hears: Arc::new(move |hears| e.lock().unwrap().push(hears)),
            on_notice: Arc::new(move |notice| n.lock().unwrap().push(notice)),
            removes_echo: Arc::new(|| false),
        };
        let capture = start_on(source, heard_before, listeners, pace, on)?;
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

        /// The stream of a device ends, as cpal reports it. The device stays.
        fn breaks(&self, id: &'static str) {
            for (at, inbox) in &self.devices.desk.lock().unwrap().streams {
                if *at == id {
                    inbox.lock().unwrap().report(&cpal::Error::new(cpal::ErrorKind::StreamInvalidated));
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

    /// The other side on this desk, looked at by hand.
    fn system_input(devices: &FakeDevices) -> Input {
        *devices.desk.lock().unwrap() = Desk { devices: ALL.iter().map(|id| (*id, true)).collect(), input: "built-in", output: "speakers", ..Default::default() };
        Input::new(Side::System, devices, &QUICK, Heard::default())
    }

    #[test]
    fn an_output_that_jumps_there_and_back_does_not_start_anything() {
        // As Bluetooth headphones do when a call opens their microphone. Every new stream could set off the next jump.
        let devices = FakeDevices::default();
        let mut input = system_input(&devices);
        for output in ["airpods", "speakers", "airpods", "speakers"] {
            devices.desk.lock().unwrap().output = output;
            assert!(input.look(&devices, &QUICK).is_none());
        }
        assert_eq!(devices.desk.lock().unwrap().tries.len(), 1);
        devices.desk.lock().unwrap().output = "airpods";
        assert!(input.look(&devices, &QUICK).is_none());
        assert!(input.look(&devices, &QUICK).is_some_and(|(_, track)| track.is_some()), "now it stays");
        assert_eq!(devices.desk.lock().unwrap().streams.iter().map(|s| s.0).collect::<Vec<_>>(), ["airpods"], "and the old stream is closed");
    }

    #[test]
    fn a_tap_that_names_a_wrong_rate_is_heard_at_the_right_speed() {
        let devices = FakeDevices::default();
        let mut input = system_input(&devices);
        let mut look = |delivered: usize, steady: bool| {
            let open = input.open.as_mut().unwrap();
            open.steady = steady;
            {
                let mut inbox = open.inbox.lock().unwrap();
                inbox.at = Instant::now();
                inbox.counted = Some((inbox.at - Duration::from_secs(4), delivered * 4));
            }
            let changed = input.look(&devices, &QUICK).is_some();
            (changed, input.open.as_ref().unwrap().rate)
        };
        // It says 16000. Bluetooth headphones in a call are at 24000.
        assert_eq!([look(24_100, true), look(23_900, true)], [(false, 16_000), (true, 24_000)]);
        assert_eq!([look(24_000, true), look(24_000, true)], [(false, 24_000); 2]);
        // One gap in the sound is no other rate, and neither is a number that no device has.
        assert_eq!([look(22_000, true), look(24_000, true), look(22_000, true), look(24_000, true)], [(false, 24_000); 4]);
        assert_eq!([look(19_000, true), look(19_000, true)], [(false, 24_000); 2]);
        // A loopback of Windows delivers nothing while nothing plays, so its count says nothing.
        assert_eq!([look(8_000, false), look(8_000, false)], [(false, 24_000); 2]);
    }

    #[test]
    fn sound_is_counted_from_its_second_piece_on() {
        let mut inbox = Inbox::default();
        assert_eq!(inbox.delivered_rate(Duration::ZERO), None);
        inbox.take_in(std::iter::repeat_n(0.0, 512));
        assert_eq!(inbox.counted.map(|c| c.1), Some(0), "the first one came in before the clock ran");
        inbox.take_in(std::iter::repeat_n(0.0, 512));
        assert_eq!(inbox.counted.map(|c| c.1), Some(512));
        assert_eq!(inbox.delivered_rate(Duration::from_secs(60)), None, "too soon");
    }

    #[tokio::test]
    async fn a_thread_that_breaks_lets_go_of_the_devices_and_the_user_is_told() {
        /// Works until it has a fault.
        #[derive(Clone)]
        struct Breaks(FakeDevices, Arc<AtomicBool>);
        impl Devices for Breaks {
            fn wanted(&self, side: Side) -> Option<(String, bool)> {
                assert!(!self.1.load(Ordering::SeqCst), "a fault");
                self.0.wanted(side)
            }
            fn open(&self, side: Side) -> Result<Opened, String> {
                self.0.open(side)
            }
        }
        let desk = FakeDevices::default();
        *desk.desk.lock().unwrap() = Desk { devices: ALL.iter().map(|id| (*id, true)).collect(), input: "built-in", output: "speakers", ..Default::default() };
        let breaks = Breaks(desk, Default::default());
        let on = breaks.clone();
        let t = try_on("both", QUICK, breaks.0.clone(), move || on).unwrap();
        t.is_on(&["built-in", "speakers"]).await;
        breaks.1.store(true, Ordering::SeqCst);
        t.says("The sound was interrupted by an error").await;
        t.is_on(&[]).await;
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
    async fn a_microphone_that_opens_and_gives_nothing_is_named() {
        // Without a look at what it delivers, it is opened again and again and all seems well.
        for why in ["dead", "breaking"] {
            let devices = FakeDevices::default();
            *devices.desk.lock().unwrap() = Desk { devices: ALL.iter().map(|id| (*id, true)).collect(), input: "built-in", output: "speakers", ..Default::default() };
            {
                let mut desk = devices.desk.lock().unwrap();
                desk.dead = vec!["built-in"];
                desk.breaking = if why == "breaking" { vec!["built-in"] } else { vec![] };
            }
            let t = listen_on("both", Pace { stall: Duration::from_millis(50), ..QUICK }, devices).unwrap();
            t.says("Your microphone is not heard").await;
            assert!(t.hears.lock().unwrap().iter().all(|hears| *hears), "{why}: the other side is there");
            t.desk(|desk| (desk.dead, desk.breaking) = (vec![], vec![]));
            until("all well", || t.notice().is_none()).await;
        }
        // The loopback of Windows delivers nothing while nothing plays. One that is lost again and again is another thing.
        let devices = FakeDevices::default();
        *devices.desk.lock().unwrap() = Desk { devices: ALL.iter().map(|id| (*id, true)).collect(), input: "built-in", output: "speakers", dead: vec!["speakers"], ..Default::default() };
        let t = listen_on("both", QUICK, devices).unwrap();
        tokio::time::sleep(QUICK.grace * 3).await;
        assert_eq!((t.notice(), t.devices.desk.lock().unwrap().tries["speakers"]), (None, 1));
        t.desk(|desk| desk.breaking = vec!["speakers"]);
        t.breaks("speakers");
        t.says("The other side is not heard").await;
    }

    #[tokio::test]
    async fn digital_silence_from_the_microphone_gets_a_hint_of_its_own() {
        // A mute switch, or a Mac without the permission. A quiet room is never that quiet.
        let t = listen("both", "", Pace { silence: Duration::from_millis(150), ..QUICK }, &ALL).unwrap();
        t.sound("speakers", 0.2);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(t.notice(), None, "it has a little noise");
        t.desk(|desk| desk.muted = vec!["airpods-mic"]);
        t.desk(|desk| desk.input = "airpods-mic");
        t.says("Nothing has come from your microphone yet").await;
        t.sound("airpods-mic", 0.1);
        until("no more hint", || t.notice().is_none()).await;
    }

    #[tokio::test]
    async fn a_side_that_was_heard_gets_no_hint_after_a_pause_or_on_another_device() {
        let pace = Pace { silence: Duration::from_millis(100), ..QUICK };
        let heard = Heard::default();
        let devices = FakeDevices::default();
        *devices.desk.lock().unwrap() = Desk { devices: ALL.iter().map(|id| (*id, true)).collect(), input: "built-in", output: "speakers", ..Default::default() };
        let again = || {
            let on = devices.clone();
            try_again("both", pace, devices.clone(), move || on, heard.clone()).unwrap()
        };
        let t = again();
        t.sound("speakers", 0.2);
        until("the other side", || heard.lock().unwrap().contains("")).await;
        t.desk(|desk| desk.output = "airpods");
        t.is_on(&["airpods", "built-in"]).await;
        tokio::time::sleep(pace.silence * 3).await;
        assert_eq!(t.notice(), None, "nobody says anything right now");
        drop(t); // Pause and Resume
        let t = again();
        tokio::time::sleep(pace.silence * 3).await;
        assert_eq!(t.notice(), None);
        // The next meeting may have lost the permission.
        heard.lock().unwrap().clear();
        t.says("No sound has come from the other side yet").await;
    }

    #[tokio::test]
    async fn the_toolbar_has_one_line_and_the_worst_comes_first() {
        let t = listen("both", "headset", Pace { silence: Duration::from_millis(150), ..QUICK }, &["built-in", "speakers"]).unwrap();
        t.says("No sound has come from the other side yet").await;
        assert!(t.notices.lock().unwrap().iter().flatten().any(|said| said.contains("The selected microphone was not found")), "before that");
        t.unplug("built-in");
        t.says("Your microphone is not heard").await;
        t.unplug("speakers");
        tokio::time::sleep(QUICK.grace * 2).await;
        let lines = ["The selected microphone was not found", "No sound has come", "Your microphone is not heard", "The other side is not heard"];
        for said in t.notices.lock().unwrap().iter().flatten() {
            assert_eq!(lines.iter().filter(|line| said.contains(**line)).count(), 1, "{said}");
        }
        t.says("Your microphone is not heard").await;
    }

    #[tokio::test]
    async fn an_output_that_does_not_open_takes_the_old_one_away_and_the_user_is_told() {
        // A headset is plugged in during the meeting: the call plays there from now on. The old stream would go on in
        // silence, and all would look well.
        let t = listen("both", "", QUICK, &ALL).unwrap();
        t.is_on(&["built-in", "speakers"]).await;
        t.desk(|desk| {
            desk.devices.insert("headset", false); // cannot be opened
            desk.output = "headset";
        });
        t.is_on(&["built-in"]).await;
        t.says("The other side is not heard").await;
        t.desk(|desk| { desk.devices.insert("headset", true); });
        t.is_on(&["built-in", "headset"]).await;
        until("all well", || t.notice().is_none()).await;
    }

    #[tokio::test]
    async fn a_tap_that_still_hears_every_output_stays_when_a_new_one_cannot_be_made() {
        let t = listen("both", "", QUICK, &ALL).unwrap();
        t.desk(|desk| desk.steady = true);
        t.desk(|desk| desk.output = "airpods");
        t.is_on(&["airpods", "built-in"]).await;
        t.desk(|desk| {
            desk.devices.insert("headset", false); // cannot be opened
            desk.output = "headset";
        });
        until("some tries", || t.devices.desk.lock().unwrap().tries.get("headset").is_some_and(|n| *n >= 3)).await;
        assert_eq!((t.open(), t.notice()), (vec!["airpods", "built-in"], None));
        t.desk(|desk| { desk.devices.insert("headset", true); });
        t.is_on(&["built-in", "headset"]).await;
    }

    #[tokio::test]
    async fn a_tap_without_any_sound_is_opened_again_more_and_more_rarely() {
        let pace = Pace { silence: Duration::from_millis(100), again_max: Duration::from_millis(1000), stall: Duration::from_millis(250), ..QUICK };
        let devices = FakeDevices::default();
        *devices.desk.lock().unwrap() = Desk { devices: ALL.iter().map(|id| (*id, true)).collect(), input: "built-in", output: "speakers", steady: true, ..Default::default() };
        let mut input = Input::new(Side::System, &devices, &pace, Heard::default());
        let tries = || devices.desk.lock().unwrap().tries["speakers"];
        let began = Instant::now();
        let mut at = vec![];
        while at.len() < 4 && began.elapsed() < Duration::from_secs(20) {
            let before = tries();
            input.open.as_ref().unwrap().inbox.lock().unwrap().take_in([0.0].into_iter());
            let changed = input.look(&devices, &pace).is_some();
            assert_eq!(changed, tries() > before, "the mixer hears the new one");
            assert_eq!(devices.desk.lock().unwrap().streams.len(), 1);
            if changed {
                at.push(began.elapsed());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let waits: Vec<u128> = at.windows(2).map(|pair| (pair[1] - pair[0]).as_millis()).collect();
        assert!(at[0] >= Duration::from_millis(350) && waits[0] >= 500 && waits[1] >= 1000 && waits[2] >= 1000, "{at:?}");
        assert!(input.trouble(&pace).is_some_and(|(_, line)| line.starts_with("No sound has come from the other side yet")), "the line stays all the time");
        // The user has allowed it. From now on nothing is opened again, however quiet the call gets.
        input.open.as_ref().unwrap().inbox.lock().unwrap().take_in([0.2].into_iter());
        let before = tries();
        for _ in 0..100 {
            input.open.as_ref().unwrap().inbox.lock().unwrap().take_in([0.0].into_iter());
            assert!(input.look(&devices, &pace).is_none());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!((tries(), input.trouble(&pace).is_none()), (before, true));
    }

    #[tokio::test]
    async fn after_a_question_that_nobody_answered_the_user_is_told_to_start_the_app_again() {
        let devices = FakeDevices::default();
        *devices.desk.lock().unwrap() = Desk { devices: [("built-in", true), ("speakers", false)].into(), input: "built-in", output: "speakers", unanswered: true, ..Default::default() };
        let t = listen_on("both", QUICK, devices).unwrap();
        t.says("Quit Meetingly, start it again and answer the question").await;
        assert_eq!(t.hears.lock().unwrap().last(), Some(&false));
        // Core Audio fails for the microphone as well then, and connecting it again does not help.
        t.desk(|desk| { desk.devices.insert("built-in", false); });
        t.breaks("built-in");
        until("the microphone to go", || t.open().is_empty()).await;
        tokio::time::sleep(QUICK.grace * 2).await;
        assert!(t.notice().unwrap().contains("start it again"), "{:?}", t.notice());
    }

    #[test]
    fn a_tap_whose_rate_settles_after_the_opening_is_kept_and_heard_at_the_right_speed() {
        // It names one rate when it is made and another one once sound runs. Every new tap would do the same.
        let devices = FakeDevices::default();
        *devices.desk.lock().unwrap() = Desk { devices: ALL.iter().map(|id| (*id, true)).collect(), input: "built-in", output: "speakers", steady: true, ..Default::default() };
        let mut input = Input::new(Side::System, &devices, &QUICK, Heard::default());
        devices.desk.lock().unwrap().settles = Some(24_000);
        let mut changes = 0;
        for _ in 0..50 {
            input.open.as_ref().unwrap().inbox.lock().unwrap().take_in([0.1].into_iter());
            changes += usize::from(input.look(&devices, &QUICK).is_some_and(|(_, track)| track.is_some()));
        }
        let tries = devices.desk.lock().unwrap().tries["speakers"];
        assert_eq!((tries, changes, input.open.as_ref().unwrap().rate), (1, 1, 24_000));
    }

    #[test]
    fn the_log_hears_of_every_change_and_only_once() {
        let pace = Pace { silence: Duration::from_millis(50), ..QUICK };
        let devices = FakeDevices::default();
        let mut input = system_input(&devices);
        // The looks of a while, each after a piece of this sound, and what the log gets from them.
        let looks = |input: &mut Input, sound: f32| -> Vec<&'static str> {
            let one = |input: &mut Input| {
                if let Some(open) = &input.open {
                    open.inbox.lock().unwrap().take_in([sound].into_iter());
                }
                input.look(&devices, &pace);
                input.note_heard();
                std::thread::sleep(pace.silence / 10);
                let now = input.trouble(&pace).map(|(trouble, _)| trouble);
                input.news(now)
            };
            (0..40).filter_map(|_| one(input)).collect()
        };
        // Without the permission everything looks right, and every sample is zero.
        assert_eq!(looks(&mut input, 0.0), ["nothing but digital silence so far, as without the permission"]);
        assert_eq!(looks(&mut input, 0.0), [""; 0]);
        assert_eq!(looks(&mut input, 0.1), ["all is well again"]);
        devices.desk.lock().unwrap().devices.insert("speakers", false);
        input.open.as_ref().unwrap().inbox.lock().unwrap().report(&cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
        assert_eq!(looks(&mut input, 0.1), ["is not heard"]);
        devices.desk.lock().unwrap().devices.insert("speakers", true);
        assert_eq!(looks(&mut input, 0.1), ["all is well again"]);
        assert_eq!(looks(&mut input, 0.1), [""; 0]);
    }

    #[test]
    fn a_tap_whose_device_is_gone_is_made_again() {
        let devices = FakeDevices::default();
        let mut input = system_input(&devices);
        devices.desk.lock().unwrap().gone = true;
        assert!(input.look(&devices, &QUICK).is_some_and(|(_, track)| track.is_some()));
        devices.desk.lock().unwrap().gone = false;
        assert!(input.look(&devices, &QUICK).is_none());
        let tries = devices.desk.lock().unwrap().tries["speakers"];
        assert_eq!(tries, 2);
    }

    #[test]
    fn a_device_has_more_time_for_its_first_sound_than_after_a_loss() {
        // Bluetooth headphones: their microphone is open, and the first piece takes seconds.
        let pace = Pace { grace: Duration::from_millis(50), first: Duration::from_secs(20), ..QUICK };
        let devices = FakeDevices::default();
        *devices.desk.lock().unwrap() = Desk { devices: ALL.iter().map(|id| (*id, true)).collect(), input: "airpods-mic", output: "airpods", dead: vec!["airpods-mic"], ..Default::default() };
        let mut input = Input::new(Side::Microphone, &devices, &pace, Heard::default());
        std::thread::sleep(pace.grace * 2);
        input.look(&devices, &pace);
        assert!(input.trouble(&pace).is_none());
        input.open.as_ref().unwrap().inbox.lock().unwrap().report(&cpal::Error::new(cpal::ErrorKind::StreamInvalidated));
        input.look(&devices, &pace);
        std::thread::sleep(pace.grace * 2);
        assert!(input.trouble(&pace).is_some_and(|(trouble, _)| trouble == Trouble::MicrophoneMissing));
    }

    #[test]
    fn a_side_that_is_lost_at_every_second_look_is_told_too() {
        let devices = FakeDevices::default();
        let mut input = system_input(&devices);
        for _ in 0..8 {
            assert!(input.look(&devices, &QUICK).is_none(), "it is there");
            input.open.as_ref().unwrap().inbox.lock().unwrap().report(&cpal::Error::new(cpal::ErrorKind::StreamInvalidated));
            assert!(input.look(&devices, &QUICK).is_some(), "it is opened again");
            std::thread::sleep(QUICK.grace / 4);
        }
        assert!(input.trouble(&QUICK).is_some_and(|(trouble, _)| trouble == Trouble::OtherSideMissing));
        for _ in 0..2 {
            input.look(&devices, &QUICK);
        }
        assert!(input.trouble(&QUICK).is_none(), "it has lasted");
    }

    #[tokio::test]
    async fn a_side_that_opens_sounds_and_is_lost_again_and_again_is_told() {
        for (id, line) in [("speakers", "The other side is not heard"), ("built-in", "Your microphone is not heard")] {
            let t = listen("both", "", QUICK, &ALL).unwrap();
            t.is_on(&["built-in", "speakers"]).await;
            // One loss is nothing to tell. That is how a device changes.
            t.breaks(id);
            until("another opening", || t.devices.desk.lock().unwrap().tries[id] == 2).await;
            tokio::time::sleep(QUICK.grace * 3).await;
            assert!(t.notices.lock().unwrap().iter().all(Option::is_none), "{id}");
            t.desk(|desk| desk.breaking = vec![id]);
            t.breaks(id);
            t.says(line).await;
            assert_eq!(t.hears.lock().unwrap().last(), Some(&(id != "speakers")));
            t.desk(|desk| desk.breaking = vec![]);
            until("all well", || t.notice().is_none()).await;
        }
    }

    #[test]
    fn where_there_is_no_loopback_the_microphone_is_never_opened_as_the_other_side() {
        let linux = Computer { host: cpal::default_host(), microphone: String::new(), loopback: false };
        assert_eq!(linux.wanted(Side::System), None);
        assert!(linux.open(Side::System).is_err());
        // The monitor of the speakers is chosen as the microphone: the other side is heard, and no line says that it is not.
        let monitor = "Monitor of Built-in Audio";
        assert_eq!([("both", monitor), ("both", "Built-in Audio"), ("both", ""), ("system", monitor), ("microphone", "")].map(|(source, microphone)| source_with(source, microphone, false)), ["microphone", "both", "both", "system", "microphone"]);
        assert_eq!(source_with("both", monitor, true), "both");
    }

    #[test]
    fn what_a_session_has_heard_goes_with_it() {
        let current = CurrentCapture::default();
        current.heard(1).lock().unwrap().insert(String::new());
        assert_eq!((current.heard(1).lock().unwrap().len(), current.heard(2).lock().unwrap().len()), (1, 0));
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

    #[test]
    fn the_switch_works_in_the_middle_of_a_capture() {
        const SECOND: usize = 16_000;
        let other = speech(24, 1);
        let echo = through_a_room(&other, 60);
        let (mic, sys) = (track(), track());
        let devices = [(mic.inbox.clone(), echo.clone()), (sys.inbox.clone(), other)];
        let (heard, stop, second) = (Arc::new(Mutex::new(vec![])), Arc::new(AtomicBool::new(false)), Mutex::new(0));
        let (h, stops) = (heard.clone(), stop.clone());
        // Every time the mixer asks, the devices bring one more second. The user wants it from 8 to 16 s.
        let wanted = move || {
            let mut second = second.lock().unwrap();
            for (inbox, sound) in &devices {
                inbox.lock().unwrap().samples.extend(&sound[*second * SECOND..(*second + 1) * SECOND]);
            }
            *second += 1;
            stops.store(*second == 24, Ordering::SeqCst);
            (9..=16).contains(&*second)
        };
        let to = Listeners {
            on_chunk: Arc::new(move |pcm| h.lock().unwrap().extend(pcm.chunks_exact(4).map(|f| f32::from(i16::from_le_bytes([f[0], f[1]])) / 32_767.0))),
            on_levels: Arc::new(|_, _| {}),
            on_hears: Arc::new(|_| {}),
            on_notice: Arc::new(|_| {}),
            removes_echo: Arc::new(wanted),
        };
        let ((_hand_on, asked), (_changes, changed)) = (mpsc::channel(), mpsc::channel());
        mix(Mixer::new([Some(mic), Some(sys)]), &stop, &asked, &changed, &to);
        let left = |from: usize, to: usize| decibels(&heard.lock().unwrap()[from * SECOND..to * SECOND], &echo[from * SECOND..to * SECOND]);
        assert!(left(0, 8).abs() < 0.1 && left(17, 23).abs() < 0.1, "as it came: {} and {} dB", left(0, 8), left(17, 23));
        assert!(left(12, 15) < -25.0, "{} dB", left(12, 15));
    }

    /// Puts this into the inboxes piece by piece, as devices do, and returns all chunks of the microphone.
    fn play(m: &mut Mixer, microphone: &[f32], other: &[f32]) -> Vec<f32> {
        let mut out = vec![];
        for (you, them) in microphone.chunks(640).zip(other.chunks(640)) {
            for (track, sound) in m.tracks.iter().zip([you, them]) {
                if let Some(track) = track {
                    track.inbox.lock().unwrap().samples.extend(sound);
                }
            }
            m.collect();
            while let Some((you, _)) = m.next_chunk() {
                out.extend(you);
            }
        }
        out
    }

    #[test]
    fn a_side_that_is_opened_again_starts_a_new_remover() {
        let other = speech(16, 1);
        let echo = through_a_room(&other, 60);
        let (first, second) = (0..128_000, 128_000..256_000);
        let anew = |side: Option<Side>| {
            let mut m = Mixer::new([Some(track()), Some(track())]);
            m.remove_echo(true);
            play(&mut m, &echo[first.clone()], &other[first.clone()]);
            if let Some(side) = side {
                m.change((side, Some(track())));
                m.waiting = Default::default();
                m.tracks = [Some(track()), Some(track())];
                m.remove_echo(true);
            }
            play(&mut m, &echo[second.clone()], &other[second.clone()])
        };
        let mut fresh = Mixer::new([Some(track()), Some(track())]);
        fresh.remove_echo(true);
        let fresh = play(&mut fresh, &echo[second.clone()], &other[second.clone()]);
        // The way from the loudspeaker to the microphone is another one now.
        for side in [Side::Microphone, Side::System] {
            let heard = anew(Some(side));
            assert!(heard[1600..16_000] == fresh[1600..16_000], "{side:?}");
        }
        assert!(anew(None)[1600..16_000] != fresh[1600..16_000], "the old one knew the way");
    }

    #[test]
    fn with_one_side_there_is_no_remover() {
        let you = speech(4, 2);
        for tracks in [[Some(track()), None], [Some(track()), Some(track())]] {
            let both = tracks[1].is_some();
            let mut m = Mixer::new(tracks);
            m.remove_echo(true);
            assert_eq!(m.echo.is_some(), both);
            if both {
                m.change((Side::System, None)); // the headphones are gone
                m.remove_echo(true);
            }
            let heard = play(&mut m, &you, &you);
            assert!(heard[..] == you[..heard.len()], "as it came");
        }
    }

    /// How much of an echo is left, in dB, when one side brings nothing in this time and what it would have brought is lost.
    /// A side that is `uneven` brings its sound in pieces of 60 ms up to as much more, at random.
    fn echo_left(loses: Side, lost: std::ops::Range<usize>, delay_ms: usize, uneven: [usize; 2]) -> f32 {
        let other = speech(25, 1);
        let echo = through_a_room(&other, delay_ms);
        let mut m = Mixer::new([Some(track()), Some(track())]);
        m.remove_echo(true);
        let (mut dice, mut out, mut waits, mut next) = (Dice(5), vec![], [vec![], vec![]], [0; 2]);
        for at in (0..other.len()).step_by(160) {
            for (side, sound) in [(Side::Microphone, &echo), (Side::System, &other)] {
                if side != loses || !lost.contains(&at) {
                    waits[side as usize].extend(&sound[at..at + 160]);
                }
                let side = side as usize;
                if at >= next[side] {
                    m.tracks[side].as_ref().unwrap().inbox.lock().unwrap().samples.append(&mut waits[side]);
                    next[side] = if uneven[side] > 0 { at + 960 + (dice.roll() * uneven[side] as f32) as usize } else { 0 };
                }
            }
            if at % 640 == 0 {
                m.collect();
                out.extend(std::iter::from_fn(|| m.next_chunk()).flat_map(|(you, _)| you));
            }
        }
        decibels(&out[15 * 16_000..], &echo[15 * 16_000..])
    }

    #[test]
    fn an_echo_that_comes_before_its_sound_is_found_all_the_same() {
        // The microphone was opened after the other side, or it stopped for a moment and lost what was said then. All that
        // it brings stands 60 ms and more before the same moment of the other side.
        for (lost, name) in [(0..1440, "opened late"), (80_000..96_000, "stalled")] {
            let left = echo_left(Side::Microphone, lost, 30, [0, 0]);
            assert!(left < -25.0, "{name}: {left} dB");
        }
    }

    #[test]
    fn a_late_echo_is_found_also_when_the_other_side_opens_late_or_stalls() {
        // The microphone is opened first, and a tap takes its time. Without help it would stay behind by that.
        for (lost, name) in [(0..2400, "opened 150 ms late"), (0..5600, "opened 350 ms late"), (0..32_000, "opened 2 s late"), (80_000..96_000, "stalled")] {
            let left = echo_left(Side::System, lost, 250, [0, 0]);
            assert!(left < -25.0, "{name}: {left} dB");
        }
    }

    #[test]
    fn an_echo_is_found_also_when_the_sound_comes_unevenly() {
        for uneven in [[1920, 0], [0, 1920], [1920, 1920]] {
            for (loses, lost) in [(Side::System, 0..5600), (Side::Microphone, 80_000..96_000)] {
                let left = echo_left(loses, lost.clone(), 200, uneven);
                assert!(left < -25.0, "{uneven:?}, {loses:?} lost {lost:?}: {left} dB");
            }
        }
    }

    #[test]
    fn however_the_devices_stutter_the_sides_stay_in_step_and_no_sound_is_lost() {
        let mut dice = Dice(7);
        let mut m = Mixer::new([Some(track()), Some(track())]);
        m.echo = Some(EchoRemover::that_gave_up()); // hands on what it gets
        // Every sample is the number of its moment. For 5 minutes a side now and then, first very often, brings nothing for
        // up to 1.5 s, and what it heard then comes late or never.
        let (mut quiet, mut late, mut calm) = ([0; 2], [vec![], vec![]], 0);
        let (mut brought, mut out): ([Vec<f32>; 2], [Vec<f32>; 2]) = Default::default();
        let mut chunks = 0;
        let mut take_out = |m: &mut Mixer, all: bool| {
            while let Some(chunk) = if all { m.last_chunk() } else { m.next_chunk() } {
                chunks += CHUNK_FRAMES;
                for (out, part) in out.iter_mut().zip([chunk.0, chunk.1]) {
                    out.extend(part.into_iter().filter(|sample| *sample != 0.0));
                }
            }
        };
        for step in 0..30_000 {
            let often = if step < 20_000 { 0.008 } else { 0.001 };
            for side in [0, 1] {
                if quiet[side] == 0 && dice.roll() < often {
                    quiet[side] = (dice.roll() * 150.0) as usize;
                }
                late[side].extend((step * 160 + 1..=(step + 1) * 160).map(|moment| moment as f32));
                if quiet[side] > 0 {
                    quiet[side] -= 1;
                    if quiet[side] == 0 && dice.roll() < 0.5 {
                        late[side].clear(); // never
                    }
                    continue;
                }
                brought[side].extend(&late[side]);
                m.tracks[side].as_ref().unwrap().inbox.lock().unwrap().samples.append(&mut late[side]);
            }
            calm = if quiet == [0; 2] { calm + 1 } else { 0 };
            if step % 4 == 0 {
                m.collect();
                let behind = m.waiting[0].len() as i64 - m.waiting[1].len() as i64;
                assert!(calm < 310 || (0..=2 * APART_FRAMES as i64).contains(&behind), "step {step}: the microphone is {behind} samples behind, 3 s after the last stop");
                take_out(&mut m, false);
                assert!(m.waiting.iter().all(|side| side.len() < MAX_LAG_FRAMES), "step {step}: nothing piles up");
            }
        }
        m.collect();
        take_out(&mut m, true);
        // Sound that comes later than 400 ms finds its place filled, so the chunks get longer than the time. Without a
        // remover they make 310 s here.
        let seconds = chunks as f64 / RATE as f64;
        assert!((299.0..320.0).contains(&seconds), "{seconds} s of chunks for 300 s");
        for side in [0, 1] {
            // The resampler waits for the sample behind the last one.
            assert!(out[side][..] == brought[side][..brought[side].len() - 1], "side {side}: all of it, in its order");
        }
    }

    /// What comes out of an hour of both sides.
    struct Hour {
        /// By how many seconds the chunks are longer than the hour.
        longer: f64,
        /// The silences that each side got: how long, and whether nobody spoke at that place.
        silences: [Vec<(usize, bool)>; 2],
        /// How far the microphone was behind the other side, from the tenth second on.
        behind: std::ops::RangeInclusive<i64>,
    }

    /// Everybody speaks for 3 s and then pauses for so long. Each side brings its sound in pieces of so many samples, each
    /// piece at random up to `late` samples too late, and `clock` samples in a million more than it should. Nothing is lost.
    fn an_hour(pause: usize, pieces: [usize; 2], late: [usize; 2], clock: [i64; 2]) -> Hour {
        let mut dice = Dice(11);
        let mut m = Mixer::new([Some(track()), Some(track())]);
        m.echo = Some(EchoRemover::that_gave_up());
        let sounds = [vec![0.1; 3 * RATE], vec![0.001; pause]].concat();
        let (mut brought, mut next, mut chunks) = ([0; 2], [0; 2], 0);
        let (mut silences, mut most, mut least) = ([vec![], vec![]], i64::MIN, i64::MAX);
        for now in (0..3600 * RATE).step_by(640) {
            let before = [0, 1].map(|side| m.waiting[side].len());
            for side in [0, 1] {
                while next[side] <= now {
                    if next[side] > 0 {
                        let from = brought[side] % (sounds.len() - pieces[side]);
                        m.waiting[side].extend_from_slice(&sounds[from..from + pieces[side]]);
                        brought[side] += pieces[side];
                    }
                    // When the piece after that is whole, and when it comes.
                    let whole = (brought[side] + pieces[side]) as i64 * 1_000_000 / (1_000_000 + clock[side]);
                    next[side] = next[side].max(whole as usize + (dice.roll() * late[side] as f32) as usize).max(1);
                }
            }
            let came = [0, 1].map(|side| m.waiting[side].len());
            m.keep_in_step(before);
            for side in [0, 1] {
                let long = m.waiting[side].len() - came[side];
                if long > 0 {
                    silences[side].push((long, m.waiting[side][before[side] + long] < QUIET));
                }
            }
            if now > 10 * RATE {
                let behind = m.waiting[0].len() as i64 - m.waiting[1].len() as i64;
                (most, least) = (most.max(behind), least.min(behind));
            }
            while m.next_chunk().is_some() {
                chunks += CHUNK_FRAMES;
            }
        }
        Hour { longer: chunks as f64 / RATE as f64 - 3600.0, silences, behind: least..=most }
    }

    #[test]
    fn sound_that_only_comes_unevenly_gets_no_silence_again_and_again() {
        let ms = |ms: usize| ms * 16;
        let cases = [
            // The pieces of the microphone and of the other side, and how late each can come.
            ([ms(11), ms(11)], [0, 0]),
            ([ms(11), ms(11)], [ms(160), 0]),
            ([ms(11), ms(11)], [0, ms(160)]),
            ([ms(60), ms(11)], [ms(120), 0]),
            ([ms(60), ms(11)], [ms(200), 0]),
            ([ms(11), ms(60)], [0, ms(120)]),
            ([ms(11), ms(60)], [0, ms(200)]),
            ([ms(60), ms(60)], [ms(120), ms(120)]),
            ([ms(60), ms(60)], [ms(200), ms(200)]),
        ];
        std::thread::scope(|threads| {
            for (pieces, late) in cases {
                threads.spawn(move || {
                    let hour = an_hour(RATE / 2, pieces, late, [0, 0]);
                    let counts = hour.silences.map(|side| side.len());
                    // A few until the microphone has found its place.
                    assert!(hour.longer.abs() < 0.5 && counts[0] <= 5 && counts[1] == 0, "pieces of {pieces:?}, up to {late:?} late: {} s longer, silences {counts:?}", hour.longer);
                });
            }
        });
    }

    #[test]
    fn clocks_that_drift_apart_get_silence_where_nobody_speaks() {
        for clock in [[-100, 0], [100, 0]] {
            for pause in [RATE / 2, 0] {
                let hour = an_hour(pause, [176, 176], [0, 0], clock);
                assert!(hour.longer.abs() < 0.5 && hour.silences.iter().flatten().count() <= 8, "{clock:?}: {} s longer, {:?}", hour.longer, hour.silences);
                if pause > 0 {
                    assert!(hour.silences.iter().flatten().all(|(_, quiet)| *quiet), "{clock:?}: {:?}", hour.silences);
                }
                // Also when somebody never pauses, the echo stays within reach.
                assert!(*hour.behind.start() > -400 && *hour.behind.end() < 3600, "{clock:?}: {:?} samples behind", hour.behind);
            }
        }
    }

    #[test]
    fn the_log_says_how_the_sides_stood_and_where_silence_went_in() {
        let mut m = Mixer::new([Some(track()), Some(track())]);
        // So many looks of 40 ms, at which these sides bring their sound.
        let go_on = |m: &mut Mixer, looks: usize, sides: &[Side]| {
            for _ in 0..looks {
                for side in sides {
                    m.tracks[*side as usize].as_ref().unwrap().inbox.lock().unwrap().samples.extend([0.1; 640]);
                }
                m.collect();
                while m.next_chunk().is_some() {}
            }
        };
        let both = [Side::Microphone, Side::System];
        go_on(&mut m, 5, &both);
        assert_eq!(m.how_in_step(), None, "nothing is held in step without a remover");

        m.echo = Some(EchoRemover::that_gave_up());
        m.waiting[0].extend([0.1; APART_FRAMES]);
        go_on(&mut m, 50, &both);
        assert_eq!(m.how_in_step().unwrap(), "microphone 100 to 100 ms behind system, silence put in: microphone 0 ms, system 0 ms");
        // System audio loses 280 ms. The silence for it is put in once, and not told again the next time.
        go_on(&mut m, 7, &[Side::Microphone]);
        go_on(&mut m, 50, &both);
        assert_eq!(m.how_in_step().unwrap(), "microphone 100 to 380 ms behind system, silence put in: microphone 0 ms, system 280 ms");
        go_on(&mut m, 50, &both);
        assert_eq!(m.how_in_step().unwrap(), "microphone 100 to 100 ms behind system, silence put in: microphone 0 ms, system 0 ms");
        // The microphone loses 1.2 s. Most of that is filled because the other side waits 400 ms and no longer.
        go_on(&mut m, 30, &[Side::System]);
        go_on(&mut m, 60, &both);
        assert_eq!(m.how_in_step().unwrap(), "microphone -440 to 100 ms behind system, silence put in: microphone 1200 ms, system 0 ms");
        // Neither side brings anything for 2 s, and time goes on without them.
        m.fed = Instant::now().checked_sub(Duration::from_secs(2)).unwrap();
        go_on(&mut m, 1, &[]);
        assert!(m.silence[0] >= 2 * RATE && m.silence[1] > RATE, "{:?} samples of silence", m.silence);
    }

    #[test]
    fn at_the_end_the_remover_keeps_nothing_of_the_microphone() {
        let mut m = Mixer::new([Some(track()), Some(track())]);
        m.remove_echo(true);
        let you: Vec<f32> = (0..2 * CHUNK_FRAMES).map(|i| 0.3 * (i as f32 * 0.2).sin()).collect();
        for (track, sound) in m.tracks.iter().zip([you.clone(), vec![0.0; you.len()]]) {
            track.as_ref().unwrap().inbox.lock().unwrap().samples = [sound, vec![0.0]].concat();
        }
        m.collect_the_rest();
        let out: Vec<f32> = std::iter::from_fn(|| m.last_chunk()).flat_map(|(you, _)| you).collect();
        let last = you.len() - HELD_BACK..you.len();
        assert!(decibels(&out[you.len()..you.len() + HELD_BACK], &you[last]).abs() < 0.5);
    }

    /// A capture whose devices do not change: the test puts the microphone's sound into the inbox. The other side stays
    /// empty. On a computer with much to do the mixer's thread can need far longer than the app would wait for it.
    fn capture(on_chunk: OnChunk) -> (AudioCapture, Arc<Mutex<Inbox>>) {
        let (mic, sys) = (track(), track());
        let inbox = mic.inbox.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let (hand_on, asked) = mpsc::channel();
        let stops = stop.clone();
        let to = Listeners { on_chunk, on_levels: Arc::new(|_, _| {}), on_hears: Arc::new(|_| {}), on_notice: Arc::new(|_| {}), removes_echo: Arc::new(|| false) };
        let (_, changes) = mpsc::channel();
        std::thread::spawn(move || mix(Mixer::new([Some(mic), Some(sys)]), &stops, &asked, &changes, &to));
        (AudioCapture { stop, hand_on, limit: Duration::from_secs(20), reports: Arc::new(Reports(Mutex::new(None))), goes_on: Mutex::new(None) }, inbox)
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
            until("the mixer", || inbox.lock().unwrap().samples.is_empty()).await;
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
    async fn a_quit_and_a_log_out_at_once_both_wait_for_the_last_words() {
        let heard = Arc::new(Mutex::new(0));
        let h = heard.clone();
        let (capture, inbox) = capture(Arc::new(move |pcm| {
            std::thread::sleep(Duration::from_millis(20));
            *h.lock().unwrap() += pcm.len() / 4;
        }));
        let current = CurrentCapture::default();
        assert!(current.begin(1.0));
        current.set(1.0, 1, capture);
        inbox.lock().unwrap().samples = vec![0.5; 4000];
        let words = || async {
            current.finish().await;
            *heard.lock().unwrap() >= 4000
        };
        assert_eq!(tokio::join!(words(), words()), (true, true));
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
        let hanging = AudioCapture { stop: Default::default(), hand_on, limit: FINISH_LIMIT, reports: Arc::new(Reports(Mutex::new(None))), goes_on: Mutex::new(None) };
        let began = Instant::now();
        hanging.finish().await;
        assert!((FINISH_LIMIT..Duration::from_secs(10)).contains(&began.elapsed()), "{:?}", began.elapsed());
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
