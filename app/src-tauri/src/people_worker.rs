//! Who speaks when in a sound, and what each voice is like. The model (pyannote community-1 through the speakrs crate,
//! on Core ML) runs in a child process, this same executable started with `--people-worker`: a crash in it must not take
//! the app along. The process is started when something is to be heard and killed after a minute without work. When the
//! app is gone it ends by itself, whatever it is doing. Event: "ready", when the model has been downloaded.
//!
//! Parent → worker, framed as for the speech worker (asr/mod.rs):
//!   7 start   JSON { model }   the folder of PEOPLE_MODEL
//!   8 listen  16 kHz mono signed 16-bit
//! Worker → parent: one JSON object per line on stdout:
//!   {"type":"heard","turns":[[from,to,voice]],"prints":[[number]]}   the answer to `listen`
//!   {"type":"log","message"} | {"type":"error","message"}   after an error the worker has ended
//!
//! A voice print is sensitive personal data. It goes through the pipe to the app, and never into a log line or a file.

use crate::asr::history::SAMPLES_PER_MS;
use crate::asr::read_frame;
use crate::asr_model::{Download, SetModel};
use crate::events::Events;
use crate::local_asr::Worker;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

/// Its kind and what it holds.
type Frame = (u8, Vec<u8>);
const FRAME_START: u8 = 7;
const FRAME_LISTEN: u8 = 8;

/// The model looks at 10 s at once. In a shorter sound that is filled up with silence it recognises nobody, so the sound
/// is repeated instead (docs/turkish-speakers.md).
const SHORTEST: usize = 10_000 * SAMPLES_PER_MS;
/// The other side's channel is exactly zero while nobody speaks there, and the model then hears people who do not exist.
/// Evenly spread up to this it is a noise of -75 dBFS. A louder one mends that as well, but covers somebody who speaks
/// quietly (docs/turkish-speakers.md).
const NOISE: f32 = 0.000308;
const REST_AFTER: Duration = Duration::from_secs(60);
/// In seconds. The model has a bundle of its own for sounds up to 30, 45, 60, 90 and 120 s, and longer ones need another
/// file. A sentence takes the first, a meeting can take any.
const LENGTHS: [usize; 5] = [10, 40, 55, 80, 130];
/// A worker that needs longer than this and a tenth of the sound's length hangs. The first time on a Mac the system
/// prepares the models, which took 34 s.
const LIMIT: Duration = Duration::from_secs(180);

/// Somebody speaks, in ms from the beginning of the sound.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Turn {
    pub from: f64,
    pub to: f64,
    /// Its place in `Voices::prints`.
    pub voice: usize,
}

/// The voices of a sound, numbered in the order in which they begin to speak. No two speak at the same time: the one that
/// the model is more sure of has the turn.
#[derive(Clone, Default, PartialEq)]
pub struct Voices {
    pub turns: Vec<Turn>,
    /// What each voice is like: 256 numbers of length 1, which `alike` compares.
    pub prints: Vec<Vec<f32>>,
}

/// Without the prints, so that they cannot get into a log line.
impl std::fmt::Debug for Voices {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{} voices, {:?}", self.prints.len(), self.turns)
    }
}

impl Voices {
    /// From turns with any numbers. A voice without a print cannot be told from the others, so it is left out.
    fn numbered(turns: impl IntoIterator<Item = Turn>, print: impl Fn(usize) -> Option<Vec<f32>>) -> Voices {
        let (mut voices, mut numbers) = (Voices::default(), vec![]);
        for turn in turns {
            let known = numbers.iter().position(|n| *n == turn.voice);
            let Some(voice) = known.or_else(|| {
                voices.prints.push(print(turn.voice)?);
                numbers.push(turn.voice);
                Some(numbers.len() - 1)
            }) else {
                continue;
            };
            voices.turns.push(Turn { voice, ..turn });
        }
        voices
    }

    /// Without what lies behind this moment.
    fn until(self, end: f64) -> Voices {
        let turns = self.turns.iter().filter(|turn| turn.from < end).map(|turn| Turn { to: turn.to.min(end), ..*turn });
        Voices::numbered(turns, |voice| self.prints.get(voice).cloned())
    }

    /// How long each voice speaks between two moments, in ms, the longest first.
    pub fn speaking(&self, from: f64, to: f64) -> Vec<(usize, f64)> {
        let mut times: Vec<(usize, f64)> = (0..self.prints.len()).map(|voice| (voice, 0.0)).collect();
        for turn in &self.turns {
            times[turn.voice].1 += (turn.to.min(to) - turn.from.max(from)).max(0.0);
        }
        times.retain(|(_, time)| *time > 0.0);
        times.sort_by(|a, b| b.1.total_cmp(&a.1));
        times
    }
}

