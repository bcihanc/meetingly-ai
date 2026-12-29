//! On-device transcription (port of electron/services/localAsr.ts): the speech worker process (asr/mod.rs) for the
//! live model, and with a second-pass model another worker that writes each finished utterance again before it goes
//! out as final (the live words stay the streaming model's). If that is slow, fails or writes what nobody said, the
//! live text goes out. Sentences that are cut by sound can have no live text; then nothing goes out.

use crate::asr::history::{BEFORE_WORDS_MS, SAMPLES_PER_MS};
use crate::asr::{refine_payload, worker_command, write_frame, FRAME_AUDIO, FRAME_FINISH, FRAME_REFINE, FRAME_START, FRAME_START_REFINE, FRAME_STOP};
use crate::asr_model::{AsrModel, RefineOptions};
use crate::i18n::{t, tv};
use crate::refine_queue::{FinalText, RefineQueue};
use crate::sound_file::SECOND_BYTES;
use crate::transcription::{SocketEvent, SocketSink, TranscriptEvent, TranscriptionSocket, Voice};
use base64::Engine as _;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

const READY_TIMEOUT: Duration = Duration::from_secs(60);
const FINISH_CHECK: Duration = Duration::from_millis(20);
/// A warm-up that takes longer hangs in the graphics driver, with almost a gigabyte of memory.
const WARM_UP_LIMIT: Duration = Duration::from_secs(60);

static LIB_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Where transcribe.cpp lives: bundled resources in an installed app, vendor/transcribe/<platform> in development.
pub fn set_native_lib_dir(dir: PathBuf) {
    let _ = LIB_DIR.set(dir);
}

pub fn native_lib_dir() -> PathBuf {
    LIB_DIR.get().cloned().unwrap_or_else(|| PathBuf::from("vendor/transcribe"))
}

/// A live worker that takes nothing for so long hangs. It is ended, and another one begins.
const HANGS: Duration = Duration::from_secs(60);
/// One that still takes sound is only slow, and catches up when the computer has time again. The sound waits for it until it
/// is this much (38 MB). Then the computer is too slow, and it is ended as well.
const MOST_WAITING: usize = 10 * 60 * SECOND_BYTES as usize;
/// When so much waits, the user reads that the text is late, until hardly anything does.
const LATE: usize = 60 * SECOND_BYTES as usize;
const CAUGHT_UP: usize = 5 * SECOND_BYTES as usize;
const LATE_CHECK: Duration = Duration::from_millis(500);

/// What a worker has not taken yet.
struct Waiting {
    bytes: usize,
    /// When it took something last, or when the first of these came.
    since: Instant,
}

/// Writes the frames to a worker, as fast as it takes them.
fn feed(frames: mpsc::Receiver<(u8, Vec<u8>)>, mut worker: impl Write, waiting: &Mutex<Waiting>) {
    for (kind, payload) in frames {
        if write_frame(&mut worker, kind, &payload).is_err() {
            break;
        }
        let mut waiting = waiting.lock().unwrap();
        waiting.bytes -= payload.len();
        waiting.since = Instant::now();
    }
}

/// A worker process: frames go to it through a writer thread, so audio capture never waits on the pipe.
pub(crate) struct Worker {
    tx: mpsc::Sender<(u8, Vec<u8>)>,
    waiting: Arc<Mutex<Waiting>>,
    child: Arc<Mutex<Child>>,
}

impl Worker {
    /// `command` makes the command from the path of this executable.
    pub(crate) fn spawn(name: &str, command: impl FnOnce(&Path) -> Command, on_line: impl Fn(Value) + Send + 'static, on_exit: impl FnOnce(i32) + Send + 'static) -> Result<Worker, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut cmd = command(&exe);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn().map_err(|e| format!("{name}: {e}"))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let (worker, frames) = Worker::of(child);
        let waiting = worker.waiting.clone();
        std::thread::spawn(move || feed(frames, stdin, &waiting));
        let waiter = worker.child.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    on_line(v);
                }
            }
            let code = waiter.lock().unwrap().wait().ok().and_then(|s| s.code()).unwrap_or(-1);
            on_exit(code);
        });
        Ok(worker)
    }

    /// With the frames that are sent to it, for `feed`.
    fn of(child: Child) -> (Worker, mpsc::Receiver<(u8, Vec<u8>)>) {
        let (tx, frames) = mpsc::channel();
        (Worker { tx, waiting: Arc::new(Mutex::new(Waiting { bytes: 0, since: Instant::now() })), child: Arc::new(Mutex::new(child)) }, frames)
    }

    pub(crate) fn send(&self, kind: u8, payload: Vec<u8>) {
        {
            let mut waiting = self.waiting.lock().unwrap();
            if waiting.bytes == 0 {
                waiting.since = Instant::now();
            }
            waiting.bytes += payload.len();
        }
        let _ = self.tx.send((kind, payload));
    }

    fn bytes_waiting(&self) -> usize {
        self.waiting.lock().unwrap().bytes
    }

    fn hangs(&self) -> bool {
        let waiting = self.waiting.lock().unwrap();
        waiting.bytes > 0 && waiting.since.elapsed() >= HANGS
    }

    pub(crate) fn kill(&self) {
        let _ = self.child.lock().unwrap().kill();
    }

    /// Ends it after this time, unless it has ended by itself.
    fn kill_after(&self, time: Duration) {
        let child = self.child.clone();
        std::thread::spawn(move || {
            std::thread::sleep(time);
            let _ = child.lock().unwrap().kill();
        });
    }

    /// Asks it to stop (it flushes the last utterance and exits), and kills it if it hangs.
    fn stop(&self) {
        self.send(FRAME_STOP, vec![]);
        self.kill_after(Duration::from_millis(1500));
    }
}

/// The start frame of a second-pass worker.
fn refine_start(refine: &RefineOptions) -> Vec<u8> {
    // A quarter of the cores (2 to 4): it only works for a moment after each utterance.
    let threads = (std::thread::available_parallelism().map(|n| n.get()).unwrap_or(8) / 4).clamp(2, 4);
    json!({ "libDir": native_lib_dir(), "modelPath": refine.model_path, "threads": threads, "backend": refine.backend }).to_string().into_bytes()
}

/// The start frame of a live worker. With `voices` it also hands on what the other side sounds like.
fn live_start(model_path: PathBuf, language: &str, refine: Option<&RefineOptions>, voices: bool) -> Vec<u8> {
    let threads = (std::thread::available_parallelism().map(|n| n.get()).unwrap_or(8) / 2).clamp(2, 4);
    let by_sound = refine.is_some_and(|r| r.by_sound);
    let mut start = json!({ "libDir": native_lib_dir(), "modelPath": model_path, "language": language, "threads": threads, "keepAudio": refine.is_some(), "bySound": by_sound });
    if voices {
        start["voices"] = json!(true);
    }
    start.to_string().into_bytes()
}

/// The first worker that a new copy of the app starts can take 16 s on a Mac, because macOS compiles the code for the
/// graphics chip. This one does it on a second of silence, so that the first meeting does not have to.
pub fn warm_up(refine: &RefineOptions) {
    let started = Instant::now();
    let on_line = |msg: Value| {
        if msg["type"] == "error" {
            crate::warn!("asr", "warming up the second pass: {}", msg["message"].as_str().unwrap_or(""));
        }
    };
    let on_exit = move |code| match code {
        0 => crate::info!("asr", "second pass warmed up in {} ms", started.elapsed().as_millis()),
        _ => crate::warn!("asr", "second pass: the warm-up stopped after {} ms (code {code})", started.elapsed().as_millis()),
    };
    match Worker::spawn("second pass", |exe| worker_command(exe, false), on_line, on_exit) {
        Ok(worker) => {
            worker.send(FRAME_START_REFINE, refine_start(refine));
            worker.send(FRAME_REFINE, refine_payload(0, &refine.language, &[0; 16_000]));
            worker.send(FRAME_STOP, vec![]);
            worker.kill_after(WARM_UP_LIMIT);
        }
        Err(e) => crate::warn!("asr", "second pass could not be warmed up: {e}"),
    }
}

/// What Whisper wrote over noise in Turkish when nobody had said it (docs/turkish-speech.md), and its spellings. Its own
/// values do not give these away.
const MADE_UP: [&str; 6] =
    ["altyazı mk", "altyazı m k", "izlediğiniz için teşekkür", "izlediğiniz için teşekkürler", "sıra sonuna kadar devam ediyor", "g bild sidde"];
/// People reach about 3 words in a second of an utterance, with its pauses. This many do not fit.
const MAX_WORDS_PER_SECOND: usize = 5;

