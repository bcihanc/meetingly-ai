//! The sound of a meeting, in the app's own folder and nowhere else: recordings/<meeting id>/. While the session runs it
//! goes into sound.wav (16 kHz, 16 bit, left the user, right the other side). Afterwards macOS makes sound.m4a of it, a
//! tenth of the size.
//!
//! The file is always an unbroken beginning of what the session has heard, so the time of a transcript line is a place in
//! it. When a piece cannot be written, the sound ends there for good. The lines after that have no sound, and no line ever
//! plays the wrong one.
//!
//! One thread writes and deletes everything here, in the order in which it was asked. Only `pack` works beside it.
//! Event: "problem", when `problem` has changed.

use crate::disk;
use crate::events::Events;
use crate::i18n::t;
use crate::meetings::MeetingStore;
use crate::reports::ReportGenerator;
use crate::session::{OnSound, OnSoundEnd};
use crate::settings::SettingsStore;
use serde_json::Value;
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::future::Future;
use std::io::{BufReader, Error, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

const WAV: &str = "sound.wav";
const PACKED: &str = "sound.m4a";
/// Each of them until it is complete.
const HALF_PACKED: &str = "sound.m4a.tmp";
const UNPACKED: &str = "sound.wav.tmp";
const VIDEO: &str = "meeting.mp4";
/// A folder that is being deleted has its name and this.
const GOING: &str = ".going";

const HEADER: u64 = 44;
/// A sample of both sides.
const SAMPLE: u64 = 4;
const SAMPLES: u64 = 16_000;
const SECOND_BYTES: u64 = SAMPLES * SAMPLE;
/// The header of a WAV file counts to 4 GB, which is 18.6 hours. The sound ends before that.
const LONGEST: u64 = 18 * 3600 * SECOND_BYTES;
/// The sound ends while there is still so much room on the disk: the transcript and the archive need some too.
const KEEPS_FREE: u64 = 200 * 1024 * 1024;
/// A minute of sound waits for a disk that hangs. Then the sound ends.
const MOST_WAITING: usize = 60 * SECOND_BYTES as usize;
/// How far the length of the packed sound may be off, in seconds.
const TOLERANCE: f64 = 0.1;
/// An hour of sound takes 5 s, so whatever takes this long hangs.
const TOOL_LIMIT: Duration = Duration::from_secs(10 * 60);

/// How many bytes are free where this folder is. None when nobody knows.
type Room = Arc<dyn Fn(&Path) -> Option<u64> + Send + Sync>;

#[cfg(target_os = "macos")]
fn room(dir: &Path) -> Option<u64> {
    let disk = rustix::fs::statvfs(dir).ok()?;
    Some(disk.f_bavail * disk.f_frsize)
}

#[cfg(not(target_os = "macos"))]
fn room(_dir: &Path) -> Option<u64> {
    None
}

/// What still needs the sound of a meeting that is over. Until it has ended, an empty file in the folder says so, also
/// over a restart.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Stage {
    /// The people on the other side are told apart.
    People,
    Report,
}

impl Stage {
    const ALL: [Stage; 2] = [Stage::People, Stage::Report];

    fn mark(self) -> &'static str {
        match self {
            Stage::People => "people.open",
            Stage::Report => "report.open",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum What {
    Picture,
    /// Picture and sound.
    All,
}

#[derive(Default, Debug, PartialEq)]
pub struct Files {
    pub sound: Option<PathBuf>,
    pub video: Option<PathBuf>,
}

enum Job {
    Sound(String, Vec<u8>),
    Close(String),
    Ended(String, Stage),
    Delete(String, What, oneshot::Sender<Result<(), String>>),
    /// Everything before it is done.
    Tell(oneshot::Sender<()>),
}

#[derive(Default)]
struct Status {
    /// The meetings of this run.
    begun: HashSet<String>,
    /// The meeting whose sound has ended before it did, and why, in words for the user.
    stopped: Option<(String, String)>,
}

/// What the writer shares with everybody else.
#[derive(Default)]
struct Shared {
    /// How many bytes the writer has not written yet.
    waiting: AtomicUsize,
    /// The capture waits for this lock, so nobody touches a file while holding it.
    status: Mutex<Status>,
    /// Held while finished files are renamed or deleted, so that nothing comes back that was deleted while it was packed.
    files: Mutex<()>,
    events: Arc<Events>,
}

impl Shared {
    /// Nothing more of this sound is taken. False when that was so already.
    fn stop(&self, id: &str, why: String) -> bool {
        let mut status = self.status.lock().unwrap();
        let goes_on = status.stopped.as_ref().is_none_or(|(of, _)| of != id);
        if goes_on {
            status.stopped = Some((id.into(), why));
        }
        goes_on
    }

    /// The meeting is over, and with it what was wrong with its sound.
    fn over(&self, id: &str) {
        let stopped = self.status.lock().unwrap().stopped.take_if(|(of, _)| of == id);
        if stopped.is_some() {
            self.tell();
        }
    }

    fn tell(&self) {
        self.events.emit("problem", &Value::Null);
    }
}

pub struct Recordings {
    dir: PathBuf,
    jobs: mpsc::Sender<Job>,
    shared: Arc<Shared>,
    /// One sound at a time is packed or unpacked.
    converts: tokio::sync::Mutex<()>,
    pub events: Arc<Events>,
}

impl Recordings {
    pub fn new(dir: PathBuf, settings: Arc<SettingsStore>) -> Arc<Recordings> {
        Recordings::with_room(dir, settings, Arc::new(room))
    }

    fn with_room(dir: PathBuf, settings: Arc<SettingsStore>, room: Room) -> Arc<Recordings> {
        let (jobs, todo) = mpsc::channel();
        let shared = Arc::<Shared>::default();
        let writer = Writer { dir: dir.clone(), settings, shared: shared.clone(), room, open: None };
        std::thread::spawn(move || writer.work(todo));
        Arc::new(Recordings { dir, jobs, events: shared.events.clone(), shared, converts: Default::default() })
    }

    /// The ids come from the app, and also back from the page.
    fn folder(&self, id: &str) -> Result<PathBuf, String> {
        let plain = (1..=100).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if plain { Ok(self.dir.join(id)) } else { Err(t("This meeting could not be found.")) }
    }

    /// For the session's `on_sound` and `on_sound_end`.
    pub fn hooks(self: &Arc<Self>) -> (OnSound, OnSoundEnd) {
        let (sound, end) = (self.clone(), self.clone());
        let on_end = move |id: &str, kept| if kept { end.close(id) } else { drop(end.delete(id, What::All)) };
        (Arc::new(move |id, pcm16| sound.sound(id, pcm16)), Arc::new(on_end))
    }

    /// The report stage ends with every report, or without one.
    pub fn follow(self: &Arc<Self>, reports: &ReportGenerator) {
        let me = self.clone();
        reports.events.on("ended", move |id| me.ended(id.as_str().unwrap_or_default(), Stage::Report));
    }

    /// Takes the next piece of a meeting's sound, as 16 kHz stereo PCM16. Returns at once, whatever the disk does.
    pub fn sound(&self, id: &str, pcm16: &[u8]) {
        if pcm16.is_empty() || self.folder(id).is_err() {
            return;
        }
        {
            let mut status = self.shared.status.lock().unwrap();
            if status.stopped.as_ref().is_some_and(|(of, _)| of == id) {
                return;
            }
            if !status.begun.contains(id) {
                status.begun.insert(id.into());
            }
        }
        if self.shared.waiting.load(Ordering::SeqCst) + pcm16.len() > MOST_WAITING {
            if self.shared.stop(id, t("The disk does not answer.")) {
                crate::warn!("recordings", "the sound of a meeting ends: the disk hangs");
                // Telling the page can take a moment, and whoever brings the sound has none.
                let shared = self.shared.clone();
                std::thread::spawn(move || shared.tell());
            }
            return;
        }
        self.shared.waiting.fetch_add(pcm16.len(), Ordering::SeqCst);
        let _ = self.jobs.send(Job::Sound(id.into(), pcm16.to_vec()));
    }

    /// Nothing more of this sound comes.
    pub fn close(&self, id: &str) {
        let _ = self.jobs.send(Job::Close(id.into()));
    }

    /// This stage needs the sound no more. After the last one it goes, when the user keeps no recordings. A stage counts
    /// once, so a report that is written again later does not touch the recording of an old meeting.
    pub fn ended(&self, id: &str, stage: Stage) {
        if self.folder(id).is_ok() {
            let _ = self.jobs.send(Job::Ended(id.into(), stage));
        }
    }

    /// Asked for at once. The answer comes when it is done, with an error in words for the user.
    pub fn delete(&self, id: &str, what: What) -> impl Future<Output = Result<(), String>> + Send + 'static {
        let (done, is_done) = oneshot::channel();
        let refused = self.folder(id).err();
        if refused.is_none() {
            let _ = self.jobs.send(Job::Delete(id.into(), what, done));
        }
        async move {
            match refused {
                Some(why) => Err(why),
                None => is_done.await.unwrap_or(Ok(())),
            }
        }
    }

    /// Returns when everything is done that was asked for until now. On a disk that hangs that is never.
    pub fn written(&self) -> impl Future<Output = ()> + Send + 'static {
        let (done, is_done) = oneshot::channel();
        let _ = self.jobs.send(Job::Tell(done));
        async move { drop(is_done.await) }
    }