/// How much two voice prints are the same voice: 1 for the same print, about 0 for two people.
pub fn alike(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

/// Tells voices apart, in 16 kHz mono sound.
#[async_trait::async_trait]
pub trait Ear: Send + Sync {
    /// Whether it can be asked now.
    fn is_ready(&self) -> bool;
    /// Everybody who speaks in it.
    async fn people(&self, sound: Vec<f32>) -> Result<Voices, String>;
    /// The voice that speaks longest in it. None when nobody is heard.
    async fn print(&self, sound: Vec<f32>) -> Result<Option<Vec<f32>>, String>;
}

/// Whether this computer can tell people apart. The models are compiled for Core ML of macOS 15, and only an Apple chip
/// is fast enough.
pub fn is_possible() -> bool {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        use objc2_foundation::{NSOperatingSystemVersion, NSProcessInfo};
        NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(NSOperatingSystemVersion { majorVersion: 15, minorVersion: 0, patchVersion: 0 })
    }
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    false
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Line {
    Heard { turns: Vec<(f64, f64, usize)>, prints: Vec<Vec<f32>> },
    Log { message: String },
    Error { message: String },
}

type MakeCommand = Box<dyn Fn(&Path) -> Command + Send + Sync>;

/// The worker process, as the app sees it. One sound at a time, the others wait.
pub struct PeopleWorker {
    /// Whether this computer can do it at all.
    possible: bool,
    pub events: Events,
    model: Arc<SetModel>,
    command: MakeCommand,
    rest_after: Duration,
    running: Arc<tokio::sync::Mutex<Option<Running>>>,
    jobs: Arc<AtomicU64>,
    prefetched: AtomicBool,
}

struct Running {
    worker: Worker,
    /// Its answers. Closed when it has ended.
    lines: UnboundedReceiver<Line>,
}

/// It has nothing to save, so it is always ended this way.
impl Drop for Running {
    fn drop(&mut self) {
        self.worker.kill();
    }
}

impl PeopleWorker {
    pub fn new(model: Arc<SetModel>) -> PeopleWorker {
        PeopleWorker::with(model, Box::new(worker_command), REST_AFTER)
    }

    fn with(model: Arc<SetModel>, command: MakeCommand, rest_after: Duration) -> PeopleWorker {
        PeopleWorker { possible: is_possible(), events: Events::default(), model, command, rest_after, running: Default::default(), jobs: Default::default(), prefetched: Default::default() }
    }

    /// Makes it ready in the background, once: the first meeting should wait neither for the download nor for macOS,
    /// which prepares the models for its chip the first time, and again after an update.
    pub fn prefetch(self: &Arc<Self>, on_download: impl Fn(Download) + Send + Sync + 'static) {
        if !self.possible || self.prefetched.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            if let Err(e) = me.get_ready(&on_download).await {
                crate::warn!("people", "not ready: {e}");
                me.prefetched.store(false, Ordering::SeqCst);
            }
        });
    }

    async fn get_ready(&self, on_download: &(impl Fn(Download) + Send + Sync)) -> Result<(), String> {
        if !self.model.is_ready() {
            let result = self.model.ensure(|percent| on_download(Download::Percent(percent))).await;
            on_download(result.clone().map_or_else(Download::Failed, |()| Download::Ready));
            result?;
            crate::info!("people", "model downloaded");
            self.events.emit("ready", &Value::Null);
        }
        for seconds in LENGTHS {
            self.listen(&vec![0.0; seconds * 1000 * SAMPLES_PER_MS]).await?;
        }
        // It holds more than a gigabyte now, and the first meeting can be hours away.
        *self.running.lock().await = None;
        Ok(())
    }

    fn start(&self) -> Result<Running, String> {
        let (tx, lines) = unbounded_channel();
        let on_line = move |line| match serde_json::from_value(line) {
            Ok(Line::Log { message }) => crate::info!("people", "{message}"),
            Ok(line) => drop(tx.send(line)),
            // Without what was wrong with it, which can be a number of a voice print.
            Err(_) => drop(tx.send(Line::Error { message: "the answer cannot be read".into() })),
        };
        let worker = Worker::spawn("people", &self.command, on_line, |code| crate::info!("people", "the worker has ended (code {code})"))?;
        worker.send(FRAME_START, json!({ "model": self.model.dir() }).to_string().into_bytes());
        Ok(Running { worker, lines })
    }

    /// The voices of a sound. One shorter than SHORTEST has turns behind its end, where it was repeated.
    async fn listen(&self, sound: &[f32]) -> Result<Voices, String> {
        if sound.is_empty() {
            return Err("there is no sound".into());
        }
        if !self.model.is_ready() {
            return Err("the model is not here".into());
        }
        let mut running = self.running.lock().await;
        let job = self.jobs.fetch_add(1, Ordering::SeqCst) + 1;
        // Taken out until it has answered: one that failed, or for whose answer nobody has waited, is not used again.
        let mut worker = match running.take().filter(|r| !r.lines.is_closed()) {
            Some(worker) => worker,
            None => self.start()?,
        };
        let mut pcm = Vec::with_capacity(sound.len() * 2);
        for x in sound {
            pcm.extend_from_slice(&((x * 32768.0).round() as i16).to_le_bytes());
        }
        worker.worker.send(FRAME_LISTEN, pcm);
        let limit = LIMIT + Duration::from_millis((sound.len() / SAMPLES_PER_MS / 10) as u64);
        let (turns, prints) = match tokio::time::timeout(limit, worker.lines.recv()).await {
            Ok(Some(Line::Heard { turns, prints })) => (turns, prints),
            Ok(Some(Line::Error { message } | Line::Log { message })) => return Err(message),
            Ok(None) => return Err("the worker has stopped".into()),
            Err(_) => return Err(format!("no answer after {} s", limit.as_secs())),
        };
        *running = Some(worker);
        drop(running);
        self.rest_after(job);
        Ok(Voices { turns: turns.into_iter().map(|(from, to, voice)| Turn { from, to, voice }).collect(), prints })
    }

    /// Ends the worker after a while when this job was its last.
    fn rest_after(&self, job: u64) {
        let (running, jobs, time) = (self.running.clone(), self.jobs.clone(), self.rest_after);
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(time).await;
            end_after(job, &running, &jobs).await;
        });
    }
}