/// The words of a text without case, punctuation and the marks of Turkish letters.
fn plain_words(text: &str) -> Vec<String> {
    let plain = |c: char| match c {
        'ı' | 'î' => 'i',
        'ş' => 's',
        'ç' => 'c',
        'ğ' => 'g',
        'ü' | 'û' => 'u',
        'ö' => 'o',
        'â' => 'a',
        c => c,
    };
    let word = |w: &str| w.chars().flat_map(char::to_lowercase).filter(|c| c.is_alphanumeric()).map(plain).collect::<String>();
    text.split_whitespace().map(word).filter(|w| !w.is_empty()).collect()
}

/// Whether the second pass of a Turkish utterance replaces its live text. Whisper sometimes writes what nobody said: a
/// known sentence, words in circles, or another alphabet. The live text then stays.
pub fn keep_refined(live: &str, refined: &str, audio_ms: u32) -> bool {
    let (heard, words) = (plain_words(live), plain_words(refined));
    if words.is_empty() {
        return false;
    }
    let made_up = MADE_UP.iter().map(|sentence| plain_words(sentence)).any(|sentence| {
        let heard_too = sentence.iter().filter(|word| heard.contains(word)).count();
        words.windows(sentence.len()).any(|part| part == sentence) && heard_too * 2 <= sentence.len()
    });
    let different = words.iter().collect::<HashSet<_>>().len();
    let circles = different * 2 <= words.len() && words.len() * 1000 > MAX_WORDS_PER_SECOND * audio_ms as usize;
    let foreign = has_foreign_letters(refined) && live.chars().any(|c| c.is_alphabetic() && is_latin(c));
    !made_up && !circles && !foreign
}

fn is_latin(c: char) -> bool {
    c <= '\u{2ff}' || ('\u{1e00}'..='\u{1eff}').contains(&c)
}

fn has_foreign_letters(text: &str) -> bool {
    text.chars().any(|c| c.is_alphabetic() && !is_latin(c))
}

/// The same for a sentence that only the gate has heard, so that there is no live text to compare with. Over a cough, a
/// keyboard or a door Whisper writes "Evet.", over laughter "Hahaha" and over a siren "Müzik". A text of one or two
/// words, also when it repeats them, therefore needs `clear` speech.
pub fn keep_unheard(refined: &str, audio_ms: u32, clear: bool) -> bool {
    let words = plain_words(refined);
    let different = words.iter().collect::<HashSet<_>>().len();
    keep_refined("", refined, audio_ms) && (clear || different > 2) && words != ["muzik"]
}

/// A single word of the second pass does not replace this many live ones: "Evet." for a sentence that was on the screen.
/// In the measured sentences it never wrote one for more than three (docs/turkish-speech.md).
const MUCH_LONGER: usize = 4;

/// Whether the text of the second pass is used. The other languages were measured without a filter, and an empty text
/// never replaces anything.
pub fn uses_refined(language: &str, live: &str, refined: &str, audio_ms: u32, clear: bool) -> bool {
    // Without live words the language says which letters to expect.
    let latin = !matches!(language, "ar" | "bg" | "hi" | "ja" | "ko" | "ru" | "uk" | "zh");
    if live.is_empty() && latin && has_foreign_letters(refined) {
        return false;
    }
    // Chinese and Japanese have no spaces between words.
    if !matches!(language, "zh" | "ja") && plain_words(refined).len() == 1 && plain_words(live).len() >= MUCH_LONGER {
        return false;
    }
    match language {
        "tr" if live.is_empty() => keep_unheard(refined, audio_ms, clear),
        "tr" => keep_refined(live, refined, audio_ms),
        _ => true,
    }
}

/// What the live worker has said about the sentences of one side, in ms since the first sound that it was given.
#[derive(Clone, Copy, Default)]
struct Side {
    /// The end of the last finished sentence.
    ended: u64,
    /// The beginning of the open one. Only known when sentences are cut by sound.
    began: Option<u64>,
}

pub struct LocalAsrSocket {
    language: String,
    model: Arc<AsrModel>,
    refine: Option<RefineOptions>,
    /// Somebody wants to know what the other side sounds like (live_names.rs).
    voices: bool,
    sink: SocketSink,
    child: Mutex<Option<Worker>>,
    refiner: Mutex<Option<Worker>>,
    refiner_ready: Arc<AtomicBool>,
    ready: Arc<AtomicBool>,
    closed_by_us: Arc<AtomicBool>,
    /// The live worker has given out everything it heard before `finish_speech`.
    finished: AtomicBool,
    /// How much sound the live worker was given, as samples of each side.
    given: AtomicU64,
    /// The user reads that the text is late.
    late: AtomicBool,
    /// The words of each side's unfinished sentence, in the order the sentences began, and the ms of sound that the
    /// worker had heard when there were words. It can be far behind the sound that it was given.
    live: Mutex<Vec<(u8, String, u64)>>,
    sides: Mutex<HashMap<u8, Side>>,
    /// The sides on which somebody is speaking, with words or without. Only known when sentences are cut by sound.
    speaking: Mutex<HashSet<u8>>,
    /// Held while something that the live worker wrote is taken in, so that the end finds a sentence live, waiting or
    /// handed on, and never in between. True once `hand_on_live` has given everything out.
    given_out: Mutex<bool>,
    queue: OnceLock<Arc<RefineQueue>>,
    utterances: Mutex<(u64, u64, u64)>,
}

fn channel_name(c: u8) -> String {
    if c == 0 { "you".into() } else { "them".into() }
}

impl LocalAsrSocket {
    pub fn new(language: String, model: Arc<AsrModel>, refine: Option<RefineOptions>, voices: bool, sink: SocketSink) -> Arc<LocalAsrSocket> {
        let me = Arc::new(LocalAsrSocket {
            language,
            model,
            refine,
            voices,
            sink,
            child: Mutex::new(None),
            refiner: Mutex::new(None),
            refiner_ready: Arc::new(AtomicBool::new(false)),
            ready: Arc::new(AtomicBool::new(false)),
            closed_by_us: Arc::new(AtomicBool::new(false)),
            finished: AtomicBool::new(false),
            given: AtomicU64::new(0),
            late: AtomicBool::new(false),
            live: Mutex::default(),
            sides: Mutex::default(),
            speaking: Mutex::default(),
            given_out: Mutex::new(false),
            queue: OnceLock::new(),
            utterances: Mutex::new((0, 0, 0)),
        });
        let weak = Arc::downgrade(&me);
        let _ = me.queue.set(RefineQueue::new(Arc::new(move |f: FinalText, refined| {
            if let Some(me) = weak.upgrade() {
                me.emit_final(f, refined);
            }
        })));
        me
    }

    fn queue(&self) -> &Arc<RefineQueue> {
        self.queue.get().expect("queue")
    }

    /// The lock guards no more than its flag, so a listener that panicked under it does no harm to the lines after.
    fn turn(&self) -> MutexGuard<'_, bool> {
        self.given_out.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn live_text(&self, channel: u8) -> String {
        self.live.lock().unwrap().iter().find(|(side, ..)| *side == channel).map(|(_, text, _)| text.clone()).unwrap_or_default()
    }

    fn given_ms(&self) -> u64 {
        self.given.load(Ordering::SeqCst) / SAMPLES_PER_MS as u64
    }

    /// Without words the side has no unfinished sentence.
    fn set_live(&self, channel: u8, text: &str, heard_ms: u64) {
        let mut live = self.live.lock().unwrap();
        match live.iter_mut().find(|(side, ..)| *side == channel) {
            Some((_, words, _)) => *words = text.into(),
            None => live.push((channel, text.into(), heard_ms)),
        }
        live.retain(|(_, words, _)| !words.is_empty());
    }

