//! The sound of a meeting, in the app's own folder and nowhere else: recordings/<meeting id>/. While the session runs it
//! goes into sound.wav (16 kHz, 16 bit, left the user, right the other side). Afterwards macOS makes sound.m4a of it, a
//! tenth of the size.
//!
//! The file is always an unbroken beginning of what the session has heard, so the time of a transcript line is a place in
//! it. When a piece cannot be written, the sound ends there for good. The lines after that have no sound, and no line ever
//! plays the wrong one.
//!
//! One thread writes and deletes everything here, in the order in which it was asked. Only `pack` works beside it.
//!
//! A folder has the mark `session.open` from its first moment until the archive has the meeting on the disk. Only a
//! folder with this mark is ever deleted without the user. One without it was a meeting's, and stays also when the
//! archive is lost or an old copy of it is back.
//! Events: "problem", when `problem` has changed, and "changed", when a stored meeting has other files than before.

use crate::disk;
use crate::events::Events;
use crate::i18n::t;
use crate::meetings::MeetingStore;
use crate::reports::ReportGenerator;
use crate::session::{OnSound, OnSoundEnd};
use crate::settings::SettingsStore;
use crate::sound_file::{complete, convert, half_packed, header, read_right_side, seconds, LONGEST, SAMPLES, SECOND_BYTES};
use crate::unfinished::Unfinished;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::future::Future;
use std::io::{Error, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::time::Instant;
use tokio::sync::oneshot;

const WAV: &str = "sound.wav";
const PACKED: &str = "sound.m4a";
/// Each of them until it is complete.
const HALF_PACKED: &str = "sound.m4a.tmp";
const UNPACKED: &str = "sound.wav.tmp";
const VIDEO: &str = "meeting.mp4";
/// The archive does not have this session on the disk yet.
const NOT_STORED: &str = "session.open";
/// The people of this meeting are told apart once their model has come. No stage waits for that, so the sound of an old
/// meeting stays when the user keeps no more recordings from now on.
const PEOPLE_LATER: &str = "people-later.open";
/// A folder that is being deleted has its name and this.
const GOING: &str = ".going";
/// So the name of every meeting's folder begins. Anything else in there is the user's.
const OURS: &str = "meeting_";

/// The sound ends while there is still so much room on the disk: the transcript and the archive need some too.
const KEEPS_FREE: u64 = 200 * 1024 * 1024;
/// A minute of sound waits for a disk that hangs. Then the sound ends.
const MOST_WAITING: usize = 60 * SECOND_BYTES as usize;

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

/// What the page is told of a recording.
#[derive(serde::Serialize, Debug, PartialEq)]
pub struct Recording {
    pub sound: bool,
    pub video: bool,
    /// Of both together.
    pub bytes: u64,
}

enum Job {
    Sound(String, Vec<u8>),
    Close(String),
    /// It never becomes a meeting.
    Discard(String),
    /// The archive has it on the disk.
    Stored(String),
    Ended(String, Stage),
    PeopleLater(String),
    Delete(String, What, oneshot::Sender<Result<(), String>>),
    /// The answer is whether one stays, because its meeting is going on.
    DeleteAll(oneshot::Sender<Result<bool, String>>),
    /// Everything before it is done. The answer is the meeting that is going on.
    Tell(oneshot::Sender<Option<String>>),
}

#[derive(Default)]
struct Status {
    /// The meetings of this run.
    begun: HashSet<String>,
    /// Those of all runs whose folder has the mark NOT_STORED.
    not_stored: HashSet<String>,
    /// The meetings whose sound has ended before they did, and why, in words for the user. None once the user has closed
    /// the line about it. The newest meeting is the last one, because the ids begin with the time.
    stopped: BTreeMap<String, Option<String>>,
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
        let goes_on = !status.stopped.contains_key(id);
        if goes_on {
            status.stopped.insert(id.into(), Some(why));
        }
        goes_on
    }

    /// The meeting is over, and with it what was wrong with its sound.
    fn over(&self, id: &str) {
        let stopped = self.status.lock().unwrap().stopped.remove(id);
        if stopped.is_some() {
            self.tell();
        }
    }

    fn tell(&self) {
        self.events.emit("problem", &Value::Null);
    }

    fn changed(&self) {
        self.events.emit("changed", &Value::Null);
    }
}