/// Ends the worker, unless it has had work after this job.
async fn end_after(job: u64, running: &tokio::sync::Mutex<Option<Running>>, jobs: &AtomicU64) {
    let mut running = running.lock().await;
    if jobs.load(Ordering::SeqCst) == job {
        *running = None;
    }
}

#[async_trait::async_trait]
impl Ear for PeopleWorker {
    fn is_ready(&self) -> bool {
        self.possible && self.model.is_ready()
    }

    async fn people(&self, sound: Vec<f32>) -> Result<Voices, String> {
        let started = Instant::now();
        let ms = sound.len() as f64 / SAMPLES_PER_MS as f64;
        let voices = self.listen(&sound).await?.until(ms);
        crate::info!("people", "{} voices in {:.0} s of sound, after {} ms", voices.prints.len(), ms / 1000.0, started.elapsed().as_millis());
        Ok(voices)
    }

    async fn print(&self, sound: Vec<f32>) -> Result<Option<Vec<f32>>, String> {
        let mut voices = self.listen(&sound).await?;
        let longest = voices.speaking(0.0, f64::MAX).first().map(|(voice, _)| *voice);
        Ok(longest.map(|voice| voices.prints.swap_remove(voice)))
    }
}

fn worker_command(exe: &Path) -> Command {
    let mut command = Command::new(exe);
    command.arg("--people-worker").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    command
}

/// What hears in the worker process.
trait Hearing {
    /// At least SHORTEST samples.
    fn hear(&mut self, sound: &[f32]) -> Result<Voices, String>;
}

/// The `--people-worker` process.
pub fn worker_main() {
    serve(frames_of_the_app(), &mut std::io::stdout().lock(), speakrs_model::load);
}

/// What the app sends. A thread of its own reads it and ends the process when the app is gone, also while the model
/// computes or hangs.
fn frames_of_the_app() -> Receiver<Frame> {
    extern "C" {
        fn _exit(code: std::ffi::c_int) -> !;
    }
    let (tx, frames) = channel();
    std::thread::spawn(move || {
        let mut input = std::io::stdin().lock();
        while let Ok(Some(frame)) = read_frame(&mut input) {
            let _ = tx.send(frame);
        }
        // `exit` would first take down what the model still works with: that crashed once in five tries.
        unsafe { _exit(0) }
    });
    frames
}