    fn on_message(self: &Arc<Self>, msg: Value, ready_tx: &Mutex<Option<tokio::sync::oneshot::Sender<Result<(), String>>>>) {
        match msg["type"].as_str().unwrap_or("") {
            "ready" => {
                self.ready.store(true, Ordering::SeqCst);
                if let Some(tx) = ready_tx.lock().unwrap().take() {
                    let _ = tx.send(Ok(()));
                }
            }
            "partial" => {
                let given_out = self.turn();
                if *given_out {
                    return;
                }
                let channel = msg["channel"].as_u64().unwrap_or(1) as u8;
                self.set_live(channel, msg["text"].as_str().unwrap_or(""), msg["heard"].as_u64().unwrap_or(0));
                self.emit_partial(channel);
            }
            "speaking" => {
                let channel = msg["channel"].as_u64().unwrap_or(1) as u8;
                self.sides.lock().unwrap().entry(channel).or_default().began = msg["from"].as_u64();
                self.speaking.lock().unwrap().insert(channel);
            }
            "final" => {
                let given_out = self.turn();
                if *given_out {
                    return;
                }
                let channel = msg["channel"].as_u64().unwrap_or(1) as u8;
                self.set_live(channel, "", 0);
                let audio: Option<Vec<i16>> = msg["audio"].as_str().and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok()).map(|bytes| bytes.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect());
                let f = FinalText { channel, text: msg["text"].as_str().unwrap_or("").to_string(), speech_final: msg["speechFinal"] == true, clear: msg["clear"] == true, from: msg["from"].as_u64().unwrap_or(0), to: msg["to"].as_u64().unwrap_or(0) };
                self.sides.lock().unwrap().insert(channel, Side { ended: f.to, began: None });
                // Before the second pass, so that a name can be there as soon as the words are.
                if let (Some(audio), true, 1) = (&audio, self.voices, channel) {
                    let sound = audio.iter().map(|x| f32::from(*x) / 32_768.0).collect();
                    (self.sink)(SocketEvent::Voice(Voice { from: f.from as f64, to: f.to as f64, sound }));
                }
                self.on_final(f, audio);
                // Only now: until here somebody still spoke, and from here on the sentence waits, or is out.
                self.speaking.lock().unwrap().remove(&channel);
            }
            "finished" => self.finished.store(true, Ordering::SeqCst),
            "error" => {
                let message = msg["message"].as_str().unwrap_or("speech recognition failed").to_string();
                if let Some(tx) = ready_tx.lock().unwrap().take() {
                    let _ = tx.send(Err(message.clone()));
                }
                (self.sink)(SocketEvent::Error(message));
            }
            "log" => crate::info!("asr", "{}", msg["message"].as_str().unwrap_or("")),
            _ => {}
        }
    }

    /// The second pass starts next to the live model; until it is ready, utterances go out as the live model wrote them.
    fn start_refiner(self: &Arc<Self>, refine: &RefineOptions) {
        let weak = Arc::downgrade(self);
        let weak_exit = weak.clone();
        let ready = self.refiner_ready.clone();
        let worker = Worker::spawn(
            "second pass",
            |exe| worker_command(exe, false),
            move |msg| {
                let Some(me) = weak.upgrade() else { return };
                match msg["type"].as_str().unwrap_or("") {
                    "ready" => ready.store(true, Ordering::SeqCst),
                    "refined" => me.on_refined(&msg),
                    "error" => crate::warn!("asr", "second pass: {}", msg["message"].as_str().unwrap_or("")),
                    "log" => crate::info!("asr", "{}", msg["message"].as_str().unwrap_or("")),
                    _ => {}
                }
            },
            move |code| {
                let Some(me) = weak_exit.upgrade() else { return };
                me.refiner_ready.store(false, Ordering::SeqCst);
                *me.refiner.lock().unwrap() = None;
                if !me.closed_by_us.load(Ordering::SeqCst) {
                    crate::warn!("asr", "second pass stopped (code {code}); utterances go out as transcribed live");
                }
                me.queue().flush();
            },
        );
        match worker {
            Ok(w) => {
                w.send(FRAME_START_REFINE, refine_start(refine));
                *self.refiner.lock().unwrap() = Some(w);
                self.give_up_refiner_after(READY_TIMEOUT);
            }
            Err(e) => crate::warn!("asr", "second pass could not start: {e}"),
        }
    }

    /// A worker that is not ready by then will not be: nothing waits for it any longer, and it gets no more sound.
    fn give_up_refiner_after(self: &Arc<Self>, limit: Duration) {
        let weak = Arc::downgrade(self);
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(limit).await;
            let Some(me) = weak.upgrade().filter(|me| !me.refiner_ready.load(Ordering::SeqCst)) else { return };
            let Some(worker) = me.refiner.lock().unwrap().take() else { return };
            crate::warn!("asr", "second pass was not ready after {} s, so it is stopped", limit.as_secs());
            worker.kill();
            me.queue().flush();
        });
    }

    fn on_refined(&self, msg: &Value) {
        self.utterances.lock().unwrap().2 += msg["ms"].as_u64().unwrap_or(0);
        let id = msg["id"].as_u64().unwrap_or(0) as u32;
        let Some(FinalText { text: live, clear, .. }) = self.queue().waiting(id) else { return }; // too late
        let (text, audio_ms) = (msg["text"].as_str().unwrap_or(""), msg["audioMs"].as_u64().unwrap_or(0) as u32);
        let keep = uses_refined(self.refine.as_ref().map_or("", |r| &r.language), &live, text, audio_ms, clear);
        if !keep && !text.is_empty() {
            crate::info!("asr", "second pass: a text that nobody said was refused");
        }
        self.queue().resolve(id, if keep { text } else { "" });
    }

    fn on_final(self: &Arc<Self>, f: FinalText, audio: Option<Vec<i16>>) {
        self.utterances.lock().unwrap().0 += 1;
        let refiner_ready = self.refiner_ready.load(Ordering::SeqCst) && self.refiner.lock().unwrap().is_some();
        let (Some(refine), Some(audio)) = (self.refine.as_ref(), audio.filter(|a| !a.is_empty())) else {
            self.queue().flush();
            return self.emit_final(f, false);
        };
        let channel = f.channel;
        // While the second worker starts, words go out at once. A sentence without any can only wait: the worker has it in
        // its pipe and may be ready in time. Then so does what comes behind it on its side.
        let starting = !refiner_ready && self.refiner.lock().unwrap().is_some();
        let waits = f.text.is_empty() || self.queue().has_wordless(Some(channel));
        if !refiner_ready && !(starting && waits) {
            if !starting {
                self.queue().flush();
            }
            return self.queue().pass(f);
        }
        let id = if starting && !f.text.is_empty() { self.queue().hold_behind(f) } else { self.queue().hold(f) };
        match self.refiner.lock().unwrap().as_ref() {
            Some(w) => w.send(FRAME_REFINE, refine_payload(id, &refine.language, &audio)),
            None => self.queue().resolve(id, ""),
        }
        self.emit_partial(channel);
    }

    /// Tells that the text is late, and then when it no longer is. That can be in a pause, in which no more sound comes. Apart,
    /// because whoever brings the sound has no time.
    fn tell_late(self: &Arc<Self>) {
        crate::warn!("asr", "the live worker is a minute behind");
        let me = Arc::downgrade(self);
        tauri::async_runtime::spawn(async move {
            let tell = |late| me.upgrade().map(|me| (me.sink)(SocketEvent::Late(late)));
            tell(true);
            loop {
                tokio::time::sleep(LATE_CHECK).await;
                let Some(me) = me.upgrade() else { return };
                // None: it was ended, and the session has heard of that.
                let Some(waiting) = me.child.lock().unwrap().as_ref().map(Worker::bytes_waiting) else { return };
                if waiting <= CAUGHT_UP {
                    break me.late.store(false, Ordering::SeqCst);
                }
            }
            crate::info!("asr", "the live worker has caught up");
            tell(false);
        });
    }

    fn emit_final(&self, f: FinalText, refined: bool) {
        if refined {
            self.utterances.lock().unwrap().1 += 1;
        }
        let wordless = f.text.is_empty();
        if !wordless {
            (self.sink)(SocketEvent::Transcript(TranscriptEvent { text: f.text.clone(), is_final: true, speech_final: f.speech_final, confidence: 1.0, channel: Some(channel_name(f.channel)), from: Some(f.from as f64), to: Some(f.to as f64), ..Default::default() }));
        }
        // The view clears a side's live words on a final: show what is still in progress there again. Of a sentence
        // without words it must forget those that the live model has taken back.
        if wordless || !self.live_text(f.channel).is_empty() || !self.queue().waiting_text(f.channel).is_empty() {
            self.emit_partial(f.channel);
        }
    }

    /// A channel's live words, after any of its finished text still being written again. Empty when the model has taken
    /// them back.
    fn emit_partial(&self, channel: u8) {
        let waiting = self.queue().waiting_text(channel);
        let text = [waiting, self.live_text(channel)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
        (self.sink)(SocketEvent::Transcript(TranscriptEvent { text, confidence: 1.0, channel: Some(channel_name(channel)), ..Default::default() }));
    }
}

#[async_trait::async_trait]
impl TranscriptionSocket for Arc<LocalAsrSocket> {
    fn is_open(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }

    fn stereo(&self) -> bool {
        true
    }