    /// What the user should know: the meeting goes on, and its sound does not.
    pub fn problem(&self) -> Option<String> {
        let why = self.shared.status.lock().unwrap().stopped.as_ref().map(|(_, why)| why.clone())?;
        Some(format!("{} {why} {}", t("The sound of this meeting is no longer being recorded."), t("The transcript goes on.")))
    }

    /// Where the files of a meeting are. The sound can still be the unpacked one.
    pub fn files(&self, id: &str) -> Files {
        let Ok(folder) = self.folder(id) else { return Files::default() };
        let there = |name| Some(folder.join(name)).filter(|file| file.is_file());
        Files { sound: there(PACKED).or_else(|| there(WAV)), video: there(VIDEO) }
    }

    /// The space that all recordings take.
    pub fn bytes(&self) -> u64 {
        let files = self.folders().into_iter().flat_map(|name| fs::read_dir(self.dir.join(name))).flatten().flatten();
        files.filter_map(|file| file.metadata().ok()).filter(|file| file.is_file()).map(|file| file.len()).sum()
    }

    /// The names of all folders, also of those that are no meeting's.
    fn folders(&self) -> Vec<String> {
        let entries = fs::read_dir(&self.dir).into_iter().flatten().flatten();
        entries.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir())).filter_map(|entry| entry.file_name().into_string().ok()).collect()
    }

    /// Those that were there before this run.
    fn left_behind(&self) -> Vec<String> {
        let mut folders = self.folders();
        // Looked at only now: a meeting is known here before it has a folder.
        let status = self.shared.status.lock().unwrap();
        folders.retain(|name| !status.begun.contains(name));
        folders
    }

    /// The meetings of earlier runs whose sound still waits for this stage.
    pub fn waiting_for(&self, stage: Stage) -> Vec<String> {
        let mut ids = self.left_behind();
        ids.retain(|id| self.folder(id).is_ok_and(|folder| folder.join(stage.mark()).exists()));
        ids
    }

    /// At the start of the app, once the archive has the meeting that the last run did not finish: deletes the sound of
    /// sessions that never became a meeting, and packs what a crash or a quit left.
    pub async fn tidy(&self, meetings: &MeetingStore) {
        let mut stays = vec![];
        for name in self.left_behind() {
            if let Some(id) = name.strip_suffix(GOING) {
                drop(self.delete(id, What::All));
                continue;
            }
            match meetings.read(|all| all.iter().find(|m| m.id == name).map(|m| m.status == "processing")) {
                // Its report is made again now, and says when it has ended.
                Some(true) => stays.push(name),
                Some(false) => {
                    self.ended(&name, Stage::Report);
                    stays.push(name);
                }
                // The name says that the app has made it (`new_meeting_id`).
                None if name.starts_with("meeting_") && !meetings.may_have(&name) => {
                    crate::info!("recordings", "a sound that belongs to no meeting is deleted");
                    drop(self.delete(&name, What::All));
                }
                None => {}
            }
        }
        for id in stays {
            let _ = self.pack(&id).await;
        }
    }

    /// Makes sound.m4a of the sound of a meeting that is over. The unpacked one goes only when the packed one is complete
    /// and on the disk. What fails is tried again at the next start, and is in the log already. Nothing to do is no error.
    pub async fn pack(&self, id: &str) -> Result<(), String> {
        let packed = self.try_pack(id).await;
        if let Err(e) = &packed {
            crate::warn!("recordings", "the sound of a meeting stays unpacked: {e}");
        }
        packed
    }

    async fn try_pack(&self, id: &str) -> Result<(), String> {
        let folder = self.folder(id)?;
        let [wav, half, packed] = [WAV, HALF_PACKED, PACKED].map(|name| folder.join(name));
        self.written().await;
        let _alone = self.converts.lock().await;
        let _ = fs::remove_file(folder.join(UNPACKED)); // of a run that was killed
        let samples = match OpenOptions::new().read(true).write(true).open(&wav) {
            Ok(file) => complete(&file).map_err(|e| e.to_string())?,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.to_string()),
        };
        let (length, began) = (samples as f64 / SAMPLES as f64, Instant::now());
        let made = if samples > 0 { half_packed(&wav, &half, length).await } else { Ok(()) };

        let _files = self.shared.files.lock().unwrap_or_else(PoisonError::into_inner);
        if !wav.exists() {
            // Deleted meanwhile, so nobody wants the packed one.
            let _ = fs::remove_file(&half);
            return Ok(());
        }
        let replace = || {
            if samples > 0 {
                fs::rename(&half, &packed)?;
            }
            fs::remove_file(&wav)
        };
        let done = made.and_then(|_| replace().map_err(|e| e.to_string()));
        match &done {
            // There was no sound at all, so the folder can be empty now.
            Ok(()) if samples == 0 => drop(fs::remove_dir(&folder)),
            Ok(()) => crate::info!("recordings", "{length:.0} s of sound packed in {} ms", began.elapsed().as_millis()),
            Err(_) => drop(fs::remove_file(&half)),
        }
        done
    }

    /// What the other side said, as 16 kHz mono from -1 to 1. An error is for the log.
    pub async fn other_side(&self, id: &str) -> Result<Vec<f32>, String> {
        let folder = self.folder(id)?;
        let [wav, packed, unpacked] = [WAV, PACKED, UNPACKED].map(|name| folder.join(name));
        self.written().await;
        let _alone = self.converts.lock().await;
        if let Ok(file) = OpenOptions::new().read(true).write(true).open(&wav) {
            complete(&file).map_err(|e| e.to_string())?;
            return read_right_side(wav).await;
        }
        if !packed.exists() {
            return Err("this meeting has no sound".into());
        }
        let side = match convert(&["-f", "WAVE", "-d", "LEI16@16000"], &packed, &unpacked).await {
            Ok(()) => read_right_side(unpacked.clone()).await,
            Err(e) => Err(e),
        };
        let _ = fs::remove_file(unpacked);
        side
    }
}