/// The worker's main loop, until there are no more frames or something fails.
fn serve<H: Hearing>(frames: impl IntoIterator<Item = Frame>, out: &mut impl Write, load: impl Fn(&Path) -> Result<H, String>) {
    let mut post = |line: Line| {
        let _ = serde_json::to_writer(&mut *out, &line);
        let _ = writeln!(out);
        let _ = out.flush();
    };
    let mut model = None;
    for (kind, payload) in frames {
        let started = Instant::now();
        let result = match (kind, model.as_mut()) {
            (FRAME_START, _) => {
                let start: Value = serde_json::from_slice(&payload).unwrap_or_default();
                load(Path::new(start["model"].as_str().unwrap_or_default())).map(|loaded| {
                    model = Some(loaded);
                    Line::Log { message: format!("model ready in {} ms", started.elapsed().as_millis()) }
                })
            }
            (FRAME_LISTEN, Some(model)) => {
                let mut sound: Vec<f32> = payload.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect();
                drop(payload);
                if sound.len() < SHORTEST {
                    sound = sound.iter().copied().cycle().take(SHORTEST).collect();
                }
                add_noise(&mut sound);
                model.hear(&sound).map(|voices| Line::Heard { turns: voices.turns.iter().map(|t| (t.from, t.to, t.voice)).collect(), prints: voices.prints })
            }
            _ => break,
        };
        match result {
            Ok(line) => post(line),
            Err(message) => return post(Line::Error { message }),
        }
    }
}