pub struct Recordings {
    dir: PathBuf,
    jobs: mpsc::Sender<Job>,
    shared: Arc<Shared>,
    room: Room,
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
        let writer = Writer { dir: dir.clone(), settings, shared: shared.clone(), room: room.clone(), open: None, begun: HashSet::new() };
        std::thread::spawn(move || writer.work(todo));
        Arc::new(Recordings { dir, jobs, events: shared.events.clone(), shared, room, converts: Default::default() })
    }

    /// The ids come from the app, and also back from the page.
    pub(crate) fn folder(&self, id: &str) -> Result<PathBuf, String> {
        let plain = (1..=100).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if plain { Ok(self.dir.join(id)) } else { Err(t("This meeting could not be found.")) }
    }

    /// For the session's `on_sound` and `on_sound_end`.
    pub fn hooks(self: &Arc<Self>) -> (OnSound, OnSoundEnd) {
        let (sound, end) = (self.clone(), self.clone());
        let on_end = move |id: &str, kept| if kept { end.close(id) } else { end.discard(id) };
        (Arc::new(move |id, pcm16| sound.sound(id, pcm16)), Arc::new(on_end))
    }

    /// The report stage ends with every report, or without one. And a sound belongs to its meeting as soon as the archive
    /// has that on the disk.
    pub fn follow(self: &Arc<Self>, reports: &ReportGenerator, meetings: &Arc<MeetingStore>) {
        let me = self.clone();
        reports.events.on("ended", move |id| me.ended(id.as_str().unwrap_or_default(), Stage::Report));
        let (me, meetings_now) = (self.clone(), Arc::downgrade(meetings));
        meetings.on_changed(move |_| {
            if let Some(meetings) = meetings_now.upgrade() {
                me.settle(&meetings);
            }
        });
    }

    /// Takes the mark NOT_STORED off every sound whose meeting the archive has on the disk by now. Also to be called when
    /// the archive has tried a write again.
    pub fn settle(&self, meetings: &MeetingStore) {
        // Copied: the archive can be busy with the disk, and the capture waits for this lock.
        let waiting: Vec<String> = self.shared.status.lock().unwrap().not_stored.iter().cloned().collect();
        for id in waiting.into_iter().filter(|id| meetings.is_on_disk(id)) {
            self.shared.status.lock().unwrap().not_stored.remove(&id);
            let _ = self.jobs.send(Job::Stored(id));
        }
    }

    /// The archive has the meeting, so its sound is packed now, in the background. When the app is `leaving` there is no
    /// time for it, and the next start does it.
    pub fn after_meeting(self: &Arc<Self>, id: &str, leaving: bool) {
        if !leaving {
            let (me, id) = (self.clone(), id.to_string());
            tauri::async_runtime::spawn(async move { me.pack(&id).await });
        }
    }

    /// Takes the next piece of a meeting's sound, as 16 kHz stereo PCM16. Returns at once, whatever the disk does.
    pub fn sound(&self, id: &str, pcm16: &[u8]) {
        if pcm16.is_empty() || self.folder(id).is_err() {
            return;
        }
        {
            let mut status = self.shared.status.lock().unwrap();
            if status.stopped.contains_key(id) {
                return;
            }
            if !status.begun.contains(id) {
                status.begun.insert(id.into());
                status.not_stored.insert(id.into());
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

    /// The session never becomes a meeting, so nothing of it stays.
    fn discard(&self, id: &str) {
        self.shared.status.lock().unwrap().not_stored.remove(id);
        let _ = self.jobs.send(Job::Discard(id.into()));
    }

    /// This stage needs the sound no more. After the last one it goes, when the user keeps no recordings. A stage counts
    /// once, so a report that is written again later does not touch the recording of an old meeting.
    pub fn ended(&self, id: &str, stage: Stage) {
        if self.folder(id).is_ok() {
            let _ = self.jobs.send(Job::Ended(id.into(), stage));
        }
    }

    /// The people of this meeting cannot be told apart now. When recordings are kept, `for_later` has it from now on.
    /// Otherwise that stage has ended: a sound that the user does not want waits for nothing.
    pub fn people_later(&self, id: &str) {
        if self.folder(id).is_ok() {
            let _ = self.jobs.send(Job::PeopleLater(id.into()));
        }
    }

    /// The meetings, also of this run, whose people are still to be told apart.
    pub fn for_later(&self) -> Vec<String> {
        let mut ids = folders(&self.dir);
        ids.retain(|id| self.folder(id).is_ok_and(|folder| folder.join(PEOPLE_LATER).exists()));
        ids
    }

    /// Asked for at once. The answer comes when it is done, with an error in words for the user. The meeting that is going
    /// on is refused: without its beginning the rest of its sound would be in the wrong place.
    pub fn delete(&self, id: &str, what: What) -> impl Future<Output = Result<(), String>> + Send + 'static {
        let (done, is_done) = oneshot::channel();
        let refused = self.folder(id).err();
        if refused.is_none() {
            let _ = self.jobs.send(Job::Delete(id.into(), what, done));
        }
        async move {
            match refused {
                Some(why) => Err(why),
                None => is_done.await.unwrap_or_else(|_| Err(t("The recording could not be deleted."))),
            }
        }
    }

    /// Returns when everything is done that was asked for until now. On a disk that hangs that is never.
    pub fn written(&self) -> impl Future<Output = ()> + Send + 'static {
        let going_on = self.going_on();
        async move { drop(going_on.await) }
    }

    /// The same, and which meeting is going on then.
    fn going_on(&self) -> impl Future<Output = Result<Option<String>, String>> + Send + 'static {
        let (done, is_done) = oneshot::channel();
        let _ = self.jobs.send(Job::Tell(done));
        async move { is_done.await.map_err(|_| "nobody writes any more".into()) }
    }

    /// Returns when the file of this meeting is closed. An error while the meeting is going on: only the writer may touch
    /// its file then.
    async fn closed(&self, id: &str) -> Result<(), String> {
        if self.going_on().await?.as_deref() == Some(id) { Err("the meeting is still going on".into()) } else { Ok(()) }
    }

    /// What the user should know: the meeting goes on, and its sound does not.
    pub fn problem(&self) -> Option<String> {
        let why = self.shared.status.lock().unwrap().stopped.values().next_back()?.clone()?;
        Some(format!("{} {why} {}", t("The sound of this meeting is no longer being recorded."), t("The transcript goes on.")))
    }

    /// The user has closed the line. It does not come again in this meeting.
    pub fn problem_seen(&self) {
        self.shared.status.lock().unwrap().stopped.values_mut().for_each(|why| *why = None);
        self.shared.tell();
    }

    /// Where the files of a meeting are. The sound can still be the unpacked one.
    pub fn files(&self, id: &str) -> Files {
        // What is behind a link is not in this folder.
        let kind = |path: &Path| fs::symlink_metadata(path).ok().map(|it| it.file_type());
        let Some(folder) = self.folder(id).ok().filter(|folder| kind(folder).is_some_and(|it| it.is_dir())) else { return Files::default() };
        let there = |name| Some(folder.join(name)).filter(|file| kind(file).is_some_and(|it| it.is_file()));
        Files { sound: there(PACKED).or_else(|| there(WAV)), video: there(VIDEO) }
    }

    /// What there is of a stored meeting's recording. None without one.
    pub fn of(&self, id: &str) -> Option<Recording> {
        let Files { sound, video } = self.files(id);
        let bytes = [&sound, &video].into_iter().flatten().filter_map(|file| fs::metadata(file).ok()).map(|file| file.len()).sum();
        (sound.is_some() || video.is_some()).then_some(Recording { sound: sound.is_some(), video: video.is_some(), bytes })
    }

    /// Deletes every recording but that of the meeting that is going on, also those that no meeting in the archive has.
    /// A line for the user when there is such a meeting.
    pub fn delete_all(&self) -> impl Future<Output = Result<Option<String>, String>> + Send + 'static {
        let (done, is_done) = oneshot::channel();
        let _ = self.jobs.send(Job::DeleteAll(done));
        async move {
            let one_stays = is_done.await.unwrap_or_else(|_| Err(t("The recording could not be deleted.")))?;
            Ok(one_stays.then(|| t("The recording of the meeting that is going on stays.")))
        }
    }

    /// The space that all recordings take.
    pub fn bytes(&self) -> u64 {
        let ours = folders(&self.dir).into_iter().filter(|name| name.starts_with(OURS));
        let files = ours.flat_map(|name| fs::read_dir(self.dir.join(name))).flatten().flatten();
        files.filter_map(|file| file.metadata().ok()).filter(|file| file.is_file()).map(|file| file.len()).sum()
    }

    /// Those that were there before this run.
    fn left_behind(&self) -> Vec<String> {
        let mut folders = folders(&self.dir);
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
    /// sessions that never became a meeting, and packs what a crash or a quit left. A folder that the archive knows nothing
    /// of stays, unless its mark says that the archive never had it, and there is no copy of its transcript either. One
    /// that was set aside may be taken away by the user, so the sound does not wait for it: it was a meeting's.
    pub async fn tidy(&self, meetings: &MeetingStore, unfinished: &Unfinished) {
        let mut to_pack = vec![];
        for name in self.left_behind() {
            if let Some(id) = name.strip_suffix(GOING) {
                drop(self.delete(id, What::All));
                continue;
            }
            let Ok(folder) = self.folder(&name) else { continue };
            let not_stored = folder.join(NOT_STORED).exists();
            match meetings.read(|all| all.iter().find(|m| m.id == name).map(|m| m.status == "processing")) {
                Some(report_comes) => {
                    if not_stored {
                        self.shared.status.lock().unwrap().not_stored.insert(name.clone());
                    }
                    // An interrupted report is made again now, and says when it has ended.
                    if !report_comes {
                        self.ended(&name, Stage::Report);
                    }
                    to_pack.push(name);
                }
                None if not_stored && unfinished.was_set_aside(&name) => drop(self.jobs.send(Job::Stored(name))),
                None if not_stored && !unfinished.has(&name) && !meetings.knows(&name) => {
                    crate::info!("recordings", "the sound of a session that never became a meeting is deleted");
                    drop(self.delete(&name, What::All));
                }
                // One in which there is nothing goes.
                None if name.starts_with(OURS) => drop(fs::remove_dir(&folder)),
                None => {}
            }
        }
        self.settle(meetings);
        for id in to_pack {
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
        self.closed(id).await?;
        let _alone = self.converts.lock().await;
        let _ = fs::remove_file(folder.join(UNPACKED)); // of a run that was killed
        let samples = match OpenOptions::new().read(true).write(true).open(&wav) {
            Ok(file) => complete(&file).map_err(|e| e.to_string())?,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.to_string()),
        };
        let (length, began) = (samples as f64 / SAMPLES as f64, Instant::now());
        let made = if samples > 0 { half_packed(&wav, &half, length).await } else { Ok(()) };

        let files = self.shared.files.lock().unwrap_or_else(PoisonError::into_inner);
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
        drop(files);
        if done.is_ok() {
            self.shared.changed();
        }
        done
    }

    /// What the other side said, as 16 kHz mono from -1 to 1. An error is for the log.
    pub async fn other_side(&self, id: &str) -> Result<Vec<f32>, String> {
        let folder = self.folder(id)?;
        let [wav, packed, unpacked] = [WAV, PACKED, UNPACKED].map(|name| folder.join(name));
        self.closed(id).await?;
        let _alone = self.converts.lock().await;
        if let Ok(file) = OpenOptions::new().read(true).write(true).open(&wav) {
            complete(&file).map_err(|e| e.to_string())?;
            return read_right_side(wav).await;
        }
        if !packed.exists() {
            return Err("this meeting has no sound".into());
        }
        let needs = (seconds(&packed).await? * SECOND_BYTES as f64) as u64;
        if (self.room)(&self.dir).is_some_and(|free| free < needs + KEEPS_FREE) {
            return Err("the disk has no room to unpack it".into());
        }
        let side = match convert(&["-f", "WAVE", "-d", "LEI16@16000"], &packed, &unpacked).await {
            Ok(()) => read_right_side(unpacked.clone()).await,
            Err(e) => Err(e),
        };
        let _ = fs::remove_file(unpacked);
        side
    }
}