/// The file that can take the place of `wav`: complete, of the right length and on the disk.
async fn half_packed(wav: &Path, half: &Path, length: f64) -> Result<(), String> {
    convert(&["-f", "m4af", "-d", "aac", "-b", "48000"], wav, half).await?;
    checked(half, length).await?;
    File::open(half).and_then(|file| disk::sync(&file)).map_err(|e| e.to_string())
}

/// Runs a sound tool of macOS, and gives what it prints.
async fn tool(name: &str, args: &[&str], files: &[&Path]) -> Result<String, String> {
    let mut command = tokio::process::Command::new(Path::new("/usr/bin").join(name));
    command.args(args).args(files).stdin(Stdio::null()).kill_on_drop(true);
    let output = tokio::time::timeout(TOOL_LIMIT, command.output()).await.map_err(|_| format!("{name} hangs"))?.map_err(|e| format!("{name}: {e}"))?;
    if !output.status.success() {
        return Err(format!("{name} failed: {}", String::from_utf8_lossy(&output.stderr).lines().next().unwrap_or_default()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

async fn convert(how: &[&str], from: &Path, to: &Path) -> Result<(), String> {
    tool("afconvert", how, &[from, to]).await?;
    // It makes a new file with the usual rights. Nobody else could open the folder meanwhile.
    #[cfg(unix)]
    fs::set_permissions(to, std::os::unix::fs::PermissionsExt::from_mode(0o600)).map_err(|e| e.to_string())?;
    Ok(())
}

async fn seconds(file: &Path) -> Result<f64, String> {
    let info = tool("afinfo", &["-x"], &[file]).await?;
    let length = info.split_once("<duration units=\"sec\">").and_then(|(_, rest)| rest.split('<').next()?.parse().ok());
    length.ok_or_else(|| "afinfo gives no length".into())
}

async fn checked(file: &Path, length: f64) -> Result<(), String> {
    let got = seconds(file).await?;
    if (got - length).abs() <= TOLERANCE { Ok(()) } else { Err(format!("{length:.1} s of sound became {got:.1} s")) }
}

async fn read_right_side(file: PathBuf) -> Result<Vec<f32>, String> {
    tokio::task::spawn_blocking(move || right_side(&file)).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
}

/// The right side of a WAV file with two sides of 16 bit. macOS puts more into the header than we do.
fn right_side(file: &Path) -> std::io::Result<Vec<f32>> {
    let mut file = BufReader::new(File::open(file)?);
    file.seek(SeekFrom::Start(12))?;
    let mut left = loop {
        let mut chunk = [0; 8];
        file.read_exact(&mut chunk)?;
        let size = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        if &chunk[..4] == b"data" {
            break size as usize;
        }
        file.seek_relative(i64::from(size) + i64::from(size % 2))?;
    };
    let mut samples = Vec::with_capacity(left / SAMPLE as usize);
    let mut block = vec![0; SECOND_BYTES as usize];
    while left > 0 {
        let size = left.min(block.len());
        file.read_exact(&mut block[..size])?;
        samples.extend(block[..size].chunks_exact(SAMPLE as usize).map(|s| f32::from(i16::from_le_bytes([s[2], s[3]])) / 32_768.0));
        left -= size;
    }
    Ok(samples)
}

/// The header of a WAV file with so many bytes of sound.
fn header(bytes: u32) -> Vec<u8> {
    let mut header = b"RIFF".to_vec();
    header.extend((bytes + HEADER as u32 - 8).to_le_bytes());
    header.extend(b"WAVEfmt ");
    header.extend(16u32.to_le_bytes());
    header.extend([1u16, 2].into_iter().flat_map(u16::to_le_bytes)); // PCM, both sides
    header.extend([SAMPLES as u32, SECOND_BYTES as u32].into_iter().flat_map(u32::to_le_bytes));
    header.extend([SAMPLE as u16, 16].into_iter().flat_map(u16::to_le_bytes));
    header.extend(b"data");
    header.extend(bytes.to_le_bytes());
    header
}

/// Puts the true length into the header, also after a kill, and cuts off half a sample. Gives the number of samples.
fn complete(mut file: &File) -> std::io::Result<u64> {
    let samples = file.metadata()?.len().saturating_sub(HEADER).min(LONGEST) / SAMPLE;
    file.set_len(HEADER + samples * SAMPLE)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&header((samples * SAMPLE) as u32))?;
    disk::sync(file)?;
    Ok(samples)
}

fn new_file(file: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(file)
}

/// No error when it is not there.
fn remove(file: &Path) -> std::io::Result<()> {
    fs::remove_file(file).or_else(|e| if e.kind() == ErrorKind::NotFound { Ok(()) } else { Err(e) })
}

struct Open {
    id: String,
    /// None once the sound has ended.
    file: Option<File>,
    bytes: u64,
}

struct Writer {
    dir: PathBuf,
    settings: Arc<SettingsStore>,
    shared: Arc<Shared>,
    room: Room,
    /// The meeting that is going on.
    open: Option<Open>,
}

impl Writer {
    fn work(mut self, todo: mpsc::Receiver<Job>) {
        for job in todo {
            match job {
                Job::Sound(id, pcm16) => {
                    self.sound(&id, &pcm16);
                    self.shared.waiting.fetch_sub(pcm16.len(), Ordering::SeqCst);
                }
                Job::Close(id) => {
                    if self.open.as_ref().is_some_and(|open| open.id == id) {
                        self.close();
                    }
                    self.shared.over(&id);
                }
                Job::Ended(id, stage) => {
                    if let Err(e) = self.ended(&id, stage) {
                        crate::warn!("recordings", "a sound that nobody needs any more could not be deleted: {e}");
                    }
                }
                Job::Delete(id, what, done) => {
                    let deleted = self.delete(&id, what);
                    if let Err(e) = &deleted {
                        crate::warn!("recordings", "a recording could not be deleted: {e}");
                    }
                    if what == What::All {
                        self.shared.over(&id);
                    }
                    let _ = done.send(deleted.map_err(|e| disk::why(&e)));
                }
                Job::Tell(done) => drop(done.send(())),
            }
        }
    }

    fn sound(&mut self, id: &str, pcm16: &[u8]) {
        let mut open = match self.open.take_if(|open| open.id == id) {
            Some(open) => open,
            None => {
                self.close();
                let file = self.begin(id).inspect_err(|e| self.stop(id, 0, e)).ok();
                Open { id: id.into(), file, bytes: 0 }
            }
        };
        if let Some(file) = &mut open.file {
            if let Err(e) = self.append(file, &mut open.bytes, pcm16) {
                self.stop(id, open.bytes, &e);
                let _ = complete(file); // `pack` does it again
                open.file = None;
            }
        }
        self.open = Some(open);
    }

    fn begin(&self, id: &str) -> std::io::Result<File> {
        let folder = self.dir.join(id);
        disk::close_dir(&folder)?;
        for stage in Stage::ALL {
            new_file(&folder.join(stage.mark()))?;
        }
        let mut file = new_file(&folder.join(WAV))?;
        file.write_all(&header(0))?;
        Ok(file)
    }

    fn append(&self, file: &mut File, bytes: &mut u64, pcm16: &[u8]) -> std::io::Result<()> {
        let after = *bytes + pcm16.len() as u64;
        let every = |seconds: u64| *bytes == 0 || *bytes / (seconds * SECOND_BYTES) != after / (seconds * SECOND_BYTES);
        let (look_for_room, make_durable) = (every(10), every(60));
        if after > LONGEST {
            return Err(Error::other(t("A recording can be at most 18 hours long.")));
        }
        if look_for_room && (self.room)(&self.dir).is_some_and(|free| free < KEEPS_FREE) {
            return Err(ErrorKind::StorageFull.into());
        }
        file.write_all(pcm16)?;
        *bytes = after;
        // A kill loses nothing that was written. A power cut loses a minute at most, as of the transcript.
        if make_durable { disk::sync(file) } else { Ok(()) }
    }

    fn stop(&self, id: &str, bytes: u64, e: &Error) {
        crate::warn!("recordings", "the sound of a meeting ends after {} s: {e}", bytes / SECOND_BYTES);
        if self.shared.stop(id, disk::why(e)) {
            self.shared.tell();
        }
    }

    fn close(&mut self) {
        if let Some(Open { file: Some(file), .. }) = self.open.take() {
            if let Err(e) = complete(&file) {
                crate::warn!("recordings", "the file of a sound could not be closed, and is mended when it is read: {e}");
            }
        }
    }

    fn ended(&self, id: &str, stage: Stage) -> std::io::Result<()> {
        let folder = self.dir.join(id);
        let is_open = |stage: Stage| folder.join(stage.mark()).exists();
        if !is_open(stage) {
            return Ok(());
        }
        let last = Stage::ALL.into_iter().all(|other| other == stage || !is_open(other));
        if last && !self.settings.get().keep_recordings {
            let _files = self.shared.files.lock().unwrap_or_else(PoisonError::into_inner);
            for name in [WAV, HALF_PACKED, UNPACKED, PACKED] {
                remove(&folder.join(name))?;
            }
        }
        // After the sound, so that the next start sees what is left to do.
        remove(&folder.join(stage.mark()))?;
        // Only when nothing is left in it, such as a picture.
        let _ = fs::remove_dir(&folder);
        Ok(())
    }

    fn delete(&mut self, id: &str, what: What) -> std::io::Result<()> {
        let folder = self.dir.join(id);
        let _files = self.shared.files.lock().unwrap_or_else(PoisonError::into_inner);
        if what == What::Picture {
            let files = fs::read_dir(&folder).into_iter().flatten().flatten();
            let is_picture = |name: &str| !name.starts_with("sound.") && !name.ends_with(".open");
            return files.filter(|file| is_picture(&file.file_name().to_string_lossy())).try_for_each(|file| remove(&file.path()));
        }
        drop(self.open.take_if(|open| open.id == id));
        // Renamed first. So it is gone in one step, and whoever still packs it cannot put anything into it.
        let going = self.dir.join(format!("{id}{GOING}"));
        let _ = fs::remove_dir_all(&going);
        match fs::rename(&folder, &going) {
            Ok(()) => fs::remove_dir_all(&going),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Llm;
    use crate::meetings::Meeting;
    use crate::notices::{Cause, Notices};
    use crate::private_model::PrivateModelService;
    use crate::session::tests::{fake_sockets, said, until, LastSocket};
    use crate::session::{CreateSocket, RecordingSession, SessionDeps};
    use crate::settings::{Meta, Origin};
    use crate::test_dir::test_dir;
    use crate::test_server::{Reply, TestServer};
    use crate::transcription::TranscriptionSocket;
    use serde_json::json;
    use std::time::Instant;

    const ID: &str = "meeting_1_a";
    const SECOND: usize = SECOND_BYTES as usize;

    /// Sound in which no two samples are alike, and neither are the two sides. For 400 seconds.
    fn sound(seconds: usize) -> Vec<u8> {
        let sample = |i: usize| [(i % 20_000) as i16, -((i / 20_000 * 100 + i % 100) as i16)];
        (0..seconds * SECOND / 4).flat_map(sample).flat_map(i16::to_le_bytes).collect()
    }

    /// In the pieces that the capture delivers.
    fn hand_on(recordings: &Recordings, id: &str, sound: &[u8]) {
        sound.chunks(SECOND / 25).for_each(|piece| recordings.sound(id, piece));
    }

    fn right(sound: &[u8]) -> Vec<f32> {
        sound.chunks_exact(4).map(|s| f32::from(i16::from_le_bytes([s[2], s[3]])) / 32_768.0).collect()
    }

    fn settings_in(dir: &Path) -> Arc<SettingsStore> {
        Arc::new(SettingsStore::new(dir.join("settings.json"), Meta { version: "0".into(), platform: "darwin".into(), locale: "en".into() }))
    }

    fn recordings_in(dir: &Path) -> Arc<Recordings> {
        Recordings::new(dir.join("recordings"), settings_in(dir))
    }

    /// The names of what is in there, in order.
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir).into_iter().flatten().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    /// The folder as it is now, in a place of its own: what a kill leaves for the next start.
    fn after_a_kill(dir: &Path) -> PathBuf {
        fn copy(from: &Path, to: &Path) {
            fs::create_dir_all(to).unwrap();
            for entry in fs::read_dir(from).unwrap().flatten() {
                let to = to.join(entry.file_name());
                if entry.path().is_dir() { copy(&entry.path(), &to) } else { assert!(fs::copy(entry.path(), to).is_ok()) }
            }
        }
        let next = test_dir("recordings-next");
        copy(dir, &next);
        next
    }

    /// One run of the app in this folder, wired as in App.
    struct Desk {
        settings: Arc<SettingsStore>,
        meetings: Arc<MeetingStore>,
        reports: Arc<ReportGenerator>,
        session: Arc<RecordingSession>,
        socket: LastSocket,
        recordings: Arc<Recordings>,
    }

    fn run(dir: &Path) -> Desk {
        let socket = LastSocket::default();
        run_with(dir, fake_sockets(socket.clone()), socket, Arc::new(|_| None))
    }

    fn run_with(dir: &Path, engines: CreateSocket, socket: LastSocket, room: Room) -> Desk {
        let settings = settings_in(dir);
        let meetings = Arc::new(MeetingStore::new(dir.join("meetings.json")));
        let reports = ReportGenerator::new(Arc::new(Llm::new(settings.clone())), PrivateModelService::new(settings.clone()), meetings.clone(), settings.clone());
        let recordings = Recordings::with_room(dir.join("recordings"), settings.clone(), room);
        recordings.follow(&reports);
        let (on_sound, on_sound_end) = recordings.hooks();
        let session = RecordingSession::new(SessionDeps {
            settings: settings.clone(),
            meetings: meetings.clone(),
            reports: Some(reports.clone()),
            asr_model: None,
            refine: None,
            cloud_transcription: Arc::new(|| false),
            on_finished: None,
            on_discarded: None,
            on_started: None,
            on_sound: Some(on_sound),
            on_sound_end: Some(on_sound_end),
            create_socket: Some(engines),
        });
        Desk { settings, meetings, reports, session, socket, recordings }
    }

    impl Desk {
        fn set(&self, patch: serde_json::Value) {
            self.settings.update(&patch, Origin::Local);
        }
        fn hear(&self, words: &str) {
            said(&self.socket.lock().unwrap().clone().unwrap(), words, "them", true);
        }
        /// A meeting of two seconds with one sentence, until its report has ended.
        async fn meeting(&self) -> String {
            self.session.start().await.unwrap();
            self.session.send_audio(&sound(2));
            self.hear("The launch is in May");
            let id = self.session.finish().await.unwrap().id;
            until("the end of the report", || !self.reports.is_running(&id)).await;
            self.recordings.written().await;
            id
        }
        fn has_sound(&self, id: &str) -> bool {
            self.recordings.files(id).sound.is_some()
        }
    }

    #[tokio::test]
    async fn the_sound_of_a_meeting_is_a_file_of_the_same_length() {
        let dir = test_dir("recordings-file");
        let r = recordings_in(&dir);
        let heard = sound(3);
        hand_on(&r, ID, &heard);
        r.close(ID);
        r.written().await;
        let file = r.files(ID).sound.unwrap();
        assert_eq!(file, dir.join("recordings").join(ID).join("sound.wav"));
        let wav = fs::read(&file).unwrap();
        assert!(wav[44..] == heard, "nothing is missing, doubled or moved");
        let number = |at: usize| u32::from_le_bytes(wav[at..at + 4].try_into().unwrap());
        assert_eq!((&wav[..4], number(4), &wav[8..16], &wav[36..40]), (&b"RIFF"[..], 36 + 3 * 64_000, &b"WAVEfmt "[..], &b"data"[..]));
        // PCM and two sides, 16000 samples a second, 64000 bytes a second, 4 bytes a sample with 16 bits each side.
        assert_eq!([number(16), number(20), number(24), number(28), number(32), number(40)], [16, 2 << 16 | 1, 16_000, 64_000, 16 << 16 | 4, 3 * 64_000]);
        assert!(r.other_side(ID).await.unwrap() == right(&heard));
        assert_eq!(r.bytes(), 44 + 3 * 64_000);
        assert!(recordings_in(&test_dir("recordings-none")).other_side(ID).await.is_err());
    }

    #[tokio::test]
    async fn what_was_heard_before_a_kill_is_there_to_its_last_sample() {
        let dir = test_dir("recordings-kill");
        let r = recordings_in(&dir);
        let heard = sound(2);
        hand_on(&r, ID, &heard);
        r.written().await;
        let next = after_a_kill(&dir);
        // The kill came in the middle of a sample.
        let file = next.join("recordings").join(ID).join(WAV);
        OpenOptions::new().append(true).open(&file).unwrap().write_all(&[1, 2, 3]).unwrap();
        assert!(recordings_in(&next).other_side(ID).await.unwrap() == right(&heard));
        // And one that came before there was any sound.
        fs::write(&file, b"RIFF").unwrap();
        let r = recordings_in(&next);
        r.pack(ID).await.unwrap();
        assert_eq!(r.files(ID), Files::default());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn nobody_else_on_this_computer_can_read_it() {
        let dir = test_dir("recordings-mode");
        let r = recordings_in(&dir);
        hand_on(&r, ID, &sound(1));
        r.close(ID);
        r.written().await;
        let folder = dir.join("recordings").join(ID);
        let mode = |path: &Path| std::os::unix::fs::PermissionsExt::mode(&fs::metadata(path).unwrap().permissions()) & 0o777;
        assert_eq!([mode(&dir.join("recordings")), mode(&folder), mode(&folder.join(WAV))], [0o700, 0o700, 0o600]);
        if cfg!(target_os = "macos") {
            r.pack(ID).await.unwrap();
            assert_eq!(mode(&folder.join(PACKED)), 0o600);
        }
        assert!(names(&folder).iter().all(|name| mode(&folder.join(name)) == 0o600));
    }

    #[tokio::test]
    async fn only_a_plain_name_is_the_id_of_a_meeting() {
        let dir = test_dir("recordings-id");
        let r = recordings_in(&dir);
        hand_on(&r, ID, &sound(1));
        r.written().await;
        fs::write(dir.join("meetings.json"), "[]").unwrap();
        let absolute = dir.to_string_lossy().into_owned();
        let long = "a".repeat(300);
        for id in ["", ".", "..", "../recordings/meeting_1_a", "meeting_1_a/..", "a/b", "a\\b", "a.b", "a b", "ü", "a\0", "~", &absolute, &long] {
            hand_on(&r, id, &sound(1));
            r.ended(id, Stage::Report);
            assert!(r.delete(id, What::All).await.is_err(), "{id}");
            assert!(r.pack(id).await.is_err() && r.other_side(id).await.is_err(), "{id}");
            assert_eq!(r.files(id), Files::default(), "{id}");
        }
        assert_eq!((names(&dir), names(&dir.join("recordings"))), (vec!["meetings.json".into(), "recordings".into(), "settings.json".into()], vec![ID.to_string()]));
        assert!(r.files(ID).sound.is_some());
    }

    #[tokio::test]
    async fn a_disk_that_takes_no_more_ends_the_sound_and_nothing_else() {
        let dir = test_dir("recordings-full");
        // What the next look at the disk finds. After it there is room again.
        let left = Arc::new(Mutex::new(u64::MAX));
        let (socket, room) = (LastSocket::default(), left.clone());
        let d = run_with(&dir, fake_sockets(socket.clone()), socket, Arc::new(move |_| Some(std::mem::replace(&mut *room.lock().unwrap(), u64::MAX))));
        let notices = Arc::new(Notices::default());
        let told = Arc::new(Mutex::new(vec![]));
        let log = told.clone();
        notices.events.on("state", move |state| log.lock().unwrap().push(state["storage"].clone()));
        let (r, n) = (Arc::downgrade(&d.recordings), notices.clone());
        d.recordings.events.on("problem", move |_| n.set(Cause::Storage, r.upgrade().unwrap().problem()));

        d.session.start().await.unwrap();
        let heard = sound(60);
        let (before, after) = heard.split_at(25 * SECOND);
        before.chunks(SECOND).for_each(|piece| d.session.send_audio(piece));
        d.hear("The launch is in May");
        d.recordings.written().await;
        assert!(told.lock().unwrap().is_empty());
        // The transcript needs room as well, so the sound stops before nothing is left. By then the writer has the pieces
        // after it already: it looks for room at the 30th second, and waits here until all of them are sent.
        {
            let mut left = left.lock().unwrap();
            *left = KEEPS_FREE - 1;
            after.chunks(SECOND).for_each(|piece| d.session.send_audio(piece));
        }
        d.recordings.written().await;
        assert_eq!(*told.lock().unwrap(), ["The sound of this meeting is no longer being recorded. The disk is full. The transcript goes on."], "once");
        // A gap would move everything after it, so the sound does not go on, whatever room there is.
        d.session.send_audio(after);
        d.hear("And the price is forty");
        let m = d.session.finish().await.unwrap();
        d.recordings.written().await;
        assert_eq!((m.transcript.len(), d.meetings.get(&m.id).unwrap().full_transcript_text.as_str()), (2, "Them: The launch is in May And the price is forty"));
        let kept = fs::read(d.recordings.files(&m.id).sound.unwrap()).unwrap()[44..].to_vec();
        assert!(kept.len() >= 25 * SECOND && kept.len() < 36 * SECOND && heard.starts_with(&kept), "{} bytes", kept.len());
        assert_eq!((told.lock().unwrap().len(), notices.state()), (2, json!({})), "with the meeting the line is over");

        // The next meeting has a sound of its own again. The one after it finds the disk full from the start.
        let next = d.meeting().await;
        assert!(d.has_sound(&next) && told.lock().unwrap().len() == 2);
        *left.lock().unwrap() = 0;
        let none = d.meeting().await;
        d.recordings.ended(&none, Stage::People);
        d.recordings.pack(&none).await.unwrap();
        assert!(!names(&dir.join("recordings")).contains(&none), "nothing of it stays, not even a folder");
    }

    #[tokio::test]
    async fn a_folder_that_cannot_be_made_costs_the_sound_and_not_the_meeting() {
        let dir = test_dir("recordings-stuck");
        let d = run(&dir);
        fs::write(dir.join("recordings"), "in the way").unwrap();
        let id = d.meeting().await;
        assert_eq!((d.meetings.get(&id).unwrap().transcript.len(), d.has_sound(&id), d.recordings.problem()), (1, false, None));
        fs::remove_file(dir.join("recordings")).unwrap();
        let next = d.meeting().await;
        assert!(d.has_sound(&next));
    }

    #[tokio::test]
    async fn a_disk_that_hangs_holds_nobody_up_and_little_waits_for_it() {
        let dir = test_dir("recordings-hang");
        let (go, may_go) = mpsc::channel::<()>();
        let may_go = Mutex::new(may_go);
        let r = Recordings::with_room(dir.join("recordings"), settings_in(&dir), Arc::new(move |_| may_go.lock().unwrap().recv().ok().and(None)));
        let (told, log) = (Arc::new(Mutex::new(0)), Arc::downgrade(&r));
        let count = told.clone();
        r.events.on("problem", move |_| *count.lock().unwrap() += usize::from(log.upgrade().unwrap().problem().is_some()));
        let heard = sound(150);
        let began = Instant::now();
        hand_on(&r, ID, &heard[..120 * SECOND]);
        assert!(began.elapsed() < Duration::from_secs(5), "{:?}", began.elapsed());
        assert!(r.shared.waiting.load(Ordering::SeqCst) <= MOST_WAITING);
        until("the line", || *told.lock().unwrap() == 1).await;
        assert!(r.problem().unwrap().contains("The disk does not answer."));
        // It answers again. What it gets then is the beginning, without a gap.
        drop(go);
        r.written().await;
        hand_on(&r, ID, &heard[120 * SECOND..]);
        r.close(ID);
        r.written().await;
        let kept = fs::read(r.files(ID).sound.unwrap()).unwrap()[44..].to_vec();
        assert!(kept.len() > 50 * SECOND && kept.len() <= MOST_WAITING && heard.starts_with(&kept), "{} bytes", kept.len());
        assert_eq!((r.shared.waiting.load(Ordering::SeqCst), r.problem(), *told.lock().unwrap()), (0, None, 1));
    }

    #[test]
    fn a_sound_is_never_longer_than_its_header_can_say() {
        let dir = test_dir("recordings-long");
        fs::create_dir_all(&dir).unwrap();
        let mut file = File::create(dir.join(WAV)).unwrap();
        let mut writer = Writer { dir, settings: settings_in(&test_dir("recordings-long-settings")), shared: Arc::default(), room: Arc::new(|_| None), open: None };
        let mut bytes = LONGEST - 4;
        assert!(writer.append(&mut file, &mut bytes, &[0; 4]).is_ok());
        assert_eq!(writer.append(&mut file, &mut bytes, &[0; 4]).unwrap_err().to_string(), "A recording can be at most 18 hours long.");
        assert!(LONGEST + HEADER <= u64::from(u32::MAX) && LONGEST == 18 * 3600 * SECOND_BYTES);
        writer.close();
    }

    /// An engine that does not start, but only after sound has come.
    struct NoEngine;

    #[async_trait::async_trait]
    impl TranscriptionSocket for NoEngine {
        fn is_open(&self) -> bool {
            false
        }
        fn stereo(&self) -> bool {
            true
        }
        async fn connect(&self) -> Result<(), String> {
            tokio::time::sleep(Duration::from_millis(100)).await;
            Err("no model".into())
        }
        fn send_audio(&self, _pcm16: &[u8]) {}
        fn close(&self) {}
    }

    #[tokio::test]
    async fn a_session_that_never_becomes_a_meeting_leaves_no_folder() {
        for way in ["discarded", "nothing was said", "no engine", "a practice"] {
            let dir = test_dir("recordings-gone");
            let socket = LastSocket::default();
            let engines = if way == "no engine" { Arc::new(|_, _, _| Arc::new(NoEngine) as Arc<dyn TranscriptionSocket>) } else { fake_sockets(socket.clone()) };
            let d = run_with(&dir, engines, socket, Arc::new(|_| None));
            let session = d.session.clone();
            let start = tokio::spawn(async move { if way == "a practice" { session.start_practice().await } else { session.start().await.map(|_| ()) } });
            until("the session", || d.session.status() != "idle").await;
            d.session.send_audio(&sound(1));
            if way != "a practice" {
                d.recordings.written().await;
                assert_eq!(names(&dir.join("recordings")).len(), 1, "{way}");
            }
            assert_eq!(start.await.unwrap().is_err(), way == "no engine");
            match way {
                "nothing was said" => assert_eq!(d.session.finish().await, None),
                "no engine" => {}
                _ => {
                    d.hear("Never mind");
                    d.session.send_audio(&sound(1));
                    d.session.cancel();
                }
            }
            d.recordings.written().await;
            assert_eq!(names(&dir.join("recordings")), [""; 0], "{way}");
        }
    }

    #[tokio::test]
    async fn with_recordings_off_the_sound_is_there_until_people_and_report_have_ended() {
        for (private, model) in [(false, Some(200)), (false, Some(500)), (false, None), (true, Some(200)), (true, Some(500)), (true, None)] {
            for keeps in [false, true] {
                let what = format!("private {private}, model {model:?}, keeps {keeps}");
                let dir = test_dir("recordings-off");
                let d = run(&dir);
                let server = TestServer::start(vec![if model == Some(200) { Reply::Text("**TITLE:**\nPlan") } else { Reply::Status(500) }]);
                let endpoint = model.map_or(json!(null), |_| json!({ "baseUrl": server.url, "model": "m", "key": "" }));
                d.set(json!({ "keepRecordings": keeps, "keepMeetingsLocal": private, "ownKey": endpoint, "privateModel": endpoint }));
                let id = d.meeting().await;
                assert_eq!(d.meetings.get(&id).unwrap().status, if model == Some(500) { "failed" } else { "completed" }, "{what}");
                // The report has ended, and the people are not told apart yet.
                assert!(d.has_sound(&id), "{what}");
                assert_eq!(d.recordings.waiting_for(Stage::People), [""; 0], "it is this run's own affair");
                d.recordings.ended(&id, Stage::People);
                d.recordings.written().await;
                assert_eq!(d.has_sound(&id), keeps, "{what}");
                assert_eq!(names(&dir.join("recordings")).len(), usize::from(keeps), "{what}");

                // The other way round.
                d.session.start().await.unwrap();
                d.session.send_audio(&sound(1));
                d.hear("And one more thing");
                let id = d.recordings.shared.status.lock().unwrap().begun.iter().find(|i| **i != id).unwrap().clone();
                d.recordings.ended(&id, Stage::People);
                d.recordings.written().await;
                assert!(d.has_sound(&id), "{what}");
                d.session.finish().await.unwrap();
                until("the end of the report", || !d.reports.is_running(&id)).await;
                d.recordings.written().await;
                assert_eq!(d.has_sound(&id), keeps, "{what}");
            }
        }
    }

    #[tokio::test]
    async fn switching_recordings_off_leaves_those_of_earlier_meetings() {
        let dir = test_dir("recordings-later");
        let d = run(&dir);
        let id = d.meeting().await;
        d.recordings.ended(&id, Stage::People);
        d.recordings.written().await;
        d.set(json!({ "keepRecordings": false }));
        // The report is written again, and there is another start.
        d.reports.generate(&id).await;
        d.recordings.ended(&id, Stage::People);
        d.recordings.written().await;
        assert!(d.has_sound(&id));
        let d = run(&after_a_kill(&dir));
        assert_eq!(d.recordings.waiting_for(Stage::People), [""; 0]);
        d.recordings.tidy(&d.meetings).await;
        d.recordings.written().await;
        assert!(d.has_sound(&id));
    }

    #[tokio::test]
    async fn after_a_restart_the_sound_still_waits_for_what_had_not_ended() {
        // How the archive has the meeting after a kill, and what had ended before it.
        for (status, private, before) in [("processing", false, None), ("processing", false, Some(Stage::People)), ("completed", true, None), ("completed", true, Some(Stage::People)), ("processing", true, Some(Stage::People))] {
            let what = format!("{status}, private {private}, {before:?}");
            let dir = test_dir("recordings-restart");
            let r = recordings_in(&dir);
            hand_on(&r, ID, &sound(1));
            before.into_iter().for_each(|stage| r.ended(ID, stage));
            r.written().await;
            let d = run(&after_a_kill(&dir));
            d.set(json!({ "keepRecordings": false }));
            d.meetings.save(Meeting { id: ID.into(), status: status.into(), local_only: private.then_some(true), full_transcript_text: "Them: hello".into(), ..Default::default() }, false);
            let people = d.recordings.waiting_for(Stage::People);
            assert_eq!(people, if before.is_none() { vec![ID] } else { vec![] }, "{what}");
            d.recordings.tidy(&d.meetings).await;
            d.recordings.written().await;
            // A report that a quit has interrupted is made again now. One that waits for the button has ended.
            assert_eq!(d.has_sound(ID), status == "processing" || before.is_none(), "{what}");
            d.reports.resume_unfinished().await;
            d.recordings.written().await;
            assert_eq!(d.has_sound(ID), before.is_none(), "{what}");
            people.iter().for_each(|id| d.recordings.ended(id, Stage::People));
            d.recordings.written().await;
            assert_eq!(names(&d.recordings.dir), [""; 0], "{what}");
        }
    }

    #[tokio::test]
    async fn picture_and_sound_go_alone_or_together() {
        let dir = test_dir("recordings-picture");
        let settings = settings_in(&dir);
        let r = Recordings::new(dir.join("recordings"), settings.clone());
        let folder = dir.join("recordings").join(ID);
        let record = || {
            hand_on(&r, ID, &sound(1));
            r.close(ID);
        };
        record();
        r.written().await;
        for picture in [VIDEO, "part-1.mp4"] {
            fs::write(folder.join(picture), "picture").unwrap();
        }
        assert_eq!(r.files(ID), Files { sound: Some(folder.join(WAV)), video: Some(folder.join(VIDEO)) });
        r.delete(ID, What::Picture).await.unwrap();
        assert_eq!(r.files(ID), Files { sound: Some(folder.join(WAV)), video: None });
        assert!(!folder.join("part-1.mp4").exists());

        // Recordings are off, and the picture was asked for.
        fs::write(folder.join(VIDEO), "picture").unwrap();
        settings.update(&json!({ "keepRecordings": false }), Origin::Local);
        [Stage::Report, Stage::People].into_iter().for_each(|stage| r.ended(ID, stage));
        r.written().await;
        assert_eq!(names(&folder), [VIDEO]);
        r.delete(ID, What::All).await.unwrap();
        assert_eq!((names(&dir.join("recordings")), r.bytes()), (vec![], 0));
        r.delete(ID, What::All).await.unwrap(); // gone already
        r.delete("meeting_2_b", What::Picture).await.unwrap();
    }

    #[tokio::test]
    async fn the_next_start_deletes_what_belongs_to_no_meeting_and_nothing_else() {
        let dir = test_dir("recordings-tidy");
        let r = recordings_in(&dir);
        for id in ["meeting_1_known", "meeting_2_lost", "meeting_3_odd", "meeting_4_words"] {
            hand_on(&r, id, &sound(1));
            r.close(id);
        }
        r.written().await;
        let next = after_a_kill(&dir);
        fs::write(next.join("meetings.json"), r#"[{"id":"meeting_1_known","status":"completed"},{"id":"meeting_3_odd","duration":null}]"#).unwrap();
        fs::write(next.join("unfinished-meeting_4_words.json.damaged-2026-12-29-101500"), "{").unwrap();
        // Half deleted, and things that are not ours.
        fs::create_dir_all(next.join("recordings/meeting_5_half.going")).unwrap();
        fs::create_dir_all(next.join("recordings/my own")).unwrap();
        fs::create_dir_all(next.join("recordings/backup")).unwrap();
        fs::write(next.join("recordings/.DS_Store"), "").unwrap();
        let d = run(&next);
        // The user was faster than the clean-up.
        d.session.start().await.unwrap();
        d.session.send_audio(&sound(1));
        d.recordings.tidy(&d.meetings).await;
        d.recordings.written().await;
        let running = d.recordings.shared.status.lock().unwrap().begun.iter().next().unwrap().clone();
        let mut stay = [".DS_Store", "backup", "my own", "meeting_1_known", "meeting_3_odd", "meeting_4_words", &running];
        stay.sort();
        assert_eq!(names(&next.join("recordings")), stay);

        // The archive is damaged. Its recordings are all that is left, now and at the start after.
        let next = after_a_kill(&dir);
        fs::write(next.join("meetings.json"), "[{").unwrap();
        for _ in 0..2 {
            let d = run(&next);
            d.recordings.tidy(&d.meetings).await;
            d.recordings.written().await;
            assert_eq!(names(&next.join("recordings")).len(), 4);
        }
    }

    #[cfg(target_os = "macos")]
    mod packed {
        use super::*;

        /// A tone on the left, with a break in the middle second, and a short one on the right at 1.5 s.
        fn tones() -> Vec<u8> {
            let tone = |i: usize, hz: f64| ((i as f64 / 16_000.0 * hz * std::f64::consts::TAU).sin() * 9_000.0) as i16;
            let sample = |i: usize| [if i / 16_000 == 1 { 0 } else { tone(i, 440.0) }, if (24_000..27_200).contains(&i) { tone(i, 900.0) } else { 0 }];
            (0..48_000).flat_map(sample).flat_map(i16::to_le_bytes).collect()
        }

        fn loudness(samples: &[f32]) -> f32 {
            (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
        }

        #[tokio::test]
        async fn it_has_the_same_length_and_both_sides_in_their_places() {
            let dir = test_dir("recordings-pack");
            let r = recordings_in(&dir);
            hand_on(&r, ID, &tones());
            r.close(ID);
            r.pack(ID).await.unwrap();
            let folder = dir.join("recordings").join(ID);
            assert_eq!(names(&folder), ["people.open", "report.open", PACKED]);
            assert_eq!(r.files(ID).sound, Some(folder.join(PACKED)));
            assert!(r.bytes() < 48_000, "{} bytes", r.bytes());
            assert!((seconds(&folder.join(PACKED)).await.unwrap() - 3.0).abs() < 0.1);

            let right = r.other_side(ID).await.unwrap();
            assert!((right.len() as f64 / 16_000.0 - 3.0).abs() < 0.1);
            assert_eq!(names(&folder).len(), 3, "what was unpacked for it is gone");
            // Where it was, to 10 ms: the times of the lines are places in this sound.
            let loud = |samples: &[f32]| samples.chunks(160).map(|s| loudness(s) > 0.05).collect::<Vec<_>>();
            let place = |samples: &[f32]| (loud(samples).iter().position(|l| *l).unwrap() as i32, loud(samples).iter().rposition(|l| *l).unwrap() as i32);
            let (from, to) = place(&right);
            assert!((from - 150).abs() <= 1 && (to - 169).abs() <= 1, "from {from} to {to}");
            assert!(loudness(&right[..20_000]) < 0.005, "nothing of the left side is in it");
            // The left side, from the same file with its sides exchanged.
            let unpacked = dir.join("left.wav");
            convert(&["-f", "WAVE", "-d", "LEI16@16000", "-m", "1", "0"], &folder.join(PACKED), &unpacked).await.unwrap();
            let left = right_side(&unpacked).unwrap();
            assert!(loudness(&left[1_000..15_000]) > 0.15 && loudness(&left[17_000..31_000]) < 0.01, "{} {}", loudness(&left[1_000..15_000]), loudness(&left[17_000..31_000]));
            r.pack(ID).await.unwrap(); // once is enough
        }

        #[tokio::test]
        async fn a_sound_that_cannot_be_packed_stays_as_it_was() {
            let dir = test_dir("recordings-unpacked");
            let r = recordings_in(&dir);
            let heard = tones();
            hand_on(&r, ID, &heard);
            r.close(ID);
            r.written().await;
            let folder = dir.join("recordings").join(ID);
            // Nothing can be written, and the finished file cannot take its place.
            for in_the_way in [HALF_PACKED, PACKED] {
                fs::create_dir_all(folder.join(in_the_way).join("x")).unwrap();
                assert!(r.pack(ID).await.is_err());
                assert!(fs::read(folder.join(WAV)).unwrap()[44..] == heard, "{in_the_way}");
                fs::remove_dir_all(folder.join(in_the_way)).unwrap();
            }
            // Of another length: some of it is missing.
            assert!(checked(&folder.join(WAV), 3.05).await.is_ok() && checked(&folder.join(WAV), 3.2).await.is_err());
            r.pack(ID).await.unwrap();
            assert_eq!(names(&folder), ["people.open", "report.open", PACKED]);
        }

        /// With a disk of its own, see `on_a_real_full_disk_nothing_that_was_saved_is_lost` in transcript_files.rs.
        #[tokio::test]
        #[ignore = "needs a small disk"]
        async fn on_a_real_full_disk_the_sound_stays_until_it_can_be_packed() {
            let dir = PathBuf::from(std::env::var("MEETINGLY_FULL_DISK").unwrap()).join(crate::chat::new_id());
            fs::create_dir_all(&dir).unwrap();
            // Without the look for room, which would end the sound at once.
            let r = Recordings::with_room(dir.join("recordings"), settings_in(&test_dir("recordings-real")), Arc::new(|_| None));
            let mut filler = File::create(dir.join("filler")).unwrap();
            while filler.write_all(&[7; 4096]).is_ok() {}
            filler.set_len(filler.metadata().unwrap().len() - 2_000_000).unwrap();
            drop(filler);
            let heard = sound(50);
            hand_on(&r, ID, &heard);
            r.written().await;
            assert!(r.problem().unwrap().contains("The disk is full."));
            r.close(ID);
            assert!(r.pack(ID).await.is_err());
            let kept = fs::read(r.files(ID).sound.unwrap()).unwrap()[44..].to_vec();
            println!("{} of {} bytes were kept", kept.len(), heard.len());
            assert!(kept.len() > 10 * SECOND && heard.starts_with(&kept));
            fs::remove_file(dir.join("filler")).unwrap();
            r.pack(ID).await.unwrap();
            assert_eq!(names(&dir.join("recordings").join(ID)), ["people.open", "report.open", PACKED]);
            let _ = fs::remove_dir_all(dir);
        }

        #[tokio::test]
        async fn the_next_start_packs_what_a_crash_left() {
            let dir = test_dir("recordings-crash");
            let r = recordings_in(&dir);
            for id in ["meeting_1_a", "meeting_2_b"] {
                hand_on(&r, id, &tones());
            }
            r.written().await;
            let next = after_a_kill(&dir);
            // The first was just being packed, and its file had taken its place. The second is a meeting that is private.
            for (file, half) in [("meeting_1_a/sound.m4a", "whole"), ("meeting_1_a/sound.wav.tmp", "half"), ("meeting_2_b/sound.m4a.tmp", "half")] {
                fs::write(next.join("recordings").join(file), half).unwrap();
            }
            let d = run(&next);
            for (id, private) in [("meeting_1_a", None), ("meeting_2_b", Some(true))] {
                d.meetings.save(Meeting { id: id.into(), status: "completed".into(), local_only: private, ..Default::default() }, false);
            }
            d.recordings.tidy(&d.meetings).await;
            for id in ["meeting_1_a", "meeting_2_b"] {
                assert_eq!(names(&next.join("recordings").join(id)), ["people.open", PACKED]);
                assert!((d.recordings.other_side(id).await.unwrap().len() as i64 - 48_000).abs() < 1_600);
            }
        }

        #[tokio::test]
        async fn what_is_deleted_while_it_is_packed_does_not_come_back() {
            let dir = test_dir("recordings-race");
            let settings = settings_in(&dir);
            let r = Recordings::new(dir.join("recordings"), settings.clone());
            let long = tones().repeat(40);
            for (n, wait) in [0, 20, 60, 100, 140, 180, 240].into_iter().enumerate() {
                for off in [false, true] {
                    let id = format!("meeting_{n}_{off}");
                    long.chunks(SECOND).for_each(|piece| r.sound(&id, piece));
                    r.close(&id);
                    let (packs, of) = (r.clone(), id.clone());
                    let pack = tokio::spawn(async move { packs.pack(&of).await });
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                    if off {
                        settings.update(&json!({ "keepRecordings": false }), Origin::Local);
                        [Stage::People, Stage::Report].into_iter().for_each(|stage| r.ended(&id, stage));
                    } else {
                        r.delete(&id, What::All).await.unwrap();
                    }
                    assert_eq!(pack.await.unwrap(), Ok(()));
                    r.written().await;
                    assert_eq!(names(&dir.join("recordings")), [""; 0], "after {wait} ms, by the setting: {off}");
                }
            }
        }
    }
}