/// Puts a noise under the sound that nobody can hear, always the same one, so that the same sound gets the same answer.
fn add_noise(sound: &mut [f32]) {
    let mut state = 1u32;
    for x in sound {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        *x += (state as f32 / u32::MAX as f32 * 2.0 - 1.0) * NOISE;
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod speakrs_model {
    use super::{Hearing, Turn, Voices};
    use speakrs::{CoreMlSegmentationBatch, ExecutionMode, OwnedDiarizationPipeline, PipelineBuilder, RuntimeConfig};
    use std::path::Path;

    impl Hearing for OwnedDiarizationPipeline {
        fn hear(&mut self, sound: &[f32]) -> Result<Voices, String> {
            let heard = self.run(sound).map_err(|e| e.to_string())?;
            let voices = heard.speaker_centroids();
            let number = |label: &str| voices.iter().position(|voice| voice.label == label);
            // `voices.len()` has no print.
            let turns = heard.exclusive_segments.iter().map(|s| Turn { from: s.start * 1000.0, to: s.end * 1000.0, voice: number(&s.speaker).unwrap_or(voices.len()) });
            Ok(Voices::numbered(turns, |voice| voices.get(voice).map(|v| v.embedding.clone())))
        }
    }

    pub fn load(model: &Path) -> Result<OwnedDiarizationPipeline, String> {
        // In batches of 64 windows, the default, it takes up to 4.6 GB, one by one 1.6 GB, for the same result.
        let runtime = RuntimeConfig::default().with_coreml_segmentation_batch(CoreMlSegmentationBatch::Single);
        PipelineBuilder::from_dir(model, ExecutionMode::CoreMl).and_then(|p| p.runtime(runtime).build()).map_err(|e| e.to_string())
    }
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
mod speakrs_model {
    use super::{Hearing, Voices};

    /// There is none for this computer.
    pub enum None {}

    impl Hearing for None {
        fn hear(&mut self, _sound: &[f32]) -> Result<Voices, String> {
            match *self {}
        }
    }

    pub fn load(_model: &std::path::Path) -> Result<None, String> {
        Err("only on a Mac with an Apple chip".into())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::asr::write_frame;
    use crate::asr_model::ModelSet;
    use crate::test_dir::test_dir;
    use std::io::{BufRead, BufReader};
    use std::path::PathBuf;

    const WORKER: &str = "MEETINGLY_TEST_PEOPLE";
    /// The print of the made-up model begins with these, and the rest of it says what the model was given.
    const SECRET: [f32; 2] = [0.123_456_7, 0.765_432_1];

    /// Hears one voice all the time. Its print tells how long the sound was, how many samples of it were exactly zero,
    /// after how many it came back, in which process it was heard, and its loudest sample. A sound that begins at -1 ends
    /// the process in the middle of its answer, one at -0.75 hangs and says so, one at -0.5 is an error, and one at -0.25 gets an answer without
    /// numbers.
    struct MadeUp;

    const HANGS: &str = "it hangs";

    impl Hearing for MadeUp {
        fn hear(&mut self, sound: &[f32]) -> Result<Voices, String> {
            match (sound[0] * 4.0).round() {
                -4.0 => {
                    let mut out = std::io::stdout();
                    write!(out, "{{\"type\":\"heard\",\"turns\":[],\"prints\":[[{}", SECRET[0]).and_then(|_| out.flush()).unwrap();
                    std::process::exit(101)
                }
                -3.0 => {
                    // Not println!, which the test harness keeps to itself.
                    writeln!(std::io::stdout(), "{}", json!({ "type": "log", "message": HANGS })).unwrap();
                    std::thread::sleep(PATIENCE * 10)
                }
                -2.0 => return Err("too strange".into()),
                -1.0 => return Ok(Voices { turns: vec![], prints: vec![vec![f32::NAN]] }),
                _ => {}
            }
            let ms = sound.len() as f64 / 16.0;
            let zeros = sound.iter().filter(|x| **x == 0.0).count() as f32;
            let mut marks = sound.iter().enumerate().filter(|(_, x)| **x > 0.8).map(|(i, _)| i);
            let period = marks.next().and_then(|first| Some(marks.next()? - first)).unwrap_or(0) as f32;
            let loudest = sound.iter().fold(0f32, |most, x| most.max(x.abs()));
            let print = vec![SECRET[0], SECRET[1], sound.len() as f32, zeros, period, std::process::id() as f32, loudest];
            Ok(Voices { turns: vec![Turn { from: 0.0, to: ms, voice: 0 }], prints: vec![print] })
        }
    }

    /// Not a test: `cargo test --lib` builds no app executable, so the tests below start their own as the worker.
    #[test]
    #[ignore]
    fn worker_entry() {
        if std::env::var(WORKER).is_err() {
            return;
        }
        serve(frames_of_the_app(), &mut std::io::stdout().lock(), |_| Ok(MadeUp));
        std::process::exit(0)
    }

    const NO_FILES: ModelSet = ModelSet { folder: "people", repo: "", revision: "", files: &[], empty: &[] };

    fn command_in(home: &Path, exe: &Path) -> Command {
        let mut command = Command::new(exe);
        command.args(["people_worker::tests::worker_entry", "--exact", "--ignored"]).env(WORKER, "1").env("TMPDIR", home).env("HOME", home);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        command
    }

    fn ear_in(dir: PathBuf, rest_after: Duration) -> PeopleWorker {
        let home = dir.clone();
        PeopleWorker::with(Arc::new(SetModel::new(&dir, &NO_FILES)), Box::new(move |exe| command_in(&home, exe)), rest_after)
    }

    fn ear() -> PeopleWorker {
        ear_in(test_dir("people"), REST_AFTER)
    }

    impl PeopleWorker {
        async fn voice(&self, sound: Vec<f32>) -> Vec<f32> {
            self.print(sound).await.unwrap().expect("nobody was heard")
        }
    }

    /// Its model is here.
    pub(crate) fn with_its_model(possible: bool) -> PeopleWorker {
        PeopleWorker { possible, ..ear() }
    }

    /// Its model can be downloaded, and what was asked for.
    pub(crate) fn without_its_model() -> (Arc<PeopleWorker>, Arc<std::sync::Mutex<Vec<String>>>) {
        const ONE_FILE: ModelSet =
            ModelSet { folder: "people", repo: "", revision: "", files: &[("weights", 5, "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824")], empty: &[] };
        let (url, asked) = crate::asr_model::tests::file_server(&[("weights", "hello")]);
        let model = Arc::new(SetModel::new(&test_dir("people"), &ONE_FILE).at(&url));
        (Arc::new(PeopleWorker { model, ..with_its_model(true) }), asked)
    }

    /// A sound of this many ms, with a mark at its beginning.
    fn sound(ms: usize) -> Vec<f32> {
        beginning_at(0.9, ms)
    }

    fn beginning_at(first: f32, ms: usize) -> Vec<f32> {
        let mut sound = vec![0.3; ms * 16];
        sound[0] = first;
        sound
    }

    #[tokio::test]
    async fn a_short_sound_is_repeated_until_it_fills_ten_seconds() {
        let ear = ear();
        for (ms, heard, period) in [(1000, 160_000.0, 16_000.0), (300, 160_000.0, 4800.0)] {
            let print = ear.voice(sound(ms)).await;
            assert_eq!(print[2..5], [heard, 0.0, period], "{ms} ms: samples, silent ones, and how often it comes back");
            // The repetitions are nobody's speech.
            let voices = ear.people(sound(ms)).await.unwrap();
            assert_eq!(voices.turns, [Turn { from: 0.0, to: ms as f64, voice: 0 }]);
        }
        assert_eq!(ear.voice(sound(12_000)).await[2], 192_000.0, "a longer one is left as it is");
    }

    #[tokio::test]
    async fn the_model_never_hears_exact_silence_and_the_same_sound_always_the_same_way() {
        let ear = ear();
        // Nobody on the other side speaks for a while, and in a sentence of two words nothing is left of the pause.
        for silent in [vec![0.0; 12_000 * 16], [sound(500), vec![0.0; 8000], sound(500)].concat()] {
            let print = ear.voice(silent.clone()).await;
            assert_eq!(print[3], 0.0, "samples that are exactly zero");
            assert_eq!(ear.voice(silent).await, print);
        }
        let noise = ear.voice(vec![0.0; 12_000 * 16]).await[6];
        assert!(noise < 0.0005, "{noise} would cover somebody who speaks quietly");
    }

    #[tokio::test]
    async fn after_a_crash_an_error_or_a_change_of_mind_the_next_sound_gets_a_new_worker() {
        let ear = ear();
        let process = |print: Vec<f32>| print[5];
        let first = process(ear.voice(sound(1000)).await);
        assert_eq!(process(ear.voice(sound(1000)).await), first, "it stays for the next sound");
        assert_eq!(ear.people(beginning_at(-1.0, 2000)).await.unwrap_err(), "the worker has stopped");
        let second = process(ear.voice(sound(1000)).await);
        assert_ne!(second, first);
        assert_eq!(ear.people(beginning_at(-0.5, 2000)).await.unwrap_err(), "too strange");
        let third = process(ear.voice(sound(1000)).await);
        assert_ne!(third, second);
        // Nobody waits for this answer any more, so it must not become the answer to the next sound.
        assert!(tokio::time::timeout(Duration::from_millis(300), ear.people(beginning_at(-0.75, 2000))).await.is_err());
        assert_ne!(process(ear.voice(sound(1000)).await), third);
    }

    const PATIENCE: Duration = Duration::from_secs(60);

    /// Until this is so, on a computer that is as busy as it likes.
    async fn until(what: &str, so: impl AsyncFn() -> bool) {
        let wait = async {
            while !so().await {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(PATIENCE, wait).await.expect(what);
    }

    #[tokio::test]
    async fn a_worker_without_work_is_ended_and_one_with_work_is_not() {
        let ear = ear();
        for _ in 0..2 {
            ear.voice(sound(1000)).await;
        }
        // The minute after the first sound is over, and there was a second one.
        end_after(1, &ear.running, &ear.jobs).await;
        assert!(ear.running.lock().await.is_some());
        end_after(2, &ear.running, &ear.jobs).await;
        assert!(ear.running.lock().await.is_none());

        let ear = ear_in(test_dir("people"), Duration::from_millis(50));
        ear.voice(sound(1000)).await;
        until("it ends", async || ear.running.lock().await.is_none()).await;
    }

    /// The app is gone when its end of the pipe is closed, whether it quit, crashed or was killed.
    #[test]
    fn a_worker_ends_with_the_app_even_while_the_model_hangs() {
        let mut worker = command_in(&test_dir("people"), &std::env::current_exe().unwrap()).spawn().unwrap();
        let mut app = worker.stdin.take().unwrap();
        write_frame(&mut app, FRAME_START, b"{}").unwrap();
        write_frame(&mut app, FRAME_LISTEN, &(-24_576i16).to_le_bytes()).unwrap();
        let mut lines = BufReader::new(worker.stdout.take().unwrap()).lines();
        assert!(lines.any(|line| line.unwrap().contains(HANGS)));
        assert_eq!(worker.try_wait().unwrap(), None, "it works as long as the app is there");

        drop(app);
        assert_eq!(code_of(worker), Some(0));
    }

    /// With what it ends by itself.
    fn code_of(mut worker: std::process::Child) -> Option<i32> {
        let (started, mut ended) = (Instant::now(), None);
        while ended.is_none() && started.elapsed() < PATIENCE {
            std::thread::sleep(Duration::from_millis(20));
            ended = worker.try_wait().unwrap();
        }
        let _ = worker.kill();
        ended.expect("it still runs").code()
    }

    #[test]
    fn half_a_frame_of_an_app_that_is_gone_is_not_listened_to() {
        let mut whole = vec![];
        write_frame(&mut whole, FRAME_LISTEN, &[0; 1000]).unwrap();
        assert!((0..whole.len()).all(|half| !matches!(read_frame(&mut &whole[..half]), Ok(Some(_)))));
        // In the middle of the sound, and in the middle of its length.
        for half in [500, 3] {
            let mut worker = command_in(&test_dir("people"), &std::env::current_exe().unwrap()).spawn().unwrap();
            let mut app = worker.stdin.take().unwrap();
            write_frame(&mut app, FRAME_START, b"{}").unwrap();
            app.write_all(&whole[..half]).unwrap();
            let mut lines = BufReader::new(worker.stdout.take().unwrap()).lines().map(Result::unwrap);
            assert!(lines.any(|line| line.contains("model ready")));
            drop(app);
            assert_eq!(code_of(worker), Some(0));
            assert_eq!(lines.find(|line| line.contains("type")), None, "neither an answer nor an error");
        }
    }

    /// The app goes just when the answer comes, so the last line can be cut off. The reader leaves such a line out.
    #[test]
    fn an_answer_in_the_moment_the_app_goes_is_whole_or_not_there() {
        let mut answers = 0;
        for wait in 0..12 {
            let (tell, told) = channel();
            let (line, code) = (tell.clone(), tell);
            let home = test_dir("people");
            let worker = Worker::spawn("people", |exe| command_in(&home, exe), move |value| drop(line.send(Ok(value))), move |c| drop(code.send(Err(c)))).unwrap();
            worker.send(FRAME_START, b"{}".to_vec());
            worker.send(FRAME_LISTEN, vec![64; SHORTEST * 2]);
            assert!(told.recv_timeout(PATIENCE).unwrap().is_ok(), "the model is ready");
            std::thread::sleep(Duration::from_millis(wait * 2));
            drop(worker);
            loop {
                match told.recv_timeout(PATIENCE).expect("it still runs") {
                    Ok(value) => {
                        assert!(matches!(serde_json::from_value(value), Ok(Line::Heard { .. })));
                        answers += 1;
                    }
                    Err(code) => break assert_eq!(code, 0),
                }
            }
        }
        // Some are in time and some are not, so there is nothing to assert about their number.
        println!("{answers} of 12 were in time");
    }

    #[tokio::test]
    async fn two_who_ask_at_once_get_their_own_answers_from_one_worker() {
        let ear = ear();
        let (long, longer) = tokio::join!(ear.voice(sound(11_000)), ear.voice(sound(12_000)));
        assert_eq!((long[2], longer[2]), (176_000.0, 192_000.0));
        assert_eq!(long[5], longer[5], "in the same process");
    }

    #[tokio::test]
    async fn an_answer_that_cannot_be_read_is_an_error_at_once() {
        let ear = ear();
        let answer = tokio::time::timeout(PATIENCE, ear.print(beginning_at(-0.25, 2000)));
        assert_eq!(answer.await.expect("not only after the limit").unwrap_err(), "the answer cannot be read");
    }

    #[tokio::test]
    async fn asked_twice_to_get_ready_it_does_so_once() {
        let (ear, asked) = without_its_model();
        let told = Arc::new(std::sync::Mutex::new(vec![]));
        for name in ["first", "second"] {
            let told = told.clone();
            ear.prefetch(move |download| told.lock().unwrap().push((name, download)));
        }
        let all = LENGTHS.len() as u64;
        until("it listens to every length and ends", async || ear.jobs.load(Ordering::SeqCst) == all && ear.running.lock().await.is_none()).await;
        assert_eq!(asked.lock().unwrap().len(), 1);
        let told = told.lock().unwrap();
        assert_eq!(told.last(), Some(&("first", Download::Ready)));
        assert!(told.iter().all(|(name, _)| *name == "first"), "{told:?}");
    }

    #[tokio::test]
    async fn without_sound_or_without_the_model_there_is_only_an_error() {
        let ear = ear();
        assert_eq!(ear.people(vec![]).await.unwrap_err(), "there is no sound");
        assert_eq!(ear.print(vec![]).await.unwrap_err(), "there is no sound");
        const ONE_FILE: ModelSet = ModelSet { folder: "people", repo: "", revision: "", files: &[("weights", 1, "")], empty: &[] };
        let ear = PeopleWorker::new(Arc::new(SetModel::new(&test_dir("people"), &ONE_FILE)));
        assert_eq!(ear.people(sound(1000)).await.unwrap_err(), "the model is not here");
        assert!(ear.running.lock().await.is_none());
    }

    #[tokio::test]
    async fn a_voice_print_is_in_no_log_line_and_in_no_file() {
        let dir = test_dir("people");
        std::fs::create_dir_all(&dir).unwrap();
        let ear = ear_in(dir.clone(), REST_AFTER);
        let voices = ear.people(sound(11_000)).await.unwrap();
        assert_eq!(voices.prints[0][..2], SECRET);
        let _ = ear.people(beginning_at(-1.0, 2000)).await;
        crate::info!("people", "{voices:?}");
        let lines = crate::logger::lines();
        assert!(lines.iter().any(|line| line.contains("[people]")));
        for number in ["0.123456", "0.765432"] {
            assert!(!lines.iter().any(|line| line.contains(number)), "{number} is in the log");
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "the worker has no other folder to write to");
    }

    #[tokio::test]
    async fn it_gets_ready_by_listening_once_and_tells_only_of_a_download() {
        let ear = ear();
        ear.get_ready(&|_| panic!("everything is here")).await.unwrap();
        assert_eq!(ear.jobs.load(Ordering::SeqCst), LENGTHS.len() as u64);
        assert!(ear.running.lock().await.is_none(), "nobody needs it yet");

        const ONE_FILE: ModelSet = ModelSet { folder: "people", repo: "", revision: "", files: &[("weights", 1, "")], empty: &[] };
        let nowhere = SetModel::new(&test_dir("people"), &ONE_FILE).at("http://127.0.0.1:9");
        let (ear, told) = (PeopleWorker::new(Arc::new(nowhere)), std::sync::Mutex::new(vec![]));
        let why = ear.get_ready(&|download| told.lock().unwrap().push(download)).await.unwrap_err();
        assert_eq!(*told.lock().unwrap(), [Download::Failed(why)]);
        assert_eq!(ear.jobs.load(Ordering::SeqCst), 0);
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn the_app_downloads_what_this_version_of_speakrs_wants() {
        use crate::asr_model::PEOPLE_MODEL;
        use speakrs::models::{required_model_files, MODEL_REPOSITORY, MODEL_REVISION};
        assert_eq!((PEOPLE_MODEL.repo, PEOPLE_MODEL.revision), (MODEL_REPOSITORY, MODEL_REVISION));
        let wanted = required_model_files(speakrs::ExecutionMode::CoreMl);
        for (file, ..) in PEOPLE_MODEL.files {
            assert!(wanted.iter().any(|w| w == file), "{file}");
        }
        // Tried out (docs/turkish-speakers.md): the bundles for more windows at once are never looked for.
        let unused = ["segmentation-3.0-b32.mlmodelc", "segmentation-3.0-b64.mlmodelc", "wespeaker-voxceleb-resnet34-tail-b32.mlmodelc"];
        for file in &wanted {
            let bundle = file.split('/').next().unwrap();
            assert!(PEOPLE_MODEL.files.iter().any(|(f, ..)| f == file) || PEOPLE_MODEL.empty.contains(&bundle) || unused.contains(&bundle), "{file}");
        }
    }

    #[test]
    fn the_worker_answers_line_by_line_and_says_why_it_ends() {
        let frames = [(FRAME_START, b"{\"model\":\"/models/people\"}".to_vec()), (FRAME_LISTEN, vec![0, 64, 0, 192])];
        let mut out = vec![];
        let folder = std::cell::RefCell::new(PathBuf::new());
        serve(frames.clone(), &mut out, |model| {
            *folder.borrow_mut() = model.into();
            Ok(MadeUp)
        });
        let lines: Vec<serde_json::Value> = String::from_utf8(out).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(folder.into_inner(), Path::new("/models/people"));
        assert_eq!([&lines[0]["type"], &lines[1]["type"]], ["log", "heard"]);
        // Half as loud as can be, there and back.
        assert_eq!((lines.len(), &lines[1]["turns"]), (2, &json!([[0.0, 10_000.0, 0]])));

        let mut out = vec![];
        serve(frames, &mut out, |_| Err::<MadeUp, _>("the model is broken".into()));
        assert_eq!(String::from_utf8(out).unwrap(), "{\"type\":\"error\",\"message\":\"the model is broken\"}\n");
    }

    #[test]
    fn voices_have_the_numbers_of_the_order_in_which_they_speak() {
        let turn = |from, to, voice| Turn { from, to, voice };
        // The model calls them 7, 3 and 5, and knows nothing of what 3 is like.
        let print = |voice: usize| (voice != 3).then(|| vec![voice as f32]);
        let voices = Voices::numbered([turn(0.0, 1.0, 7), turn(1.0, 2.0, 3), turn(2.0, 3.0, 5), turn(3.0, 4.0, 7)], print);
        assert_eq!(voices.turns, [turn(0.0, 1.0, 0), turn(2.0, 3.0, 1), turn(3.0, 4.0, 0)]);
        assert_eq!(voices.prints, [[7.0], [5.0]]);
        // Who only speaks behind the end is not in the sound.
        let shorter = voices.until(1.5);
        assert_eq!((shorter.turns.len(), shorter.prints), (1, vec![vec![7.0]]));
    }

    #[test]
    fn who_speaks_how_long_between_two_moments() {
        let turn = |from, to, voice| Turn { from, to, voice };
        let voices = Voices { turns: vec![turn(0.0, 1000.0, 0), turn(1200.0, 4000.0, 1), turn(4000.0, 4500.0, 0), turn(9000.0, 9500.0, 2)], prints: vec![vec![]; 3] };
        assert_eq!(voices.speaking(500.0, 5000.0), [(1, 2800.0), (0, 1000.0)]);
        assert_eq!(voices.speaking(4600.0, 8000.0), []);
        assert_eq!(voices.speaking(0.0, f64::MAX).len(), 3);
    }
}