/// The names of all folders in there, also of those that are no meeting's.
fn folders(dir: &Path) -> Vec<String> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    entries.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir())).filter_map(|entry| entry.file_name().into_string().ok()).collect()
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
    /// No sound is begun twice: the second beginning would be somewhere in the middle of the session.
    begun: HashSet<String>,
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
                    if self.is_open(&id) {
                        self.close();
                    }
                    self.shared.over(&id);
                }
                Job::Discard(id) => {
                    drop(self.open.take_if(|open| open.id == id));
                    if let Err(e) = self.delete(&id, What::All) {
                        crate::warn!("recordings", "the sound of a discarded session could not be deleted: {e}");
                    }
                    self.shared.over(&id);
                }
                Job::Stored(id) => {
                    if let Err(e) = self.take_off(&id, NOT_STORED) {
                        crate::warn!("recordings", "the mark of a stored meeting stays until the next start: {e}");
                    }
                }
                Job::Ended(id, stage) => {
                    if let Err(e) = self.ended(&id, stage) {
                        crate::warn!("recordings", "a sound that nobody needs any more could not be deleted: {e}");
                    }
                }
                Job::PeopleLater(id) => {
                    if let Err(e) = self.people_later(&id) {
                        crate::warn!("recordings", "the people of a meeting stay untold: {e}");
                    }
                }
                Job::Delete(id, _, done) if self.is_open(&id) => {
                    let _ = done.send(Err(t("This meeting is still going on. Its recording can be deleted when it is over.")));
                }
                Job::Delete(id, what, done) => drop(done.send(self.for_the_user(self.delete(&id, what)))),
                Job::DeleteAll(done) => drop(done.send(self.for_the_user(self.delete_all()))),
                Job::Tell(done) => drop(done.send(self.open.as_ref().map(|open| open.id.clone()))),
            }
        }
    }

    /// What the user has asked for is done, or why it is not.
    fn for_the_user<T>(&self, deleted: std::io::Result<T>) -> Result<T, String> {
        // Also after an error: some of it can be gone.
        self.shared.changed();
        deleted.map_err(|e| {
            crate::warn!("recordings", "a recording could not be deleted: {e}");
            format!("{} {}", t("The recording could not be deleted."), disk::why(&e))
        })
    }

    fn is_open(&self, id: &str) -> bool {
        self.open.as_ref().is_some_and(|open| open.id == id)
    }

    fn sound(&mut self, id: &str, pcm16: &[u8]) {
        let mut open = match self.open.take_if(|open| open.id == id) {
            Some(open) => open,
            None if !self.begun.insert(id.into()) => return,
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

    /// Everything that a folder begins with, or no folder.
    fn begin(&self, id: &str) -> std::io::Result<File> {
        let folder = self.dir.join(id);
        if folder.exists() {
            return Err(ErrorKind::AlreadyExists.into());
        }
        disk::close_dir(&folder).and_then(|_| self.begin_in(&folder)).inspect_err(|_| drop(fs::remove_dir_all(&folder)))
    }

    fn begin_in(&self, folder: &Path) -> std::io::Result<File> {
        self.look_for_room()?;
        for mark in [NOT_STORED, Stage::People.mark(), Stage::Report.mark()] {
            new_file(&folder.join(mark))?;
        }
        let mut file = new_file(&folder.join(WAV))?;
        file.write_all(&header(0))?;
        Ok(file)
    }

    fn look_for_room(&self) -> std::io::Result<()> {
        let full = (self.room)(&self.dir).is_some_and(|free| free < KEEPS_FREE);
        if full { Err(ErrorKind::StorageFull.into()) } else { Ok(()) }
    }

    fn append(&self, file: &mut File, bytes: &mut u64, pcm16: &[u8]) -> std::io::Result<()> {
        let after = *bytes + pcm16.len() as u64;
        let every = |seconds: u64| *bytes / (seconds * SECOND_BYTES) != after / (seconds * SECOND_BYTES);
        let make_durable = *bytes == 0 || every(60);
        if after > LONGEST {
            return Err(Error::other(t("A recording can be at most 18 hours long.")));
        }
        if every(10) {
            self.look_for_room()?;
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

    fn people_later(&self, id: &str) -> std::io::Result<()> {
        let folder = self.dir.join(id);
        let (open, later) = (folder.join(Stage::People.mark()), folder.join(PEOPLE_LATER));
        if later.exists() {
            return Ok(()); // put off before, when it was kept
        }
        if !self.settings.get().keep_recordings {
            return self.ended(id, Stage::People);
        }
        fs::rename(open, later).or_else(|e| if e.kind() == ErrorKind::NotFound { Ok(()) } else { Err(e) })
    }

    fn ended(&self, id: &str, stage: Stage) -> std::io::Result<()> {
        let folder = self.dir.join(id);
        if stage == Stage::People {
            remove(&folder.join(PEOPLE_LATER))?;
        }
        let is_open = |stage: Stage| folder.join(stage.mark()).exists();
        if !is_open(stage) {
            return Ok(());
        }
        let last = Stage::ALL.into_iter().all(|other| other == stage || !is_open(other));
        if last && !self.settings.get().keep_recordings {
            {
                let _files = self.shared.files.lock().unwrap_or_else(PoisonError::into_inner);
                for name in [WAV, HALF_PACKED, UNPACKED, PACKED] {
                    remove(&folder.join(name))?;
                }
            }
            self.shared.changed();
        }
        // After the sound, so that the next start sees what is left to do.
        self.take_off(id, stage.mark())
    }

    fn take_off(&self, id: &str, mark: &str) -> std::io::Result<()> {
        let folder = self.dir.join(id);
        remove(&folder.join(mark))?;
        // Only when nothing is left in it, such as a picture.
        let _ = fs::remove_dir(&folder);
        Ok(())
    }

    /// What cannot be deleted does not keep the others. True when the meeting that is going on has a recording.
    fn delete_all(&self) -> std::io::Result<bool> {
        let (mut done, mut one_stays) = (Ok(()), false);
        for name in folders(&self.dir).iter().filter(|name| name.starts_with(OURS)) {
            let id = name.strip_suffix(GOING).unwrap_or(name);
            if self.is_open(id) {
                one_stays = true;
            } else {
                done = done.and(self.delete(id, What::All));
            }
        }
        done.map(|_| one_stays)
    }

    fn delete(&self, id: &str, what: What) -> std::io::Result<()> {
        let folder = self.dir.join(id);
        let _files = self.shared.files.lock().unwrap_or_else(PoisonError::into_inner);
        if what == What::Picture {
            let files = fs::read_dir(&folder).into_iter().flatten().flatten();
            let is_picture = |name: &str| !name.starts_with("sound.") && !name.ends_with(".open");
            return files.filter(|file| is_picture(&file.file_name().to_string_lossy())).try_for_each(|file| remove(&file.path()));
        }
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
    use crate::sound_file::{checked, right_side, seconds, HEADER};
    use crate::test_dir::test_dir;
    use crate::test_server::{Reply, TestServer};
    use crate::transcription::TranscriptionSocket;
    use serde_json::json;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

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
        unfinished: Arc<Unfinished>,
        /// The app is on its way out, so nothing is packed: the tests look at the sound as it was heard.
        leaving: Arc<AtomicBool>,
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
        recordings.follow(&reports, &meetings);
        let (on_sound, on_sound_end) = recordings.hooks();
        let leaving = Arc::new(AtomicBool::new(true));
        let (sounds, on_its_way_out) = (recordings.clone(), leaving.clone());
        let session = RecordingSession::new(SessionDeps {
            settings: settings.clone(),
            meetings: meetings.clone(),
            reports: Some(reports.clone()),
            asr_model: None,
            refine: None,
            cloud_transcription: Arc::new(|| false),
            on_finished: Some(Arc::new(move |m| sounds.after_meeting(&m.id, on_its_way_out.load(Ordering::SeqCst)))),
            on_discarded: None,
            on_started: None,
            on_sound: Some(on_sound),
            on_sound_end: Some(on_sound_end),
            create_socket: Some(engines),
        });
        let draft = session.clone();
        let unfinished = Unfinished::new(dir, Arc::new(move || draft.draft()));
        Desk { settings, meetings, reports, session, socket, recordings, unfinished, leaving }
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
        /// What App does when it starts.
        async fn begin(&self) {
            self.unfinished.recover(&self.meetings, false);
            self.recordings.tidy(&self.meetings, &self.unfinished).await;
            self.recordings.written().await;
        }
        /// The session that runs, or the last one.
        fn newest(&self) -> String {
            self.recordings.shared.status.lock().unwrap().begun.iter().max().unwrap().clone()
        }
        fn folders(&self) -> Vec<String> {
            names(&self.recordings.dir)
        }
        fn is_marked(&self, id: &str) -> bool {
            self.recordings.dir.join(id).join("session.open").exists()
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
        notices.events.on("state", move |state| log.lock().unwrap().push(state["recording"].clone()));
        let (r, n) = (Arc::downgrade(&d.recordings), notices.clone());
        d.recordings.events.on("problem", move |_| n.set(Cause::Recording, r.upgrade().unwrap().problem()));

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
        d.session.start().await.unwrap();
        d.session.send_audio(&heard[..SECOND]);
        d.recordings.written().await;
        assert!(!d.folders().contains(&d.newest()), "nothing of it stays, not even a folder");
        // The user has read the line and closes it. It is about this meeting only, and does not come again in it.
        assert!(notices.state()["recording"].is_string());
        d.recordings.problem_seen();
        assert_eq!(notices.state(), json!({}));
        d.session.send_audio(&heard[..SECOND]);
        d.recordings.written().await;
        assert_eq!((notices.state(), d.recordings.problem()), (json!({}), None));
        d.session.cancel();
        *left.lock().unwrap() = 0;
        d.session.start().await.unwrap();
        d.session.send_audio(&heard[..SECOND]);
        d.recordings.written().await;
        assert!(notices.state()["recording"].is_string(), "the next meeting has a line of its own");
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
        let mut writer = Writer { dir, settings: settings_in(&test_dir("recordings-long-settings")), shared: Arc::default(), room: Arc::new(|_| None), open: None, begun: HashSet::new() };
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
                let id = d.newest();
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
        d.begin().await;
        assert!(d.has_sound(&id));
    }

    #[tokio::test]
    async fn people_can_be_told_apart_later_and_only_a_sound_that_is_kept_waits_for_it() {
        for keeps in [true, false] {
            let dir = test_dir("recordings-people-later");
            let d = run(&dir);
            d.set(json!({ "keepRecordings": keeps }));
            let id = d.meeting().await;
            d.recordings.people_later(&id);
            d.recordings.written().await;
            assert_eq!((d.has_sound(&id), d.recordings.for_later()), (keeps, if keeps { vec![id.clone()] } else { vec![] }));
            if !keeps {
                assert_eq!(d.folders(), [""; 0]);
                continue;
            }
            // From now on the user keeps none. This one was kept already, whenever the model comes.
            d.set(json!({ "keepRecordings": false }));
            let d = run(&after_a_kill(&dir));
            d.begin().await;
            assert_eq!((d.recordings.waiting_for(Stage::People), d.recordings.for_later()), (vec![], vec![id.clone()]));
            d.recordings.people_later(&id);
            d.recordings.written().await;
            assert_eq!(d.recordings.for_later(), [&id[..]]);
            d.recordings.ended(&id, Stage::People);
            d.recordings.written().await;
            assert!(d.has_sound(&id) && d.recordings.for_later().is_empty());
            assert_eq!(names(&d.recordings.dir.join(&id)).len(), 1, "no mark is left");
            d.recordings.people_later("meeting_2_gone");
            d.recordings.written().await;
            assert_eq!(d.folders(), [id]);
        }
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
            d.begin().await;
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
        assert_eq!(names(&folder), [VIDEO, "session.open"]);
        r.delete(ID, What::All).await.unwrap();
        assert_eq!((names(&dir.join("recordings")), r.bytes()), (vec![], 0));
        r.delete(ID, What::All).await.unwrap(); // gone already
        r.delete("meeting_2_b", What::Picture).await.unwrap();
    }

    #[tokio::test]
    async fn a_recording_stays_whatever_becomes_of_the_archive() {
        let dir = test_dir("recordings-archive");
        let d = run(&dir);
        let first = d.meeting().await;
        let older = fs::read(dir.join("meetings.json")).unwrap();
        let second = d.meeting().await;
        let newest = fs::read(dir.join("meetings.json")).unwrap();
        let odd = json!([{ "id": first, "duration": null }, { "id": second, "status": "completed" }]).to_string().into_bytes();
        assert!(!d.is_marked(&first) && !d.is_marked(&second));
        // A third session is killed before it became a meeting. Nobody has its words.
        d.session.start().await.unwrap();
        d.session.send_audio(&sound(1));
        d.recordings.written().await;
        assert!(d.is_marked(&d.newest()) && d.folders().len() == 3);
        for (what, archive) in [("as it was", Some(newest)), ("missing", None), ("an older copy", Some(older)), ("damaged", Some(b"[{".to_vec())), ("with a record that cannot be read", Some(odd))] {
            let next = after_a_kill(&dir);
            match archive {
                Some(archive) => fs::write(next.join("meetings.json"), archive).unwrap(),
                None => fs::remove_file(next.join("meetings.json")).unwrap(),
            }
            for start in ["first", "second"] {
                let d = run(&next);
                d.begin().await;
                assert_eq!(d.folders(), [&first[..], &second], "{what}, {start} start");
                assert!(d.has_sound(&first) && d.has_sound(&second) && d.recordings.bytes() > 0, "{what}, {start} start");
            }
            // Also long after the archive was damaged, a session that never became a meeting leaves nothing.
            let d = run(&next);
            d.session.start().await.unwrap();
            d.session.send_audio(&sound(1));
            d.recordings.written().await;
            let d = run(&after_a_kill(&next));
            d.begin().await;
            assert_eq!(d.folders(), [&first[..], &second], "{what}, and later");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_sound_waits_for_a_transcript_that_cannot_be_read() {
        let dir = test_dir("recordings-words");
        let d = run(&dir);
        d.session.start().await.unwrap();
        d.session.send_audio(&sound(1));
        d.hear("The launch is in May");
        d.unfinished.save().unwrap();
        d.recordings.written().await;
        let id = d.newest();
        for way in ["whole", "set aside", "in its place"] {
            let next = after_a_kill(&dir);
            if way != "whole" {
                fs::write(next.join(format!("unfinished-{id}.json")), "{").unwrap();
            }
            let rights = |mode| fs::set_permissions(&next, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
            for start in ["first", "second"] {
                let d = run(&next);
                if way == "in its place" {
                    rights(0o500);
                    d.unfinished.recover(&d.meetings, false);
                    rights(0o700);
                    d.recordings.tidy(&d.meetings, &d.unfinished).await;
                    d.recordings.written().await;
                    assert!(next.join(format!("unfinished-{id}.json")).exists());
                } else {
                    d.begin().await;
                }
                assert_eq!((d.folders(), d.has_sound(&id), d.meetings.get(&id).is_some()), (vec![id.clone()], true, way == "whole"), "{way}, {start} start");
                assert_eq!(d.is_marked(&id), way == "in its place", "{way}, {start} start");
            }
            // The user takes the copy away to mend it. That it was there shows that this was a meeting.
            if way == "set aside" {
                let copies = names(&next).into_iter().filter(|name| name.starts_with("unfinished-"));
                copies.for_each(|name| fs::remove_file(next.join(name)).unwrap());
                let d = run(&next);
                d.begin().await;
                assert!(d.has_sound(&id));
            }
        }
    }

    #[tokio::test]
    async fn a_sound_is_a_meetings_as_soon_as_the_disk_has_that_and_not_before() {
        let dir = test_dir("recordings-mark");
        let d = run(&dir);
        // The archive cannot be written.
        fs::create_dir_all(dir.join("meetings.json.tmp/x")).unwrap();
        d.session.start().await.unwrap();
        d.session.send_audio(&sound(1));
        d.hear("The launch is in May");
        d.unfinished.save().unwrap();
        let id = d.session.finish().await.unwrap().id;
        until("the end of the report", || !d.reports.is_running(&id)).await;
        d.recordings.written().await;
        assert!(d.meetings.get(&id).is_some() && d.is_marked(&id));
        let killed = after_a_kill(&dir);
        // A minute later it can.
        fs::remove_dir_all(dir.join("meetings.json.tmp")).unwrap();
        d.meetings.retry();
        d.recordings.settle(&d.meetings);
        d.recordings.written().await;
        assert!(!d.is_marked(&id));

        // Killed before that: the next start has the meeting from the copy of its transcript.
        fs::remove_dir_all(killed.join("meetings.json.tmp")).unwrap();
        // Or killed between the archive and the mark.
        let between = after_a_kill(&dir);
        fs::write(between.join("recordings").join(&id).join("session.open"), "").unwrap();
        for next in [killed, between] {
            let d = run(&next);
            d.begin().await;
            assert!(d.meetings.get(&id).is_some() && d.has_sound(&id) && !d.is_marked(&id));
            fs::remove_file(next.join("meetings.json")).unwrap();
            let d = run(&next);
            d.begin().await;
            assert!(d.meetings.list().is_empty() && d.has_sound(&id));
        }
    }

    #[tokio::test]
    async fn a_record_that_cannot_be_read_keeps_its_sound_whatever_the_mark_says() {
        let dir = test_dir("recordings-unread");
        let d = run(&dir);
        let id = d.meeting().await;
        let next = after_a_kill(&dir);
        // Killed between the archive and the mark, and then a version that cannot read the record.
        fs::write(next.join("recordings").join(&id).join(NOT_STORED), "").unwrap();
        fs::write(next.join("meetings.json"), json!([{ "id": id, "duration": "long" }]).to_string()).unwrap();
        for start in ["first", "second"] {
            let d = run(&next);
            d.begin().await;
            assert!(d.meetings.list().is_empty() && d.has_sound(&id), "{start} start");
        }
    }

    #[tokio::test]
    async fn all_recordings_go_but_the_one_that_is_going_on() {
        let dir = test_dir("recordings-all");
        let d = run(&dir);
        let there = dir.join("recordings");
        let changes = Arc::new(Mutex::new(0));
        let count = changes.clone();
        d.recordings.events.on("changed", move |_| *count.lock().unwrap() += 1);
        for _ in 0..2 {
            d.meeting().await;
        }
        // Of a meeting that the archive has lost, half deleted, and what the user has put there.
        for folder in ["meeting_0_lost", "meeting_0_half.going", "my own"] {
            fs::create_dir_all(there.join(folder)).unwrap();
            fs::write(there.join(folder).join(WAV), [0; 1000]).unwrap();
        }
        assert_eq!(d.recordings.bytes(), 2 * (44 + 2 * SECOND as u64) + 2000, "the user's own things are no recordings");
        let before = *changes.lock().unwrap();
        assert_eq!(d.recordings.delete_all().await, Ok(None));
        assert_eq!((d.folders(), d.recordings.bytes(), *changes.lock().unwrap() - before), (vec!["my own".to_string()], 0, 1), "the page is told once");
        assert_eq!(d.meetings.list().len(), 2, "the meetings stay");

        let old = d.meeting().await;
        let heard = sound(4);
        d.session.start().await.unwrap();
        d.session.send_audio(&heard[..2 * SECOND]);
        d.recordings.written().await;
        let id = d.newest();
        assert_eq!(d.recordings.delete_all().await, Ok(Some("The recording of the meeting that is going on stays.".into())));
        assert_eq!((d.folders(), d.has_sound(&old)), (vec![id.clone(), "my own".into()], false));
        d.session.send_audio(&heard[2 * SECOND..]);
        d.hear("And the price is forty");
        d.session.finish().await.unwrap();
        d.recordings.written().await;
        assert!(fs::read(d.recordings.files(&id).sound.unwrap()).unwrap()[44..] == heard);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn one_recording_that_cannot_be_deleted_does_not_keep_the_others() {
        let dir = test_dir("recordings-some");
        let r = recordings_in(&dir);
        for id in ["meeting_1_a", "meeting_2_b", "meeting_3_c"] {
            hand_on(&r, id, &sound(1));
        }
        r.close("meeting_3_c");
        r.written().await;
        let stuck = dir.join("recordings").join("meeting_2_b");
        let rights = |path: &Path, mode| fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
        rights(&stuck, 0o500);
        assert_eq!(r.delete_all().await, Err("The recording could not be deleted. The system refused access.".into()));
        assert_eq!(names(&dir.join("recordings")), ["meeting_2_b.going"]);
        rights(&dir.join("recordings").join("meeting_2_b.going"), 0o700);
        assert_eq!((r.delete_all().await, names(&dir.join("recordings")).len()), (Ok(None), 0));
    }

    #[tokio::test]
    async fn the_page_hears_what_there_is_and_when_that_changes() {
        let dir = test_dir("recordings-of");
        let d = run(&dir);
        let changes = Arc::new(Mutex::new(0));
        let count = changes.clone();
        d.recordings.events.on("changed", move |_| *count.lock().unwrap() += 1);
        let changed = || std::mem::take(&mut *changes.lock().unwrap());
        let id = d.meeting().await;
        let sound = 44 + 2 * SECOND as u64;
        assert_eq!((d.recordings.of(&id), changed()), (Some(Recording { sound: true, video: false, bytes: sound }), 0));
        let folder = dir.join("recordings").join(&id);
        fs::write(folder.join(VIDEO), [0; 500]).unwrap();
        fs::write(folder.join(HALF_PACKED), [0; 70]).unwrap(); // the page cannot have this one
        assert_eq!(d.recordings.of(&id), Some(Recording { sound: true, video: true, bytes: sound + 500 }));
        d.recordings.delete(&id, What::Picture).await.unwrap();
        assert_eq!((d.recordings.of(&id), changed()), (Some(Recording { sound: true, video: false, bytes: sound }), 1));
        if cfg!(target_os = "macos") {
            d.recordings.pack(&id).await.unwrap();
            assert!(d.recordings.of(&id).unwrap().bytes < sound && changed() == 1, "the page plays the new file");
            d.recordings.pack(&id).await.unwrap();
            assert_eq!(changed(), 0);
        }
        d.recordings.delete(&id, What::All).await.unwrap();
        assert_eq!((d.recordings.of(&id), changed()), (None, 1));

        // Kept only until the last stage has ended.
        d.set(json!({ "keepRecordings": false }));
        let id = d.meeting().await;
        assert_eq!((d.has_sound(&id), changed()), (true, 0));
        d.recordings.ended(&id, Stage::People);
        d.recordings.written().await;
        assert_eq!((d.recordings.of(&id), changed()), (None, 1));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_link_is_no_file_of_a_recording() {
        let dir = test_dir("recordings-link");
        let r = recordings_in(&dir);
        let elsewhere = dir.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(elsewhere.join(WAV), "not ours").unwrap();
        let there = dir.join("recordings");
        fs::create_dir_all(there.join("meeting_1_a")).unwrap();
        std::os::unix::fs::symlink(elsewhere.join(WAV), there.join("meeting_1_a").join(WAV)).unwrap();
        std::os::unix::fs::symlink(&elsewhere, there.join("meeting_2_b")).unwrap();
        for id in ["meeting_1_a", "meeting_2_b"] {
            assert_eq!((r.files(id), r.of(id)), (Files::default(), None), "{id}");
            r.delete(id, What::All).await.unwrap();
        }
        assert!(elsewhere.join(WAV).exists(), "and deleting takes the link only");
        // The whole folder can be in another place.
        fs::create_dir_all(elsewhere.join("meeting_3_c")).unwrap();
        fs::write(elsewhere.join("meeting_3_c").join(WAV), "ours").unwrap();
        fs::remove_dir_all(&there).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &there).unwrap();
        assert_eq!(r.of("meeting_3_c"), Some(Recording { sound: true, video: false, bytes: 4 }));
    }

    #[tokio::test]
    async fn a_start_leaves_alone_what_is_not_the_apps() {
        let dir = test_dir("recordings-foreign");
        let there = dir.join("recordings");
        // Half deleted, one in which nothing was ever written, and things of the user.
        for folder in ["meeting_5_half.going", "meeting_6_empty", "my own", "backup"] {
            fs::create_dir_all(there.join(folder)).unwrap();
        }
        fs::write(there.join("meeting_5_half.going").join(WAV), "half").unwrap();
        fs::write(there.join(".DS_Store"), "").unwrap();
        let d = run(&dir);
        // The user was faster than the clean-up.
        d.session.start().await.unwrap();
        d.session.send_audio(&sound(1));
        d.recordings.written().await;
        let running = d.newest();
        d.begin().await;
        let mut stay = [".DS_Store", "backup", "my own", &running];
        stay.sort();
        assert_eq!(d.folders(), stay);
    }

    #[tokio::test]
    async fn the_sound_of_a_running_session_is_not_broken_by_what_is_asked_meanwhile() {
        let dir = test_dir("recordings-running");
        let d = run(&dir);
        let old = d.meeting().await;
        let heard = sound(6);
        d.session.start().await.unwrap();
        d.session.send_audio(&heard[..3 * SECOND]);
        d.recordings.written().await;
        let id = d.newest();
        // As when the user deletes all recordings.
        d.recordings.delete(&old, What::All).await.unwrap();
        for what in [What::All, What::Picture] {
            assert_eq!(d.recordings.delete(&id, what).await.unwrap_err(), "This meeting is still going on. Its recording can be deleted when it is over.");
        }
        assert!(d.recordings.pack(&id).await.is_err() && d.recordings.other_side(&id).await.is_err());
        d.session.send_audio(&heard[3 * SECOND..]);
        d.hear("And the price is forty");
        d.session.finish().await.unwrap();
        d.recordings.written().await;
        assert!(fs::read(d.recordings.files(&id).sound.unwrap()).unwrap()[44..] == heard);
        assert_eq!(d.folders(), [&id[..]]);
        // Nothing that comes late brings it back.
        d.recordings.delete(&id, What::All).await.unwrap();
        d.recordings.sound(&id, &heard);
        d.recordings.written().await;
        assert_eq!(d.folders(), [""; 0]);
    }

    #[tokio::test]
    async fn the_end_of_one_meeting_does_not_let_the_next_go_on_behind_a_gap() {
        let dir = test_dir("recordings-two");
        let (go, may_go) = mpsc::channel::<Option<u64>>();
        let may_go = Mutex::new(may_go);
        // The disk hangs, and then has no room for the first meeting.
        let r = Recordings::with_room(dir.join("recordings"), settings_in(&dir), Arc::new(move |_| may_go.lock().unwrap().recv().ok().flatten()));
        let heard = sound(100);
        hand_on(&r, "meeting_1_a", &heard[..SECOND]);
        r.close("meeting_1_a");
        hand_on(&r, "meeting_2_b", &heard[..80 * SECOND]);
        assert!(r.problem().unwrap().contains("The disk does not answer."));
        go.send(Some(0)).unwrap();
        drop(go);
        r.written().await;
        assert!(r.problem().unwrap().contains("The disk does not answer."), "that is about the meeting that goes on");
        hand_on(&r, "meeting_2_b", &heard[80 * SECOND..]);
        r.close("meeting_2_b");
        r.written().await;
        let kept = fs::read(r.files("meeting_2_b").sound.unwrap()).unwrap()[44..].to_vec();
        assert!(kept.len() > 50 * SECOND && heard.starts_with(&kept), "{} bytes", kept.len());
        assert_eq!((r.problem(), names(&dir.join("recordings"))), (None, vec!["meeting_2_b".to_string()]));
    }

    #[tokio::test]
    async fn a_line_that_was_closed_stays_closed_and_the_sound_stays_ended() {
        let heard = sound(80);
        // The disk hangs, and the user closes the line about it. Then the disk answers, and has room or has none.
        for left in [None, Some(0)] {
            let dir = test_dir("recordings-seen");
            let (go, may_go) = mpsc::channel::<()>();
            let may_go = Mutex::new(may_go);
            let room = move |_: &Path| may_go.lock().unwrap().recv().ok().map_or(left, |()| None);
            let r = Recordings::with_room(dir.join("recordings"), settings_in(&dir), Arc::new(room));
            hand_on(&r, ID, &heard[..70 * SECOND]);
            assert!(r.problem().is_some());
            r.problem_seen();
            drop(go);
            r.written().await;
            hand_on(&r, ID, &heard[70 * SECOND..]);
            r.written().await;
            assert_eq!(r.problem(), None);
            r.close(ID);
            r.written().await;
            let kept = r.files(ID).sound.map(|file| fs::read(file).unwrap()[44..].to_vec());
            assert!(kept.is_none_or(|kept| left.is_none() && heard.starts_with(&kept)), "nothing goes on behind a gap");
        }
    }

    #[tokio::test]
    async fn nobody_is_told_that_something_is_deleted_when_nobody_did_it() {
        let dir = test_dir("recordings-dead");
        // Whoever writes breaks off.
        let r = Recordings::with_room(dir.join("recordings"), settings_in(&dir), Arc::new(|_| panic!("on purpose")));
        fs::create_dir_all(dir.join("recordings").join("meeting_0_old")).unwrap();
        r.sound(ID, &sound(1));
        assert_eq!(r.delete("meeting_0_old", What::All).await.unwrap_err(), "The recording could not be deleted.");
        assert!(r.pack(ID).await.is_err());
        r.written().await; // and nobody waits for it for ever
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_disk_that_takes_only_the_folder_keeps_nothing() {
        let dir = test_dir("recordings-only-folder");
        let folder = dir.join("recordings").join(ID);
        let full = folder.clone();
        // Looked at once the folder is there. From then on no file can be made in it.
        let room = move |_: &Path| fs::set_permissions(&full, std::os::unix::fs::PermissionsExt::from_mode(0o500)).ok().and(None);
        let r = Recordings::with_room(dir.join("recordings"), settings_in(&dir), Arc::new(room));
        r.sound(ID, &sound(1));
        r.written().await;
        assert!(r.problem().is_some() && !folder.exists());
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
            assert_eq!(names(&folder), ["people.open", "report.open", "session.open", PACKED]);
            assert_eq!(r.files(ID).sound, Some(folder.join(PACKED)));
            assert!(r.bytes() < 48_000, "{} bytes", r.bytes());
            assert!((seconds(&folder.join(PACKED)).await.unwrap() - 3.0).abs() < 0.1);

            let right = r.other_side(ID).await.unwrap();
            assert!((right.len() as f64 / 16_000.0 - 3.0).abs() < 0.1);
            assert_eq!(names(&folder).len(), 4, "what was unpacked for it is gone");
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
            assert_eq!(names(&folder), ["people.open", "report.open", "session.open", PACKED]);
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
            assert_eq!(names(&dir.join("recordings").join(ID)), ["people.open", "report.open", "session.open", PACKED]);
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
            d.begin().await;
            for id in ["meeting_1_a", "meeting_2_b"] {
                assert_eq!(names(&next.join("recordings").join(id)), ["people.open", PACKED]);
                assert!((d.recordings.other_side(id).await.unwrap().len() as i64 - 48_000).abs() < 1_600);
            }
        }

        #[tokio::test]
        async fn the_app_packs_a_sound_after_finish_and_on_its_way_out_leaves_that_to_the_next_start() {
            let dir = test_dir("recordings-after");
            let d = run(&dir);
            for leaving in [false, true] {
                d.leaving.store(leaving, Ordering::SeqCst);
                let id = d.meeting().await;
                let is_packed = |d: &Desk| d.recordings.files(&id).sound.unwrap().ends_with(PACKED);
                if leaving {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    assert!(!is_packed(&d));
                    let d = run(&after_a_kill(&dir));
                    d.begin().await;
                    assert!(is_packed(&d));
                } else {
                    until("the packed sound", || is_packed(&d)).await;
                }
            }
        }

        #[tokio::test]
        async fn a_sound_is_not_unpacked_into_the_room_that_the_transcript_needs() {
            let dir = test_dir("recordings-unpack");
            let left = Arc::new(Mutex::new(u64::MAX));
            let room = left.clone();
            let r = Recordings::with_room(dir.join("recordings"), settings_in(&dir), Arc::new(move |_| Some(*room.lock().unwrap())));
            hand_on(&r, ID, &tones());
            r.close(ID);
            r.pack(ID).await.unwrap();
            *left.lock().unwrap() = KEEPS_FREE + 2 * SECOND_BYTES;
            assert_eq!(r.other_side(ID).await.map(|side| side.len()), Err("the disk has no room to unpack it".into()));
            *left.lock().unwrap() = KEEPS_FREE + 4 * SECOND_BYTES;
            assert!(r.other_side(ID).await.is_ok());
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
                    drop(r.jobs.send(Job::Stored(id)));
                    r.written().await;
                    assert_eq!(names(&dir.join("recordings")), [""; 0], "after {wait} ms, by the setting: {off}");
                }
            }
        }
    }
}