    async fn connect(&self) -> Result<(), String> {
        let sink = self.sink.clone();
        let id = self.model.on_progress(move |p| sink(SocketEvent::Progress(p)));
        let path = self.model.ensure().await;
        self.model.off_progress(id);
        let model_path = path?;
        if self.closed_by_us.load(Ordering::SeqCst) {
            return Err("stopped".into());
        }
        let (tx, rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
        let ready_tx = Arc::new(Mutex::new(Some(tx)));
        let me = self.clone();
        let rt = ready_tx.clone();
        let exit_me = Arc::downgrade(self);
        let exit_tx = ready_tx.clone();
        let worker = Worker::spawn(
            "speech recognition",
            |exe| worker_command(exe, true),
            move |msg| me.on_message(msg, &rt),
            move |code| {
                let Some(me) = exit_me.upgrade() else { return };
                let was_ready = me.ready.swap(false, Ordering::SeqCst);
                me.speaking.lock().unwrap().clear();
                *me.child.lock().unwrap() = None;
                if !was_ready {
                    if let Some(tx) = exit_tx.lock().unwrap().take() {
                        let _ = tx.send(Err(tv("The speech engine stopped unexpectedly (code {code}).", &[("code", code.to_string())])));
                    }
                }
                (me.sink)(SocketEvent::Close { code, reason: "speech worker exited".into(), by_us: me.closed_by_us.load(Ordering::SeqCst) });
            },
        )?;
        worker.send(FRAME_START, live_start(model_path, &self.language, self.refine.as_ref(), self.voices));
        *self.child.lock().unwrap() = Some(worker);
        match tokio::time::timeout(READY_TIMEOUT, rx).await {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(e))) => return Err(e),
            Ok(Err(_)) => return Err(t("The speech engine stopped unexpectedly (code {code}).").replace("{code}", "?")),
            Err(_) => {
                if let Some(w) = self.child.lock().unwrap().take() {
                    w.kill();
                }
                return Err(t("The speech model took too long to start."));
            }
        }
        if let Some(refine) = &self.refine {
            self.start_refiner(refine);
        }
        Ok(())
    }

    fn send_audio(&self, pcm16: &[u8]) {
        if !self.ready.load(Ordering::SeqCst) {
            return;
        }
        // Whole stereo frames only (16-bit L/R pairs).
        let even = pcm16.len() - pcm16.len() % 4;
        let mut child = self.child.lock().unwrap();
        let Some(w) = child.as_ref() else { return };
        let (hangs, waiting) = (w.hangs(), w.bytes_waiting() + even);
        if hangs || waiting > MOST_WAITING {
            crate::warn!("asr", "the live worker {}, so another one begins", if hangs { "takes no sound" } else { "is ten minutes behind" });
            // The session hears of its end, tells the user, and opens the next one.
            return child.take().into_iter().for_each(|w| w.kill());
        }
        self.given.fetch_add(even as u64 / 4, Ordering::SeqCst);
        w.send(FRAME_AUDIO, pcm16[..even].to_vec());
        if waiting > LATE && !self.late.swap(true, Ordering::SeqCst) {
            self.tell_late();
        }
    }

    async fn finish_speech(&self, limit: Duration) {
        let began = Instant::now();
        if let Some(w) = self.child.lock().unwrap().as_ref().filter(|_| self.ready.load(Ordering::SeqCst)) {
            w.send(FRAME_FINISH, vec![]);
        }
        // In this order: the live worker's last sentences wait for their second pass before it says that it is finished.
        let working = || (self.ready.load(Ordering::SeqCst) && !self.finished.load(Ordering::SeqCst)) || self.queue().size() > 0;
        while working() && !self.closed_by_us.load(Ordering::SeqCst) && began.elapsed() < limit {
            tokio::time::sleep(FINISH_CHECK).await;
        }
        crate::info!("asr", "last words after {} ms", began.elapsed().as_millis());
    }

    fn hears_speech(&self) -> bool {
        !self.speaking.lock().unwrap().is_empty() || self.queue().has_wordless(None)
    }

    fn flush(&self) {
        self.queue().flush();
    }

    fn hand_on_live(&self) {
        let mut given_out = self.turn();
        *given_out = true;
        // A sentence that has begun to wait since the flush comes before the words after it.
        self.queue().flush();
        let live = std::mem::take(&mut *self.live.lock().unwrap());
        let sides = std::mem::take(&mut *self.sides.lock().unwrap());
        let to = self.given_ms();
        for (channel, text, had_words) in live {
            let side = sides.get(&channel).copied().unwrap_or_default();
            // The sentence goes on until now. It began when the worker says, or a little before it had words.
            let from = side.began.unwrap_or(had_words.saturating_sub(BEFORE_WORDS_MS as u64)).max(side.ended).min(to);
            self.emit_final(FinalText { channel, text, speech_final: true, clear: false, from, to }, false);
        }
    }

    fn close(&self) {
        self.closed_by_us.store(true, Ordering::SeqCst);
        self.ready.store(false, Ordering::SeqCst);
        let (n, refined, ms) = *self.utterances.lock().unwrap();
        if n > 0 {
            crate::info!("asr", "second pass: {refined} of {n} utterances, {} ms average", if refined > 0 { ms / refined } else { 0 });
        }
        if let Some(r) = self.refiner.lock().unwrap().take() {
            r.stop();
        }
        if let Some(c) = self.child.lock().unwrap().take() {
            c.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr_model::ASR_MODEL;
    #[cfg(unix)]
    use std::process::Command;

    /// An engine without its workers: the tests write what those would. Finished sentences land in the list.
    fn engine(on_final: impl Fn(&str) + Send + Sync + 'static) -> (Arc<LocalAsrSocket>, Arc<Mutex<Vec<String>>>) {
        engine_with(None, on_final)
    }

    fn engine_with(refine: Option<RefineOptions>, on_final: impl Fn(&str) + Send + Sync + 'static) -> (Arc<LocalAsrSocket>, Arc<Mutex<Vec<String>>>) {
        let out = Arc::new(Mutex::new(vec![]));
        let list = out.clone();
        let sink: SocketSink = Arc::new(move |event| {
            if let SocketEvent::Transcript(e) = event {
                if e.is_final {
                    on_final(&e.text);
                    list.lock().unwrap().push(format!("{}: {}", e.channel.unwrap(), e.text));
                }
            }
        });
        (LocalAsrSocket::new("en-US".into(), AsrModel::new(std::env::temp_dir(), &ASR_MODEL), refine, false, sink), out)
    }

    impl LocalAsrSocket {
        fn writes(self: &Arc<Self>, kind: &str, channel: u8, text: &str) {
            self.on_message(json!({ "type": kind, "channel": channel, "text": text, "speechFinal": true }), &Mutex::new(None));
        }

        fn ends(self: &Arc<Self>) {
            self.flush();
            self.hand_on_live();
        }
    }

    #[test]
    fn at_the_end_the_live_words_go_on_once_in_the_order_they_began() {
        let (asr, out) = engine(|_| {});
        asr.writes("partial", 1, "And who");
        asr.writes("partial", 0, "Can you");
        asr.writes("partial", 1, "And who owns it");
        asr.ends();
        assert_eq!(*out.lock().unwrap(), ["them: And who owns it", "you: Can you"]);
        // The worker finishes these sentences when it is told to stop. They are in the meeting already.
        asr.writes("partial", 1, "And who owns it then");
        asr.writes("final", 1, "And who owns it then?");
        asr.ends();
        assert_eq!(out.lock().unwrap().len(), 2, "{out:?}");
    }

    #[tokio::test]
    async fn a_sentence_in_its_second_pass_goes_before_the_live_words_after_it() {
        let (asr, out) = engine(|_| {});
        asr.writes("partial", 0, "Yes");
        asr.queue().hold(FinalText { channel: 1, text: "It is forty.".into(), speech_final: true, ..Default::default() });
        asr.writes("partial", 1, "And who");
        asr.ends();
        assert_eq!(*out.lock().unwrap(), ["them: It is forty.", "you: Yes", "them: And who"]);

        // One that ends right after the flush.
        let (asr, out) = engine(|_| {});
        asr.flush();
        asr.queue().hold(FinalText { channel: 1, text: "It is forty.".into(), speech_final: true, ..Default::default() });
        asr.writes("partial", 1, "And who");
        asr.hand_on_live();
        assert_eq!(*out.lock().unwrap(), ["them: It is forty.", "them: And who"]);
    }

    #[test]
    fn only_what_is_live_at_the_end_goes_on() {
        let (asr, out) = engine(|_| {});
        // Finished; and taken back by the model, which then has no words at all.
        asr.writes("partial", 1, "We ship");
        asr.writes("final", 1, "We ship in May.");
        asr.writes("partial", 0, "Uh");
        asr.writes("partial", 0, "");
        asr.ends();
        assert_eq!(*out.lock().unwrap(), ["them: We ship in May."]);
    }

    #[test]
    fn the_end_waits_for_a_sentence_that_the_worker_is_just_finishing() {
        let (started, has_started) = std::sync::mpsc::channel();
        let started = Mutex::new(started);
        let (asr, out) = engine(move |_| {
            let _ = started.lock().unwrap().send(());
            std::thread::sleep(Duration::from_millis(100));
        });
        asr.writes("partial", 1, "We ship in");
        let worker = asr.clone();
        let reader = std::thread::spawn(move || worker.writes("final", 1, "We ship in May."));
        has_started.recv().unwrap();
        asr.ends(); // Finish saves the meeting right after this
        assert_eq!(*out.lock().unwrap(), ["them: We ship in May."]);
        reader.join().unwrap();
    }

    /// Every event of an engine that hands on what the other side sounds like, or does not.
    fn sounding(refine: Option<RefineOptions>, voices: bool) -> (Arc<LocalAsrSocket>, Arc<Mutex<Vec<String>>>) {
        let out = Arc::new(Mutex::new(vec![]));
        let list = out.clone();
        let sink: SocketSink = Arc::new(move |event| {
            list.lock().unwrap().push(match event {
                SocketEvent::Voice(voice) => format!("{} to {}: {:?}", voice.from, voice.to, voice.sound),
                SocketEvent::Transcript(e) => format!("{} {}", e.is_final, e.text),
                _ => "something else".into(),
            });
        });
        (LocalAsrSocket::new("en-US".into(), AsrModel::new(std::env::temp_dir(), &ASR_MODEL), refine, voices, sink), out)
    }

    #[tokio::test]
    async fn what_the_other_side_sounds_like_is_handed_on_before_its_words_when_somebody_wants_it() {
        // 0.5 and -1.
        let sentence = |channel: u8, text: &str| json!({ "type": "final", "channel": channel, "text": text, "speechFinal": true, "clear": true, "audio": "AEAAgA==", "from": 1000, "to": 2500 });
        for second_model in [false, true] {
            let says = |voices| {
                let (asr, out) = sounding(turkish().filter(|_| second_model), voices);
                for (channel, text) in [(1, "We ship in May."), (0, "Good."), (1, "")] {
                    asr.on_message(sentence(channel, text), &Mutex::new(None));
                }
                asr.on_message(json!({ "type": "final", "channel": 1, "text": "Without a sound.", "speechFinal": true, "from": 3000, "to": 4000 }), &Mutex::new(None));
                let out = out.lock().unwrap().clone();
                out
            };
            let (with, without) = (says(true), says(false));
            let voice = "1000 to 2500: [0.5, -1.0]";
            assert_eq!(with.iter().position(|e| e == voice), Some(0));
            assert_eq!(with.iter().filter(|e| *e == voice).count(), 2, "{with:?}");
            assert_eq!(with.into_iter().filter(|e| e != voice).collect::<Vec<_>>(), without, "nothing else changes");
        }
    }

    #[test]
    fn a_worker_hears_of_voices_only_when_somebody_is_saved() {
        let start = |refine: Option<&RefineOptions>, voices| serde_json::from_slice::<Value>(&live_start("model".into(), "tr-TR", refine, voices)).unwrap();
        for refine in [None, turkish()] {
            let (mut with, without) = (start(refine.as_ref(), true), start(refine.as_ref(), false));
            assert_eq!(without.as_object().unwrap().keys().collect::<Vec<_>>(), ["bySound", "keepAudio", "language", "libDir", "modelPath", "threads"]);
            assert_eq!(with.as_object_mut().unwrap().remove("voices"), Some(json!(true)));
            assert_eq!(with, without);
        }
    }

    /// Each finished sentence with its times.
    type Placed = Arc<Mutex<Vec<(String, Option<f64>, Option<f64>)>>>;

    #[cfg(unix)]
    fn placed(refine: Option<RefineOptions>) -> (Arc<LocalAsrSocket>, Placed) {
        let out = Placed::default();
        let list = out.clone();
        let sink: SocketSink = Arc::new(move |event| {
            if let SocketEvent::Transcript(e) = event {
                assert!(e.is_final || (e.from, e.to) == (None, None), "live words have no place yet");
                if e.is_final {
                    list.lock().unwrap().push((e.text, e.from, e.to));
                }
            }
        });
        (LocalAsrSocket::new("tr-TR".into(), AsrModel::new(std::env::temp_dir(), &ASR_MODEL), refine, false, sink), out)
    }

    #[cfg(unix)]
    impl LocalAsrSocket {
        fn says(self: &Arc<Self>, msg: Value) {
            self.on_message(msg, &Mutex::new(None));
        }

        /// The live worker takes in sound of this length.
        fn is_given(self: &Arc<Self>, ms: usize) {
            self.child.lock().unwrap().get_or_insert_with(|| Worker::of(Command::new("true").spawn().unwrap()).0);
            self.ready.store(true, Ordering::SeqCst);
            self.send_audio(&vec![0; ms * 16 * 4]);
            self.child.lock().unwrap().as_ref().unwrap().waiting.lock().unwrap().bytes = 0; // this one takes it at once
        }
    }

    #[cfg(unix)]
    fn at(text: &str, from: u64, to: u64) -> (String, Option<f64>, Option<f64>) {
        (text.into(), Some(from as f64), Some(to as f64))
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_sentence_keeps_its_place_through_the_second_pass() {
        let (asr, out) = placed(turkish());
        let sentence = |text: &str, from: u64| json!({ "type": "final", "channel": 1, "text": text, "speechFinal": true, "clear": true, "audio": "AAAAAA==", "from": from, "to": from + 1500 });
        asr.says(sentence("merhaba", 1000)); // no second worker
        let frames = with_refiner(&asr);
        for (text, from) in [("", 4000), ("tamam cuma", 6000), ("olur", 8000)] {
            asr.says(sentence(text, from));
        }
        let ids: Vec<u32> = frames.try_iter().map(|(_, p)| u32::from_le_bytes([p[0], p[1], p[2], p[3]])).collect();
        for (id, text) in ids.iter().zip(["Cuma olur mu?", "Tamam, cuma."]) {
            asr.on_refined(&json!({ "id": id, "text": text, "ms": 600, "audioMs": 1500 }));
        }
        asr.ends(); // the last one is not written again
        assert_eq!(*out.lock().unwrap(), [at("merhaba", 1000, 2500), at("Cuma olur mu?", 4000, 5500), at("Tamam, cuma.", 6000, 7500), at("olur", 8000, 9500)]);
    }

    #[cfg(unix)]
    #[test]
    fn words_that_are_still_being_spoken_end_where_the_sound_does() {
        let live = |asr: &Arc<LocalAsrSocket>, channel: u8, text: &str, heard: u64| asr.says(json!({ "type": "partial", "channel": channel, "text": text, "heard": heard }));
        let ended = |asr: &Arc<LocalAsrSocket>, from: u64, to: u64| asr.says(json!({ "type": "final", "channel": 1, "text": "We ship.", "speechFinal": true, "from": from, "to": to }));

        // The worker has told when somebody began to speak, and the first words came later. Since then it was lost.
        let (asr, out) = placed(None);
        asr.is_given(20_000);
        ended(&asr, 3000, 5000);
        asr.says(json!({ "type": "speaking", "channel": 1, "from": 14_000 }));
        live(&asr, 1, "And who", 20_000);
        asr.is_given(3000);
        live(&asr, 1, "And who owns it", 23_000);
        asr.speaking.lock().unwrap().clear();
        asr.ends();
        assert_eq!(out.lock().unwrap()[1..], [at("And who owns it", 14_000, 23_000)]);

        // It has not told. The words began a little before they were written, and not in the sentence before them.
        for (last_end, from) in [(5000, 8000), (9400, 9400)] {
            let (asr, out) = placed(None);
            asr.is_given(10_000);
            ended(&asr, 3000, last_end);
            live(&asr, 0, "Uh", 9800);
            live(&asr, 0, "", 9900); // taken back
            live(&asr, 1, "And who", 10_000);
            asr.is_given(60_000);
            live(&asr, 0, "Yes", 70_000);
            asr.is_given(500);
            asr.ends();
            assert_eq!(out.lock().unwrap()[1..], [at("And who", from, 70_500), at("Yes", 68_000, 70_500)]);
        }

        // A sentence that was cut goes on where the cut is.
        let (asr, out) = placed(None);
        asr.is_given(30_000);
        asr.says(json!({ "type": "speaking", "channel": 1, "from": 1000 }));
        ended(&asr, 1000, 28_000);
        asr.says(json!({ "type": "speaking", "channel": 1, "from": 28_200 }));
        live(&asr, 1, "And who", 30_000);
        asr.ends();
        assert_eq!(out.lock().unwrap()[1..], [at("And who", 28_200, 30_000)]);

        // The worker still catches up with the sound that has waited for it.
        let (asr, out) = placed(None);
        asr.is_given(60_000);
        live(&asr, 1, "And who", 9000);
        asr.ends();
        assert_eq!(*out.lock().unwrap(), [at("And who", 7000, 60_000)]);
    }

    #[test]
    fn a_text_that_the_second_model_made_up_is_refused() {
        assert!(keep_refined("herkes egün aydın", "Herkese günaydın.", 1500));
        assert!(!keep_refined("teklifi cuma günü gönderiyoruz", "", 2000));
        assert!(!keep_refined("teklifi cuma günü gönderiyoruz", " ... ", 2000), "nothing but dots");

        // Whisper writes these over noise, in any spelling.
        for made_up in ["İzlediğiniz için teşekkür ederim.", "IZLEDIGINIZ ICIN TESEKKUR EDERIM", "Bu videoyu izlediğiniz için teşekkür ederim.", "İzlediğiniz için teşekkürler.", "Altyazı M.K.", "ALTYAZI M. K.", "Altyazı M.K. Altyazı M.K."] {
            assert!(!keep_refined("hı hı", made_up, 900), "{made_up}");
            assert!(!keep_refined("yaptığı telefon görüşmesinden sonra", made_up, 2500), "{made_up}");
        }
        // Behind words that were said, too: the live text has those.
        assert!(!keep_refined("teklifi cuma günü gönderiyoruz", "Teklifi cuma günü gönderiyoruz. Altyazı M.K.", 4000));
    }

    #[test]
    fn a_sentence_that_the_live_model_heard_too_is_kept() {
        for live in ["izlediğiniz için teşekkür ederim", "Izlediginiz icin tesekur ederim", "sunumu izlediğiniz için teşekkürler"] {
            assert!(keep_refined(live, "İzlediğiniz için teşekkür ederim.", 2500), "{live}");
        }
        assert!(!keep_refined("teşekkür mü", "İzlediğiniz için teşekkür ederim.", 2500), "one word of it is not enough");
        assert!(!keep_refined("altyazı", "Altyazı M.K.", 2000), "half of it is not most of it");
        // Words of such a sentence in another one, and longer ones that only begin like them.
        assert!(keep_refined("altyazi emkevi dosyasını yolla", "Altyazı MKV dosyasını yolla.", 2500));
        assert!(keep_refined("alt yazı mı kaldı", "Altyazı mı kaldı?", 2000));
        assert!(keep_refined("altyazılar ne zaman hazır olur", "Altyazılar ne zaman hazır olur?", 2500));
        assert!(keep_refined("tesekur ederim toplantı için", "Teşekkür ederim toplantı için.", 2500));
        assert!(keep_refined("altyazı dosyasını yollar mısın", "Altyazı dosyasını yollar mısın?", 2500));
    }

    #[test]
    fn one_word_does_not_replace_a_whole_sentence() {
        let sentence = "teklifi cuma günü gönderiyoruz fiyat da kırk iki bin lira";
        for language in ["tr", "en", "ko"] {
            assert!(!uses_refined(language, sentence, "Evet.", 6000, true), "{language}");
            assert!(uses_refined(language, "e e evet", "Evet.", 900, true), "{language}: a stammer");
        }
        assert!(uses_refined("tr", sentence, "Teklifi cuma günü gönderiyoruz.", 6000, true), "shorter is not wrong by itself");
        assert!(uses_refined("ja", "見 積 も り は 金 曜 日", "見積もりは金曜日です。", 2000, true), "written without spaces");
    }

    #[test]
    fn a_text_that_runs_in_circles_is_refused_when_nobody_can_speak_that_fast() {
        let circles = "ve bu da bir şey ".repeat(20);
        assert!(!keep_refined("ve bu da bir", &circles, 4000));
        assert!(!keep_refined("ve bu da bir", &format!("Önce teklifi konuştuk, {circles}"), 4000), "also after real words");
        assert!(!keep_refined("evet", &"evet ".repeat(40), 3000));
        // People do repeat themselves.
        assert!(keep_refined("evet evet evet evet", "Evet, evet, evet, evet.", 2500));
        assert!(keep_refined("tamam", &"tamam ".repeat(12), 6000));
        // And speak fast without going in circles: never seen, but no reason to throw words away.
        assert!(keep_refined("a", "Bir iki üç dört beş altı yedi sekiz dokuz on on bir on iki.", 2000));
    }

    #[test]
    fn a_text_in_another_alphabet_is_refused_when_the_live_words_are_in_latin_letters() {
        assert!(!keep_refined("tatlı", "Сладкий.", 1500));
        assert!(!keep_refined("sahadaki ekip", "sahательki ekip", 1500), "in the middle of a word");
        assert!(!keep_refined("ilk oynadığın", "Aigu真 Wayansı ama", 2000));
        assert!(keep_refined("сладкий", "Сладкий.", 1500), "the live model hears it, too");
        assert!(keep_refined("kafede hala kar var", "Kâğıt, façade, naïve, Łódź, release’i ve %20.", 4000));
    }

    #[cfg(unix)]
    #[test]
    fn a_worker_that_hangs_is_killed_after_its_time() {
        let (hanging, _) = Worker::of(Command::new("sleep").arg("30").spawn().unwrap());
        hanging.kill_after(Duration::from_millis(200));
        assert!(hanging.child.lock().unwrap().try_wait().unwrap().is_none(), "not at once");
        let began = Instant::now();
        while hanging.child.lock().unwrap().try_wait().unwrap().is_none() {
            assert!(began.elapsed() < Duration::from_secs(5), "it still runs");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A live worker that takes sound only when the test says so. For every second of it, it says the number of that second.
    #[cfg(unix)]
    struct MadeUp {
        asr: Arc<LocalAsrSocket>,
        takes: mpsc::Sender<()>,
        child: Arc<Mutex<Child>>,
        said: Arc<Mutex<Vec<String>>>,
        /// What the session hears of being late.
        told: Arc<Mutex<Vec<bool>>>,
    }

    #[cfg(unix)]
    struct Takes(mpsc::Receiver<()>, std::sync::Weak<LocalAsrSocket>);

    #[cfg(unix)]
    impl Write for Takes {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.len() == SECOND_BYTES as usize {
                let (Ok(()), Some(asr)) = (self.0.recv(), self.1.upgrade()) else { return Err(std::io::ErrorKind::BrokenPipe.into()) };
                asr.writes("final", 1, &i16::from_le_bytes([bytes[0], bytes[1]]).to_string());
            }
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[cfg(unix)]
    impl MadeUp {
        fn new() -> MadeUp {
            let (said, told) = (Arc::<Mutex<Vec<String>>>::default(), Arc::<Mutex<Vec<bool>>>::default());
            let (words, late) = (said.clone(), told.clone());
            let sink: SocketSink = Arc::new(move |event| match event {
                SocketEvent::Transcript(e) if e.is_final => words.lock().unwrap().push(e.text),
                SocketEvent::Late(is_late) => late.lock().unwrap().push(is_late),
                _ => {}
            });
            let asr = LocalAsrSocket::new("en-US".into(), AsrModel::new(std::env::temp_dir(), &ASR_MODEL), None, false, sink);
            let (worker, frames) = Worker::of(Command::new("sleep").arg("60").spawn().unwrap());
            let (takes, speed) = mpsc::channel();
            let (to, waiting, child) = (Takes(speed, Arc::downgrade(&asr)), worker.waiting.clone(), worker.child.clone());
            std::thread::spawn(move || feed(frames, to, &waiting));
            *asr.child.lock().unwrap() = Some(worker);
            asr.ready.store(true, Ordering::SeqCst);
            MadeUp { asr, takes, child, said, told }
        }

        /// The second with this number is said.
        fn hears(&self, second: i16) {
            self.asr.send_audio(&second.to_le_bytes().repeat(SECOND_BYTES as usize / 2));
        }

        /// How many seconds wait. None when the worker was ended.
        fn waiting(&self) -> Option<usize> {
            self.asr.child.lock().unwrap().as_ref().map(|worker| worker.bytes_waiting() / SECOND_BYTES as usize)
        }

        /// The computer has time for so many seconds of sound.
        fn takes(&self, seconds: usize) {
            let left = self.waiting().unwrap() - seconds;
            (0..seconds).for_each(|_| self.takes.send(()).unwrap());
            let began = Instant::now();
            while self.waiting().unwrap() > left {
                assert!(began.elapsed() < Duration::from_secs(30));
                std::thread::sleep(Duration::from_micros(50));
            }
        }

        /// It has taken nothing for a minute and a second.
        fn a_minute_goes_by(&self) {
            let long_ago = Instant::now().checked_sub(HANGS + Duration::from_secs(1)).unwrap();
            self.asr.child.lock().unwrap().as_ref().unwrap().waiting.lock().unwrap().since = long_ago;
        }

        /// The session then tells the user, and opens the next engine.
        fn was_ended(&self) -> bool {
            self.waiting().is_none() && self.child.lock().unwrap().wait().unwrap().code().is_none()
        }

        async fn hears_of(&self, late: &[bool]) {
            crate::session::tests::until("what the user reads", || *self.told.lock().unwrap() == late).await;
        }
    }

    #[cfg(unix)]
    impl Drop for MadeUp {
        fn drop(&mut self) {
            let mut child = self.child.lock().unwrap();
            let _ = (child.kill(), child.wait());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_live_worker_that_takes_nothing_for_a_minute_is_ended() {
        let w = MadeUp::new();
        // Nothing was there to take, so that says nothing.
        w.a_minute_goes_by();
        // All that was said while it started comes at once, and it has not looked at it yet.
        (1..=61).for_each(|second| w.hears(second));
        assert_eq!(w.waiting(), Some(61));
        // It takes something in the last moment.
        w.a_minute_goes_by();
        w.takes(1);
        w.hears(62);
        assert_eq!(w.waiting(), Some(61));
        w.a_minute_goes_by();
        w.hears(63);
        assert!(w.was_ended());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_live_worker_that_is_slow_for_two_minutes_catches_up_without_a_lost_word() {
        let w = MadeUp::new();
        for second in 1..=130 {
            w.hears(second);
            if second % 2 == 0 {
                w.takes(1);
            }
            if second == 110 {
                assert!(w.told.lock().unwrap().is_empty(), "less than a minute late");
            }
        }
        w.hears_of(&[true]).await;
        // The computer has time again.
        for second in 131..=140 {
            w.hears(second);
            w.takes(3);
        }
        assert_eq!(w.waiting(), Some(45));
        tokio::time::sleep(LATE_CHECK * 2).await;
        assert_eq!(*w.told.lock().unwrap(), [true], "it is still late");
        // Also in a pause, in which no sound comes.
        w.takes(45);
        w.hears_of(&[true, false]).await;
        assert_eq!(*w.said.lock().unwrap(), (1..=140).map(|second| second.to_string()).collect::<Vec<_>>());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_live_worker_that_is_too_slow_for_ever_is_ended_when_ten_minutes_wait() {
        let w = MadeUp::new();
        let mut second = 0;
        while w.waiting().is_some() {
            second += 1;
            assert!(second < 2000);
            w.hears(second);
            if second % 2 == 0 && w.waiting().is_some() {
                w.takes(1);
            }
        }
        assert!(w.was_ended());
        assert_eq!((second, w.said.lock().unwrap().len()), (1200, 599), "ten minutes of twenty");
        w.hears_of(&[true]).await;
    }

    fn turkish() -> Option<RefineOptions> {
        Some(RefineOptions { model_path: "whisper.gguf".into(), language: "tr".into(), backend: 2, by_sound: true })
    }

    #[tokio::test]
    async fn the_live_text_goes_on_for_a_refused_one_and_only_in_turkish() {
        let made_up = json!("Altyazı M.K.");
        let wait = |asr: &Arc<LocalAsrSocket>| asr.queue().hold(FinalText { channel: 1, text: "Teklifi cuma günü yolluyoruz.".into(), speech_final: true, ..Default::default() });
        let (asr, out) = engine_with(turkish(), |_| {});
        for text in [made_up.clone(), json!("Teklifi cuma günü gönderiyoruz."), json!("")] {
            let id = wait(&asr);
            asr.on_refined(&json!({ "id": id, "text": text, "ms": 600, "audioMs": 2500 }));
        }
        assert_eq!(*out.lock().unwrap(), ["them: Teklifi cuma günü yolluyoruz.", "them: Teklifi cuma günü gönderiyoruz.", "them: Teklifi cuma günü yolluyoruz."]);
        assert_eq!(asr.utterances.lock().unwrap().1, 1, "one of three was written again");

        // Other languages go on as they are.
        let (asr, out) = engine_with(Some(RefineOptions { language: "en".into(), ..turkish().unwrap() }), |_| {});
        let id = wait(&asr);
        asr.on_refined(&json!({ "id": id, "text": made_up, "ms": 600, "audioMs": 2500 }));
        assert_eq!(*out.lock().unwrap(), ["them: Altyazı M.K."]);
    }

    #[test]
    fn a_short_answer_that_only_the_gate_heard_needs_clear_speech() {
        // Whisper writes these over coughs, keyboards, doors and sirens.
        for text in ["Evet.", "Teşekkürler.", "Hı hı.", "Köh, köh, köh.", "Çık. Çık. Çık. Çık.", "O, o, o."] {
            assert!(keep_unheard(text, 1500, true) && !keep_unheard(text, 1500, false), "{text}");
        }
        assert!(keep_unheard("Teklifi cuma günü gönderiyoruz.", 2500, false), "nobody coughs a sentence");
        for (text, why) in [("", "empty"), ("...", "no words"), ("Altyazı M.K.", "made up"), ("Müzik", "what a siren is called in subtitles"), ("[Müzik]", "the same")] {
            assert!(!keep_unheard(text, 1500, true), "{why}");
        }
        assert!(keep_unheard("Müzik nerede?", 1500, true));
        // Another alphabet, in every language that is written in Latin letters.
        for (language, text, used) in [("tr", "Сладкий чай готов.", false), ("tr", "sahательki ekip geldi", false), ("de", "Сладкий чай готов.", false), ("ru", "Сладкий чай готов.", true), ("ja", "こんにちは、元気ですか。", true), ("tr", "Kâğıt, façade ve %20.", true)] {
            assert_eq!(uses_refined(language, "", text, 2500, true), used, "{language}: {text}");
        }
        assert!(uses_refined("de", "guten tag", "Сладкий чай готов.", 2500, true), "with live words the other languages stay as they were measured");
    }

    /// What the live worker says of a sentence that was cut by sound.
    fn cut(asr: &Arc<LocalAsrSocket>, channel: u8, text: &str) {
        asr.on_message(json!({ "type": "final", "channel": channel, "text": text, "speechFinal": true, "clear": true, "audio": "AAAAAA==" }), &Mutex::new(None));
    }

    /// A second pass whose work the test does. Gives the ids of the sentences that it gets.
    #[cfg(unix)]
    fn with_refiner(asr: &Arc<LocalAsrSocket>) -> mpsc::Receiver<(u8, Vec<u8>)> {
        let (worker, frames) = Worker::of(Command::new("true").spawn().unwrap());
        *asr.refiner.lock().unwrap() = Some(worker);
        asr.refiner_ready.store(true, Ordering::SeqCst);
        frames
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_sentence_without_live_words_comes_with_the_second_pass_in_its_place() {
        let (asr, out) = engine_with(turkish(), |_| {});
        let frames = with_refiner(&asr);
        asr.writes("speaking", 1, "");
        assert!(asr.hears_speech(), "somebody speaks, although there are no words");
        cut(&asr, 1, "");
        cut(&asr, 1, "tamam cuma");
        assert!(asr.hears_speech() && out.lock().unwrap().is_empty());
        let ids: Vec<u32> = frames.try_iter().map(|(_, p)| u32::from_le_bytes([p[0], p[1], p[2], p[3]])).collect();
        assert_eq!(ids.len(), 2, "both go to the second pass");
        asr.on_refined(&json!({ "id": ids[0], "text": "Cuma olur mu?", "ms": 600, "audioMs": 1500 }));
        assert!(!asr.hears_speech(), "the other one has words");
        asr.on_refined(&json!({ "id": ids[1], "text": "Tamam, cuma.", "ms": 600, "audioMs": 1500 }));
        assert_eq!(*out.lock().unwrap(), ["them: Cuma olur mu?", "them: Tamam, cuma."]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_sentence_without_live_words_leaves_no_trace_when_the_second_pass_does_not_write_it() {
        let shown = Arc::new(Mutex::new(vec![]));
        let log = shown.clone();
        let sink: SocketSink = Arc::new(move |event| {
            if let SocketEvent::Transcript(e) = event {
                log.lock().unwrap().push((e.is_final, e.text));
            }
        });
        let new = || LocalAsrSocket::new("tr-TR".into(), AsrModel::new(std::env::temp_dir(), &ASR_MODEL), turkish(), false, sink.clone());
        // There is none, or not yet. The words that the model took back at the end go away.
        let asr = new();
        asr.writes("partial", 1, "eh");
        asr.writes("speaking", 1, "");
        cut(&asr, 1, "");
        assert!(!asr.hears_speech());
        assert_eq!(std::mem::take(&mut *shown.lock().unwrap()), [(false, "eh".into()), (false, String::new())]);
        // It refuses it, or is too late.
        let asr = new();
        let frames = with_refiner(&asr);
        cut(&asr, 1, "");
        asr.on_message(json!({ "type": "final", "channel": 1, "text": "", "speechFinal": true, "clear": false, "audio": "AAAAAA==" }), &Mutex::new(None));
        cut(&asr, 0, "");
        let ids: Vec<u32> = frames.try_iter().map(|(_, p)| u32::from_le_bytes([p[0], p[1], p[2], p[3]])).collect();
        for (id, text) in [(ids[0], "Altyazı M.K."), (ids[1], "Evet.")] {
            asr.on_refined(&json!({ "id": id, "text": text, "ms": 600, "audioMs": 1500 }));
        }
        let began = Instant::now();
        asr.finish_speech(Duration::from_millis(300)).await;
        assert!((300..1500).contains(&began.elapsed().as_millis()), "it waits for the other one, and no longer than its limit");
        asr.ends();
        assert!(!asr.hears_speech() && asr.queue().size() == 0);
        assert!(shown.lock().unwrap().iter().all(|(is_final, text)| !is_final && text.is_empty()), "{shown:?}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn while_the_second_worker_starts_a_sentence_without_live_words_waits_for_it() {
        let (asr, out) = engine_with(turkish(), |_| {});
        let frames = with_refiner(&asr);
        asr.refiner_ready.store(false, Ordering::SeqCst); // macOS compiles
        cut(&asr, 1, "Merhaba");
        assert_eq!(*out.lock().unwrap(), ["them: Merhaba"], "words need not wait");
        cut(&asr, 1, "");
        cut(&asr, 0, "Evet");
        assert_eq!(*out.lock().unwrap(), ["them: Merhaba", "you: Evet"], "nor those of the other side");
        cut(&asr, 1, "tamam cuma");
        assert_eq!((out.lock().unwrap().len(), asr.hears_speech()), (2, true), "but the lines of one side keep their order");
        // It is ready, and has the two in its pipe.
        asr.refiner_ready.store(true, Ordering::SeqCst);
        let ids: Vec<u32> = frames.try_iter().map(|(_, p)| u32::from_le_bytes([p[0], p[1], p[2], p[3]])).collect();
        assert_eq!(ids.len(), 2);
        for (id, text) in ids.iter().zip(["Cuma olur mu?", "Tamam, cuma."]) {
            asr.on_refined(&json!({ "id": id, "text": text, "ms": 600, "audioMs": 1500 }));
        }
        assert_eq!(out.lock().unwrap()[2..], ["them: Cuma olur mu?", "them: Tamam, cuma."]);

        // Four wait at most. When the oldest is given up, what came behind it need not wait any longer.
        let (asr, out) = engine_with(turkish(), |_| {});
        let _frames = with_refiner(&asr);
        asr.refiner_ready.store(false, Ordering::SeqCst);
        for (side, text) in [(1, ""), (1, "tamam cuma"), (0, ""), (0, ""), (0, "")] {
            assert!(out.lock().unwrap().is_empty());
            cut(&asr, side, text);
        }
        assert_eq!(*out.lock().unwrap(), ["them: tamam cuma"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn many_sentences_while_the_second_worker_starts_keep_their_order() {
        let one_side = vec![(1, ""), (1, "a"), (1, "b"), (1, "c"), (1, "d"), (1, "e")];
        let two_sides = vec![(1, ""), (0, ""), (0, ""), (0, ""), (1, "a"), (1, "b")];
        for (said, heard) in [(one_side, vec!["them: a", "them: b", "them: c", "them: d", "them: e"]), (two_sides, vec!["them: a", "them: b"])] {
            let (asr, out) = engine_with(turkish(), |_| {});
            let _frames = with_refiner(&asr);
            asr.refiner_ready.store(false, Ordering::SeqCst);
            for (side, text) in said {
                cut(&asr, side, text);
            }
            assert_eq!(*out.lock().unwrap(), heard);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_second_worker_that_never_gets_ready_is_given_up() {
        let (asr, out) = engine_with(turkish(), |_| {});
        let (worker, _) = Worker::of(Command::new("sleep").arg("30").spawn().unwrap());
        let hanging = worker.child.clone();
        *asr.refiner.lock().unwrap() = Some(worker);
        asr.give_up_refiner_after(Duration::from_millis(100));
        cut(&asr, 1, "");
        cut(&asr, 1, "tamam cuma");
        assert!(out.lock().unwrap().is_empty() && asr.hears_speech());
        for _ in 0..200 {
            if asr.refiner.lock().unwrap().is_none() && !asr.hears_speech() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!hanging.lock().unwrap().wait().unwrap().success(), "it was stopped");
        // Nothing waits any more, neither these nor what comes now.
        assert_eq!(*out.lock().unwrap(), ["them: tamam cuma"]);
        cut(&asr, 1, "");
        cut(&asr, 1, "olur");
        assert!(!asr.hears_speech());
        assert_eq!(*out.lock().unwrap(), ["them: tamam cuma", "them: olur"]);
        // One that is ready in time stays.
        let _frames = with_refiner(&asr);
        asr.give_up_refiner_after(Duration::ZERO);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(asr.refiner.lock().unwrap().is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn finish_does_not_wait_longer_for_a_worker_that_still_starts() {
        let (asr, out) = engine_with(turkish(), |_| {});
        let _frames = with_refiner(&asr);
        asr.refiner_ready.store(false, Ordering::SeqCst);
        cut(&asr, 1, "");
        cut(&asr, 1, "tamam cuma");
        let began = Instant::now();
        asr.finish_speech(Duration::from_millis(300)).await;
        assert!((300..1500).contains(&began.elapsed().as_millis()));
        asr.ends();
        assert_eq!(*out.lock().unwrap(), ["them: tamam cuma"]);
        // Without any worker there is nothing to wait for.
        let (asr, out) = engine_with(turkish(), |_| {});
        cut(&asr, 1, "");
        cut(&asr, 1, "tamam cuma");
        assert_eq!((asr.queue().size(), out.lock().unwrap().len()), (0, 1));
    }

    /// How long `finish_speech` took, while `during` plays the workers on their own thread.
    async fn finishing(asr: &Arc<LocalAsrSocket>, limit: u64, during: impl FnOnce(&Arc<LocalAsrSocket>) + Send + 'static) -> u128 {
        let (workers, began) = (asr.clone(), Instant::now());
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            during(&workers);
        });
        asr.finish_speech(Duration::from_millis(limit)).await;
        let took = began.elapsed().as_millis();
        tokio::task::spawn_blocking(move || thread.join().unwrap()).await.unwrap();
        took
    }

    #[tokio::test]
    async fn finishing_waits_for_both_workers() {
        let (asr, out) = engine_with(turkish(), |_| {});
        asr.ready.store(true, Ordering::SeqCst);
        asr.writes("partial", 1, "Teklifi cuma günü");
        let took = finishing(&asr, 5000, |asr| {
            asr.writes("partial", 1, "Teklifi cuma günü yolluyoruz");
            asr.writes("partial", 1, "");
            let id = asr.queue().hold(FinalText { channel: 1, text: "Teklifi cuma günü yolluyoruz".into(), speech_final: true, ..Default::default() });
            asr.writes("finished", 0, "");
            std::thread::sleep(Duration::from_millis(200));
            asr.on_refined(&json!({ "id": id, "text": "Teklifi cuma günü gönderiyoruz.", "ms": 200, "audioMs": 2500 }));
        })
        .await;
        assert!((300..2000).contains(&took), "{took} ms");
        asr.ends();
        assert_eq!(*out.lock().unwrap(), ["them: Teklifi cuma günü gönderiyoruz."], "once, and written by the better model");
    }

    #[tokio::test]
    async fn finishing_ends_at_its_limit_when_the_engine_goes_or_when_it_is_closed() {
        // The computer is too slow: what is live goes on, as without the wait.
        let (asr, out) = engine(|_| {});
        asr.ready.store(true, Ordering::SeqCst);
        asr.writes("partial", 1, "We ship in");
        let took = finishing(&asr, 400, |_| {}).await;
        assert!((400..1500).contains(&took), "{took} ms");
        asr.ends();
        assert_eq!(*out.lock().unwrap(), ["them: We ship in"]);

        // The live worker stops by itself.
        let (asr, _) = engine(|_| {});
        asr.ready.store(true, Ordering::SeqCst);
        let took = finishing(&asr, 5000, |asr| asr.ready.store(false, Ordering::SeqCst)).await;
        assert!(took < 1500, "{took} ms");

        // The X, while the second pass still works.
        let (asr, _) = engine(|_| {});
        asr.ready.store(true, Ordering::SeqCst);
        asr.queue().hold(FinalText { channel: 1, text: "It is forty.".into(), speech_final: true, ..Default::default() });
        let took = finishing(&asr, 5000, |asr| asr.close()).await;
        assert!(took < 1500, "{took} ms");

        // An engine that is not ready, or not any more, has nothing to finish.
        let (asr, _) = engine(|_| {});
        let began = Instant::now();
        asr.finish_speech(Duration::from_secs(5)).await;
        assert!(began.elapsed() < Duration::from_millis(500));
    }
}
