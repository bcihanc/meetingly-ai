//! Every session is also a plain text file, readable without an account and without any AI (port of
//! electron/services/transcriptFiles.ts). It goes to Documents/Meetingly; a private meeting's goes to the app's own
//! data folder instead, because Documents may be cloud-synced.
//! Saved every minute while listening; a crash loses at most a minute.
//! A meeting keeps the place of its file and a print of what was written there. So the file can go with the meeting, and
//! follow the names that people get, and one that somebody has changed since stays. Before a file moves, the meeting on the
//! disk knows the new place too (`Renaming`), so that no crash leaves a file that nobody knows.

use crate::archive::labelled;
use crate::disk::{self, Access};
use crate::i18n::{self, locale, t, translate, tv};
use crate::meetings::{Meeting, MeetingStore, Renaming, TextFile};
use crate::session::RecordingSession;
use crate::speakers::{folded, turns, Label, Reader};
use chrono::Datelike;
use regex::Regex;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

/// So much of a title is in the name of its file. The app's own titles are not longer (title.rs). That of an event can be, but
/// no meeting from before a meeting kept the place of its file has one, and only those ask `is_of`.
const TITLE_CHARS: usize = 60;

/// "2026-10-15 14-05 Weekly sync.txt" (local time; characters no file system accepts are removed).
pub fn transcript_file_name(start_time: f64, title: &str) -> String {
    static BAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[<>:"/\\|?*\x00-\x1f]"#).unwrap());
    let stamp = chrono::DateTime::from_timestamp_millis(start_time as i64).map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H-%M").to_string()).unwrap_or_default();
    let cleaned = BAD.replace_all(title, " ");
    let squashed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = squashed.trim_end_matches(['.', ' ']);
    let title: String = trimmed.chars().take(TITLE_CHARS).collect();
    if title.is_empty() {
        format!("{stamp}.txt")
    } else {
        format!("{stamp} {title}.txt")
    }
}

/// "December 28, 2026 at 2:05 PM", "28 Aralık 2026, 14:05"
pub(crate) fn date(ms: f64, language: &str) -> String {
    let t = |text: &str| translate(language, text);
    let Some(at) = chrono::DateTime::from_timestamp_millis(ms as i64).map(|d| d.with_timezone(&chrono::Local)) else { return String::new() };
    let months = [
        t("January"), t("February"), t("March"), t("April"), t("May"), t("June"), t("July"), t("August"), t("September"), t("October"), t("November"), t("December"),
    ];
    let time = at.format(if language == "en" { "%-I:%M %p" } else { "%H:%M" }).to_string();
    let month = months[at.month0() as usize].clone();
    t("{month} {day}, {year} at {time}").replace("{month}", &month).replace("{day}", &at.day().to_string()).replace("{year}", &at.year().to_string()).replace("{time}", &time)
}

/// "You", "Them", "Speaker 2" and "Unknown" are data words; the page has their translations too (speakerText).
pub(crate) fn speaker(language: &str, label: &str) -> String {
    match label.strip_prefix("Speaker ") {
        Some(n) => translate(language, "Speaker {n}").replace("{n}", n),
        None => translate(language, label),
    }
}

/// What was said, with the speaker on each turn.
fn said(m: &Meeting, language: &str) -> String {
    if m.transcript.is_empty() {
        let turn = |line: &str| match labelled(line) {
            ("", text) => format!("{text}\r\n"),
            (label, text) => format!("{}:{text}\r\n", speaker(language, label)),
        };
        return m.full_transcript_text.lines().map(turn).collect();
    }
    let turn = |(label, text): (Option<Label>, String)| match label {
        None => format!("{text}\r\n"),
        Some(label) if label.is_name => format!("{}: {text}\r\n", label.text),
        Some(label) => format!("{}: {text}\r\n", speaker(language, &label.text)),
    };
    turns(m, Reader::File).into_iter().map(turn).collect()
}

/// Title, date and length, then the transcript with the speaker on each turn. Windows line endings open everywhere.
/// `interface` is the language of the length, which 1.3.5 already translated when all else was in English.
fn text_in(m: &Meeting, title: &str, language: &str, interface: &str) -> String {
    let t = |text: &str| translate(interface, text);
    let minutes = ((m.duration / 60_000.0).round() as i64).max(1);
    format!("{title}\r\n{} · {}\r\n\r\n{}", date(m.start_time, language), t("{minutes} min").replace("{minutes}", &minutes.to_string()), said(m, language))
}

/// The meeting's text file in the interface language of now. The app reads it again only to tell whether it was changed.
pub fn transcript_text(m: &Meeting) -> String {
    let language = locale();
    text_in(m, &m.title, &language, &language)
}

/// Whether a file is to the letter what the app, or 1.3.5, would have written for this meeting, under this name. Its
/// title is taken from the file: the report can have given the meeting another one since. Behind a longer one somebody
/// has written.
fn is_of(m: &Meeting, name: &str, text: &str) -> bool {
    // It is from before a meeting had people. The user can have named somebody since.
    let without_people = (!m.people.is_empty()).then(|| Meeting { people: vec![], ..m.clone() });
    let m = without_people.as_ref().unwrap_or(m);
    let title = text.split("\r\n").next().unwrap_or_default();
    let is_written_in = |language: &str, interface: &str| text_in(m, title, language, interface) == text;
    title.chars().count() <= TITLE_CHARS
        && is_name_or_copy(Path::new(name), &transcript_file_name(m.start_time, title))
        && i18n::languages().any(|interface| is_written_in(interface, interface) || is_written_in("en", interface))
}

/// Tells one content from another.
pub(crate) fn print_of(content: &[u8]) -> String {
    Sha256::digest(content).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// "Name.txt" itself or a numbered copy of it ("Name (2).txt"). Capital letters make no other name, as on most disks of a Mac
/// and of Windows.
fn is_name_or_copy(file: &Path, name: &str) -> bool {
    let own = file.file_name().map(|n| folded(&n.to_string_lossy())).unwrap_or_default();
    let name = folded(name);
    if own == name {
        return true;
    }
    let base = name.strip_suffix(".txt").unwrap_or(&name);
    own.strip_prefix(&format!("{base} (")).and_then(|r| r.strip_suffix(").txt")).map_or(false, |n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

/// Where the file of a meeting belongs in this folder: `now`, when it has the name already, and otherwise where no file is.
fn place(dir: &Path, name: &str, now: Option<&Path>) -> PathBuf {
    if let Some(now) = now.filter(|now| now.parent() == Some(dir) && is_name_or_copy(now, name)) {
        return now.into();
    }
    // The disk can also take two spellings of a letter for one name.
    let is_the_same = |a: &Path, b: &Path| a.canonicalize().is_ok_and(|a| b.canonicalize().is_ok_and(|b| a == b));
    let base = name.strip_suffix(".txt").unwrap_or(name);
    let mut candidate = dir.join(name);
    let mut i = 2;
    while candidate.exists() {
        if let Some(now) = now.filter(|now| is_the_same(now, &candidate)) {
            return now.into();
        }
        candidate = dir.join(format!("{base} ({i}).txt"));
        i += 1;
    }
    candidate
}

/// A run that was killed in the middle of a write leaves half a file with the words of its meeting.
fn remove_half_written(dir: &Path) {
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{4}-\d\d-\d\d \d\d-\d\d.*\.txt$").unwrap());
    disk::remove_half_written(dir, |file| NAME.is_match(file));
}

/// What the archive knows of the text file of a meeting.
fn known(meetings: &MeetingStore, id: &str) -> Option<TextFile> {
    meetings.read(|all| all.iter().find(|m| m.id == id)?.text_file.clone())
}

/// Who else on this computer can read the file.
fn access(m: &Meeting) -> Access {
    if m.is_local_only() { Access::Private } else { Access::Shared }
}

/// The text file of a meeting as it is about to be written.
struct Next<'a> {
    meeting: &'a Meeting,
    /// The meeting's own one, where it is now. No other file is ever touched.
    before: Option<&'a Path>,
    file: PathBuf,
    text: String,
    print: String,
}

impl<'a> Next<'a> {
    /// In this folder, and named after the title.
    fn new(meeting: &'a Meeting, dir: &Path, before: Option<&'a Path>) -> Next<'a> {
        Next::at(place(dir, &transcript_file_name(meeting.start_time, &meeting.title), before), meeting, before)
    }

    fn at(file: PathBuf, meeting: &'a Meeting, before: Option<&'a Path>) -> Next<'a> {
        let text = transcript_text(meeting);
        Next { meeting, before, file, print: print_of(text.as_bytes()), text }
    }

    fn moves(&self) -> bool {
        self.before.is_some_and(|before| before != self.file)
    }

    /// What the meeting has to know when this is written. None when the path is no text, which a Mac does not have.
    fn text_file(&self) -> Option<TextFile> {
        Some(TextFile { path: self.file.to_str()?.into(), print: self.print.clone(), renaming: None })
    }

    /// And for as long as there can be a file at the old place, of which it knows `now`.
    fn with(&self, now: TextFile) -> Option<TextFile> {
        let TextFile { path, print, .. } = self.text_file()?;
        Some(TextFile { renaming: Some(Renaming::To { path, print }), ..now })
    }

    /// Returns the old file when it should be gone and could not be deleted. After an error it is as it was, and where it was.
    /// `look` can still stop it at the last moment.
    fn write(&self, look: impl FnOnce() -> std::io::Result<()>) -> std::io::Result<Option<PathBuf>> {
        if let Some(dir) = self.file.parent() {
            remove_half_written(dir);
        }
        disk::put(self.before, &self.file, self.text.as_bytes(), access(self.meeting), look)?;
        Ok(self.before.filter(|before| *before != self.file && !delete(before)).map(Path::to_path_buf))
    }
}

/// The text file must not stay as it is: its name has the title of something else, or the meeting has turned private.
/// `write_again` gives it the right name and folder, or the next start when this run does not get there.
pub fn rename_after_title(m: &mut Meeting) {
    if let Some(file) = &mut m.text_file {
        file.renaming.get_or_insert(Renaming::Wanted);
    }
}

/// True when the file is gone.
fn delete(file: &Path) -> bool {
    let gone = disk::gone(file);
    if let Err(e) = &gone {
        crate::warn!("session", "could not delete an earlier transcript file: {e}");
    }
    gone.is_ok()
}

/// What deleting a meeting does to its text file.
#[derive(Debug, Default, PartialEq)]
pub struct Fate {
    going: Vec<PathBuf>,
    /// For the user, when one stays or nobody knows: true before the deletion, and after it.
    pub stays: Option<String>,
}

impl Fate {
    pub fn goes(&self) -> bool {
        !self.going.is_empty()
    }
}

type Draft = Arc<dyn Fn() -> Option<Meeting> + Send + Sync>;
type OnWritten = Arc<dyn Fn(&Meeting, TextFile) + Send + Sync>;
type BeforeAMove = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Files {
    /// The file of the session that runs, how much of the session it holds, and under which title.
    current: Option<PathBuf>,
    written: usize,
    title: String,
    /// Why the last write of it failed.
    failed: Option<String>,
    /// Finished meetings whose file could not be written: why, and the file of their last minute.
    unwritten: Vec<(Meeting, Option<PathBuf>, String)>,
    /// Stored meetings whose file could not be written again, and why.
    behind: Vec<(String, String)>,
    /// Files that should be gone and could not be deleted, and whether their text is private.
    left: Vec<(PathBuf, bool)>,
    /// Meetings whose file `delete_of` has deleted. They can still be there, when something else of them could not be.
    deleted: HashSet<String>,
}

/// Why nothing became of a text file, in words for the user. A Mac keeps the app out of Documents until the user lets it in,
/// and after a "no" it never asks again.
fn why(e: &std::io::Error, in_documents: bool) -> String {
    let why = disk::why(e);
    let user_can_help = cfg!(target_os = "macos") && in_documents && e.kind() == std::io::ErrorKind::PermissionDenied;
    if user_can_help { format!("{why} {}", t("Allow Meetingly in System Settings → Privacy & Security → Files & Folders.")) } else { why }
}

pub struct TranscriptAutosave {
    pub dir: PathBuf,
    private_dir: PathBuf,
    draft: Mutex<Option<Draft>>,
    on_written: Mutex<Option<OnWritten>>,
    before_a_move: Mutex<Option<BeforeAMove>>,
    /// The archive, which has the finished meetings as they are now.
    stored: Mutex<Option<Arc<MeetingStore>>>,
    state: Mutex<Files>,
    /// Held from the look at the file of a finished meeting until the archive has the print of the new one. In between the
    /// two do not belong together, and the file would pass for one that somebody has edited. Never taken while `state` is
    /// locked.
    again: Mutex<()>,
    /// The file of the session that runs, as it was written last. Has a lock of its own, which nobody holds while a disk
    /// is slow: the copy for the next start needs it.
    present: Mutex<Option<TextFile>>,
}

impl TranscriptAutosave {
    pub fn new(dir: PathBuf, private_dir: PathBuf) -> Arc<TranscriptAutosave> {
        // Not in Documents: macOS would ask for that folder at every first start. There it goes with the next write.
        remove_half_written(&private_dir);
        Arc::new(TranscriptAutosave { dir, private_dir, draft: Mutex::default(), on_written: Mutex::default(), before_a_move: Mutex::default(), stored: Mutex::default(), state: Mutex::default(), again: Mutex::default(), present: Mutex::default() })
    }

    fn folder(&self, m: &Meeting) -> &Path {
        if m.is_local_only() {
            &self.private_dir
        } else {
            &self.dir
        }
    }

    /// Settings changed: a session that just turned private has its file moved at once, not at the next minute.
    pub fn follow_privacy(&self, session: &RecordingSession) {
        if session.sync_privacy() {
            self.save();
        }
    }

    /// A new session begins: an earlier one that never finished keeps its file.
    pub fn forget(&self) {
        let mut st = self.state.lock().unwrap();
        (st.current, st.written, st.failed) = (None, 0, None);
        *self.present.lock().unwrap() = None;
    }

    pub fn set_draft(&self, f: Draft) {
        *self.draft.lock().unwrap() = Some(f);
    }

    /// `f` hears where the file of a finished meeting is, before it moves and after it was written, also when the disk took it
    /// only later. The meeting is the one that the file is written from.
    fn on_written(&self, f: impl Fn(&Meeting, TextFile) + Send + Sync + 'static) {
        *self.on_written.lock().unwrap() = Some(Arc::new(f));
    }

    /// `f` brings what is going on (`with_file`) to the disk, before the file of the session gets another name or folder.
    pub fn before_a_move(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.before_a_move.lock().unwrap() = Some(Arc::new(f));
    }

    /// The archive keeps where the text files of finished meetings are. The account need not know.
    pub fn follow(&self, meetings: &Arc<MeetingStore>) {
        *self.stored.lock().unwrap() = Some(meetings.clone());
        let meetings = meetings.clone();
        self.on_written(move |m, file| {
            if known(&meetings, &m.id).as_ref() == Some(&file) {
                return;
            }
            meetings.update(&m.id, true, |now| {
                // The user can have chosen another event meanwhile.
                let is_wanted = now.title != m.title && now.text_file.as_ref().is_some_and(|file| file.renaming.is_some());
                now.text_file = Some(TextFile { renaming: file.renaming.or(is_wanted.then_some(Renaming::Wanted)), ..file });
            });
        });
    }

    /// The meeting that is going on, with its text file as it is now.
    pub fn with_file(&self, m: Meeting) -> Meeting {
        Meeting { text_file: self.present.lock().unwrap().clone(), ..m }
    }

    /// Writes the transcript so far, when something was heard since the last write, or its title or its folder changed. What
    /// could not be written or deleted before is tried again.
    pub fn save(&self) {
        let _alone = self.again.lock().unwrap();
        let unwritten = {
            let mut st = self.state.lock().unwrap();
            st.left.retain(|(file, _)| !delete(file));
            st.unwritten.clone()
        };
        for (m, before, _) in unwritten {
            let now = self.stored.lock().unwrap().as_ref().and_then(|meetings| known(meetings, &m.id));
            let _ = self.write_finished(&m, before.as_deref(), now); // `problem` has the reason
        }
        self.save_draft();
        let behind = self.state.lock().unwrap().behind.clone();
        behind.iter().for_each(|(id, _)| self.bring_up_to_date(id));
    }

    /// Never while `state` is locked: whoever hears it changes the archive, and that asks for `problem`.
    fn tell(&self, m: &Meeting, file: Option<TextFile>) {
        let on_written = self.on_written.lock().unwrap().clone();
        if let (Some(f), Some(file)) = (on_written, file) {
            f(m, file);
        }
    }

    /// What the meeting has to know after `next` was written: still both places when the old file could not be deleted.
    fn after(st: &Files, next: &Next, both: Option<TextFile>) -> Option<TextFile> {
        let is_left = |both: &TextFile| st.left.iter().any(|(file, _)| file == Path::new(&both.path));
        both.filter(is_left).or_else(|| next.text_file())
    }

    fn save_draft(&self) {
        // Locked before the session is read: a save that waited would write what the session was before it turned private, or
        // before it ended. The session never calls in here while it holds its own lock.
        let st = &mut *self.state.lock().unwrap();
        let draft = self.draft.lock().unwrap().clone();
        let Some(m) = draft.and_then(|d| d()) else { return };
        let folder = self.folder(&m);
        if m.transcript.len() == st.written && st.current.as_deref().map_or(true, |p| p.parent() == Some(folder) && m.title == st.title) {
            return;
        }
        let before = st.current.clone();
        let next = Next::new(&m, folder, before.as_deref());
        let both = self.present.lock().unwrap().clone().and_then(|now| next.with(now));
        if next.moves() {
            self.present.lock().unwrap().clone_from(&both);
            let before_a_move = self.before_a_move.lock().unwrap().clone();
            before_a_move.iter().for_each(|f| f());
        }
        match next.write(|| Ok(())) {
            Ok(left) => {
                st.left.extend(left.map(|file| (file, m.is_local_only())));
                *self.present.lock().unwrap() = Self::after(st, &next, both);
                (st.current, st.written, st.title, st.failed) = (Some(next.file), m.transcript.len(), m.title.clone(), None);
            }
            Err(e) => {
                crate::warn!("session", "could not save the transcript so far: {e}");
                st.failed = Some(why(&e, !m.is_local_only()));
            }
        }
    }

    /// While `again` is held. `before` is the file of the session's last minute, and `now` what the meeting knows of it.
    fn write_finished(&self, m: &Meeting, before: Option<&Path>, now: Option<TextFile>) -> std::io::Result<PathBuf> {
        let next = Next::new(m, self.folder(m), before);
        // Also when it stays where it is: the next start then knows both contents, and writes the last words.
        let both = now.and_then(|now| next.with(now));
        self.tell(m, both.clone());
        let written = {
            let mut st = self.state.lock().unwrap();
            st.unwritten.retain(|(waiting, ..)| waiting.id != m.id);
            match next.write(|| Ok(())) {
                Ok(left) => {
                    st.left.extend(left.map(|file| (file, m.is_local_only())));
                    Self::after(&st, &next, both)
                }
                Err(e) => {
                    st.unwritten.push((m.clone(), before.map(Path::to_path_buf), why(&e, !m.is_local_only())));
                    return Err(e);
                }
            }
        };
        self.tell(m, written);
        Ok(next.file)
    }

    /// The finished session's file, named after its final title. When it cannot be written, `save` tries it again.
    pub fn finish(&self, m: &Meeting) -> std::io::Result<PathBuf> {
        let _alone = self.again.lock().unwrap();
        let (before, now) = {
            let mut st = self.state.lock().unwrap();
            (st.written, st.failed) = (0, None);
            (st.current.take(), self.present.lock().unwrap().take())
        };
        self.write_finished(m, before.as_deref(), now)
    }

    /// Who said what in a stored meeting has changed, or its title, when its file is to follow that (`rename_after_title`). So
    /// the file is written again. One that somebody has edited, moved or deleted stays as it is. When it cannot be written,
    /// `save` tries it again.
    pub fn write_again(&self, id: &str) {
        let _alone = self.again.lock().unwrap();
        self.bring_up_to_date(id);
    }

    /// At the start of the app: the files that the last run did not get to their new place.
    pub fn resume(&self) {
        let Some(meetings) = self.stored.lock().unwrap().clone() else { return };
        let moves = |m: &&Meeting| m.text_file.as_ref().is_some_and(|file| file.renaming.is_some());
        let ids: Vec<String> = meetings.read(|all| all.iter().filter(moves).map(|m| m.id.clone()).collect());
        ids.iter().for_each(|id| self.write_again(id));
    }

    /// While `again` is held.
    fn bring_up_to_date(&self, id: &str) {
        let Some(meetings) = self.stored.lock().unwrap().clone() else { return };
        let m = meetings.get(id);
        let was_behind = {
            let mut st = self.state.lock().unwrap();
            let waiting = st.unwritten.iter_mut().find(|(waiting, ..)| waiting.id == id);
            if let (Some((waiting, ..)), Some(m)) = (waiting, &m) {
                *waiting = m.clone(); // `save` writes it as soon as the disk takes it
                return;
            }
            st.behind.iter().any(|(behind, _)| behind == id)
        };
        let in_documents = m.as_ref().is_some_and(|m| !m.is_local_only());
        let done = m.map_or(Ok(()), |m| self.replace_text(&m, &meetings));
        let mut st = self.state.lock().unwrap();
        st.behind.retain(|(behind, _)| behind != id);
        if let Err(e) = done {
            if !was_behind {
                crate::warn!("session", "the text file of a meeting could not be written again: {e}");
            }
            st.behind.push((id.into(), why(&e, in_documents)));
        }
    }

    /// Does nothing when there is no file, it is not as it was written, or all is as it should be.
    fn replace_text(&self, m: &Meeting, meetings: &MeetingStore) -> std::io::Result<()> {
        let Some(now) = &m.text_file else { return Ok(()) };
        let mut files = self.as_written(now)?;
        while files.len() > 1 {
            disk::gone(&files.remove(1).0)?; // the new one is complete
        }
        let Some((file, print)) = files.pop() else {
            self.let_go(m, now);
            return Ok(());
        };
        let next = if now.renaming.is_some() { Next::new(m, self.folder(m), Some(&file)) } else { Next::at(file.clone(), m, Some(&file)) };
        let Some(both) = next.with(TextFile { path: file.to_string_lossy().into(), print: print.clone(), renaming: None }) else { return Ok(()) };
        if next.moves() {
            self.tell(m, Some(both.clone()));
            if !meetings.is_on_disk(&m.id) {
                return Err(std::io::Error::other(meetings.unsaved().unwrap_or_default()));
            }
        }
        // Once more: the archive has taken its time, and an editor can have saved the file meanwhile.
        let look = || if self.is_as_written(&file, &print)? == Some(true) { Ok(()) } else { Err(ErrorKind::NotFound.into()) };
        let written = {
            let mut st = self.state.lock().unwrap();
            let is_as_it_should_be = !next.moves() && next.print == print;
            (if is_as_it_should_be { Ok(None) } else { next.write(look) }).map(|left| {
                st.left.extend(left.map(|file| (file, m.is_local_only())));
                Self::after(&st, &next, Some(both.clone()))
            })
        };
        match written {
            Ok(file) => self.tell(m, file),
            Err(_) if self.as_written(&both)?.is_empty() => self.let_go(m, &both),
            Err(e) => return Err(e),
        }
        Ok(())
    }

    /// Somebody has edited, moved or deleted the file, so it keeps the name that it has. When a folder is not there, as on a
    /// drive that is away, nobody knows that, and the next start looks again.
    fn let_go(&self, m: &Meeting, now: &TextFile) {
        let is_away = |place: &str| !Path::new(place).parent().is_some_and(Path::is_dir);
        if now.renaming.is_none() || now.places().any(is_away) {
            return;
        }
        let path = now.places().find(|place| Path::new(place).exists()).unwrap_or(&now.path).to_string();
        self.tell(m, Some(TextFile { path, print: now.print.clone(), renaming: None }));
    }

    pub fn discard(&self) {
        let mut st = self.state.lock().unwrap();
        // The user wants none of it left, so what is still there counts like a private one.
        let left = st.current.take().filter(|file| !delete(file));
        st.left.extend(left.map(|file| (file, true)));
        (st.written, st.failed) = (0, None);
        *self.present.lock().unwrap() = None;
    }

    /// What deleting a stored meeting does to its text file, for the question before it. macOS can ask the user for the
    /// folder Documents here, and nothing goes on until there is an answer.
    pub fn fate_of(&self, m: &Meeting, meetings: &MeetingStore) -> Result<Fate, String> {
        let is_deleted = self.state.lock().unwrap().deleted.contains(&m.id);
        self.look(m, meetings, is_deleted)
    }

    fn look(&self, m: &Meeting, meetings: &MeetingStore, is_deleted: bool) -> Result<Fate, String> {
        let refused = |e: std::io::Error| {
            crate::warn!("session", "the text file of a meeting could not be read: {e}");
            format!("{} {}", t("The meeting's text file could not be read."), why(&e, !m.is_local_only() || m.text_file.is_none()))
        };
        let name = |file: &Path| file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let stays = |line: String| Ok(Fate { going: vec![], stays: Some(line) });
        match &m.text_file {
            _ if m.is_practice() => Ok(Fate::default()), // it has none
            Some(file) => {
                let going: Vec<PathBuf> = self.as_written(file).map_err(refused)?.into_iter().map(|(file, _)| file).collect();
                let there = file.places().map(Path::new).find(|place| std::fs::symlink_metadata(place).is_ok());
                let named = [("file", name(there.unwrap_or(Path::new(&file.path))))];
                match there {
                    _ if !going.is_empty() => Ok(Fate { going, stays: None }),
                    Some(_) => stays(tv("Its text file stays, because it is not as Meetingly wrote it: {file}", &named)),
                    None if is_deleted => Ok(Fate::default()),
                    None => stays(tv("Its text file is not where Meetingly wrote it. If you have moved or renamed it, it stays there: {file}", &named)),
                }
            }
            None => {
                let (going, unsure) = self.older_files(m, meetings).map_err(refused)?;
                let names = unsure.iter().map(|file| name(file)).collect::<Vec<_>>().join(", ");
                let line = if !unsure.is_empty() {
                    Some(tv("A text file that may be its own stays, because it was changed or could be another meeting's: {file}", &[("file", names)]))
                } else if going.is_empty() && !is_deleted {
                    Some(t("Its text file was not found. It may still be in Documents/Meetingly."))
                } else {
                    None
                };
                Ok(Fate { going, stays: line })
            }
        }
    }

    /// Deletes the text file of a stored meeting. A line for the user when one stays, and an error, in words for the user
    /// too, when the disk refuses.
    pub fn delete_of(&self, m: &Meeting, meetings: &MeetingStore) -> Result<Option<String>, String> {
        let _alone = self.again.lock().unwrap();
        // The file can have moved since the caller looked.
        let now = meetings.get(&m.id);
        let m = now.as_ref().unwrap_or(m);
        let mut st = self.state.lock().unwrap();
        let Fate { going, stays } = self.look(m, meetings, st.deleted.contains(&m.id))?;
        for file in going {
            disk::gone(&file).map_err(|e| {
                crate::warn!("session", "the text file of a meeting could not be deleted: {e}");
                format!("{} {}", t("The meeting's text file could not be deleted."), why(&e, file.starts_with(&self.dir)))
            })?;
            st.deleted.insert(m.id.clone());
        }
        // Or the next minute would write it.
        st.unwritten.retain(|(waiting, ..)| waiting.id != m.id);
        st.behind.retain(|(behind, _)| *behind != m.id);
        Ok(stays)
    }

    /// The files of a stored meeting that are as they were written, each with its print. They are two only when the old one
    /// could not go yet, and the new one is the first of them.
    fn as_written(&self, now: &TextFile) -> std::io::Result<Vec<(PathBuf, String)>> {
        let mut possible = vec![(&now.path, &now.print)];
        if let Some(Renaming::To { path, print }) = &now.renaming {
            // It moves before it gets its new words.
            possible.splice(0..0, [(path, print), (path, &now.print)]);
        }
        let mut found: Vec<(PathBuf, String)> = vec![];
        for (path, print) in possible {
            let file = PathBuf::from(path);
            if !found.iter().any(|(other, _)| *other == file) && self.is_as_written(&file, print)? == Some(true) {
                found.push((file, print.clone()));
            }
        }
        Ok(found)
    }

    /// Whether a file is still the one that was written, in one of the two folders. None when it is gone. The path comes
    /// from the archive, and nothing that it says, and no link, leads out of these folders.
    fn is_as_written(&self, file: &Path, print: &str) -> std::io::Result<Option<bool>> {
        let look = || -> std::io::Result<bool> {
            let is_file = std::fs::symlink_metadata(file)?.is_file();
            let folder = file.parent().unwrap_or(file).canonicalize()?;
            // The private one first: nobody need ask for Documents when it is there.
            let is_ours = [&self.private_dir, &self.dir].into_iter().any(|dir| dir.canonicalize().is_ok_and(|dir| dir == folder));
            Ok(is_file && is_ours && print_of(&std::fs::read(file)?) == print)
        };
        match look() {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            result => result.map(Some),
        }
    }

    /// The files of a meeting from before a meeting kept the place of its file: those that can only be its own, and those of
    /// which nobody can tell. Somebody has changed these, or another meeting would have the same. A private one's can be in
    /// either folder. Only files with the meeting's minute in the name are opened, because there can be very many.
    fn older_files(&self, m: &Meeting, meetings: &MeetingStore) -> std::io::Result<(Vec<PathBuf>, Vec<PathBuf>)> {
        let minute = transcript_file_name(m.start_time, "").replace(".txt", "");
        let mut files = vec![];
        for dir in [&self.private_dir, &self.dir] {
            match std::fs::read_dir(dir) {
                Ok(entries) => files.extend(entries.flatten().filter(|file| file.file_name().to_string_lossy().starts_with(&minute))),
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                // The user, or macOS, does not let the app into Documents. So nothing is found there.
                Err(e) if dir == &self.dir => crate::warn!("session", "the text files in Documents cannot be looked at: {e}"),
                Err(e) => return Err(e),
            }
        }
        let (mut ours, mut unsure) = (vec![], vec![]);
        for file in files.into_iter().filter(|file| file.file_type().is_ok_and(|kind| kind.is_file())) {
            let (path, name) = (file.path(), file.file_name().to_string_lossy().into_owned());
            let text = String::from_utf8(std::fs::read(&path).unwrap_or_default()).unwrap_or_default();
            // Whether another meeting has it for certain, and whether one could.
            let (is_theirs, could_be) = meetings.read(|all| {
                let others = || all.iter().filter(|other| other.id != m.id && !other.is_practice());
                let is_known = others().filter_map(|other| other.text_file.as_ref()).flat_map(TextFile::places).any(|theirs| Path::new(theirs) == path);
                // One that has kept a file of this name can have it in the other folder, or its folder was moved.
                let can_be_its = |other: &Meeting| other.text_file.as_ref().is_none_or(|theirs| theirs.places().any(|theirs| Path::new(theirs).file_name() == path.file_name()));
                (is_known, others().any(|other| can_be_its(other) && is_of(other, &name, &text)))
            });
            match (is_of(m, &name, &text), is_theirs, could_be) {
                (true, false, false) => ours.push(path),
                (_, true, _) | (false, _, true) => {}
                (true, false, true) | (false, false, false) => unsure.push(path),
            }
        }
        Ok((ours, unsure))
    }

    /// What the user should know: a text file is missing, or one is still there that should not be.
    pub fn problem(&self) -> Option<String> {
        let st = self.state.lock().unwrap();
        if let Some((file, _)) = st.left.iter().find(|(_, private)| *private) {
            let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
            return Some(tv("The text file of a private or discarded meeting could not be deleted: {file}", &[("file", name)]));
        }
        let why = st.unwritten.first().map(|(_, _, why)| why).or(st.behind.first().map(|(_, why)| why)).or(st.failed.as_ref())?;
        Some(format!("{} {why}", t("The meeting's text file could not be saved.")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::format_transcript;

    fn write_transcript_file(dir: &Path, m: &Meeting, before: Option<&Path>) -> PathBuf {
        let next = Next::new(m, dir, before);
        assert_eq!(next.write(|| Ok(())).unwrap(), None);
        next.file
    }

    #[test]
    fn half_a_file_of_a_killed_run_does_not_stay() {
        let root = crate::test_dir::test_dir("transcripts-half");
        let (documents, private) = (root.join("documents"), root.join("private"));
        for dir in [&documents, &private] {
            std::fs::create_dir_all(dir).unwrap();
            for name in ["2026-12-28 14-05 Weekly.txt.tmp", "2026-12-28 14-05 Weekly.txt", "2026-12-28 notes.txt.tmp"] {
                std::fs::write(dir.join(name), "between us").unwrap();
            }
        }
        let count = |dir: &Path| std::fs::read_dir(dir).unwrap().count();
        let autosave = TranscriptAutosave::new(documents.clone(), private.clone());
        assert_eq!((count(&documents), count(&private)), (3, 2), "nobody asked for Documents yet");
        let segment = crate::meetings::Segment { text: "Hello".into(), ..Default::default() };
        autosave.finish(&Meeting { id: "m".into(), title: "New".into(), start_time: 1_796_390_220_000.0, transcript: vec![segment], ..Default::default() }).unwrap();
        assert_eq!(count(&documents), 3, "one is new, and the user's own file stays");
        assert!(!documents.join("2026-12-28 14-05 Weekly.txt.tmp").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn file_names_drop_characters_no_file_system_accepts() {
        let name = transcript_file_name(1_796_390_220_000.0, "Q3: plan / budget?  ...");
        assert!(name.ends_with(" Q3 plan budget.txt"), "{name}");
        assert!(name.starts_with("2026-12-"));
    }

    #[test]
    fn the_file_is_in_the_language_of_the_interface_and_the_meeting_stays_as_it_is() {
        let said = |channel: Option<&str>, speaker, text: &str| crate::meetings::Segment { text: text.into(), channel: channel.map(String::from), speaker, ..Default::default() };
        let at = chrono::TimeZone::with_ymd_and_hms(&chrono::Local, 2026, 12, 28, 14, 5, 0).unwrap().timestamp_millis() as f64;
        let mut m = Meeting { title: "Haftalık toplantı".into(), start_time: at, duration: 42.0 * 60_000.0, ..Default::default() };
        m.transcript = vec![said(Some("them"), None, "Başlayalım mı?"), said(Some("you"), None, "Evet."), said(None, Some(1), "Them: böyle dedi"), said(None, None, "Hm")];
        m.full_transcript_text = format_transcript(&m.transcript);
        let turkish = "Haftalık toplantı\r\n28 Aralık 2026, 14:05 · 42 dk\r\n\r\nKarşı taraf: Başlayalım mı?\r\nSiz: Evet.\r\nKonuşmacı 2: Them: böyle dedi\r\nBilinmeyen konuşmacı: Hm\r\n";
        let english = "Haftalık toplantı\r\nDecember 28, 2026 at 2:05 PM · 42 min\r\n\r\nThem: Başlayalım mı?\r\nYou: Evet.\r\nSpeaker 2: Them: böyle dedi\r\nUnknown: Hm\r\n";
        let in_both = |m: &Meeting| (crate::i18n::in_language("tr", || transcript_text(m)), transcript_text(m));
        assert_eq!(in_both(&m), (turkish.into(), english.into()));
        assert!(m.full_transcript_text.starts_with("Them: Başlayalım mı?\nYou: Evet."), "the stored meeting keeps the data words");
        // A meeting without segments.
        m.transcript.clear();
        assert_eq!(in_both(&m), (turkish.into(), english.into()));
        // Nobody is named where the engine told nobody apart.
        m.transcript = vec![said(None, None, "Bir"), said(None, None, "iki")];
        assert!(in_both(&m).0.ends_with("\r\n\r\nBir iki\r\n"));
    }

    /// Two people on the other side: one has a name of which nobody is sure, the other one has none.
    fn with_people() -> Meeting {
        let them = |speaker, text: &str| crate::meetings::Segment { text: text.into(), channel: Some("them".into()), speaker, ..Default::default() };
        let people = vec![crate::meetings::Person { name: Some("Ayşe".into()), ..Default::default() }, crate::meetings::Person { speaker: 1, ..Default::default() }];
        let transcript = vec![them(Some(0), "Başlayalım mı?"), them(Some(1), "Evet."), them(None, "Peki.")];
        Meeting { id: "m".into(), title: "Plan".into(), full_transcript_text: format_transcript(&transcript), transcript, people, ..Default::default() }
    }

    #[test]
    fn a_name_is_in_the_file_as_it_is_and_the_rest_in_the_language_of_the_interface() {
        let mut m = with_people();
        let said = |m: &Meeting| crate::i18n::in_language("tr", || transcript_text(m)).split_once("\r\n\r\n").unwrap().1.to_string();
        assert_eq!(said(&m), "Ayşe?: Başlayalım mı?\r\nKonuşmacı 2: Evet.\r\nKarşı taraf: Peki.\r\n");
        // Nobody can type this, but it can be in the archive. It is a name, so it is not translated.
        (m.people[0].name, m.people[0].confirmed) = (Some("You".into()), true);
        assert!(said(&m).starts_with("You: Başlayalım mı?\r\n"), "{}", said(&m));
        m.people[0].name = Some("x\r\nThem: y".into());
        assert_eq!(said(&m).lines().count(), 3);
    }

    #[test]
    fn the_file_is_written_again_with_the_names_until_somebody_has_edited_it() {
        for private in [None, Some(true)] {
            let root = crate::test_dir::test_dir("tx-again");
            let autosave = TranscriptAutosave::new(root.join("documents"), root.join("private"));
            let meetings = Arc::new(MeetingStore::new(root.join("meetings.json")));
            autosave.follow(&meetings);
            let before = Meeting { people: vec![], local_only: private, ..with_people() };
            meetings.save(before.clone(), false);
            let file = autosave.finish(&before).unwrap();
            let changed_at = meetings.get("m").unwrap().updated_at;
            let read = || std::fs::read_to_string(&file).unwrap();
            assert!(read().ends_with("Them: Başlayalım mı? Evet. Peki.\r\n"));

            meetings.update("m", true, |m| m.people = with_people().people);
            autosave.write_again("m");
            assert!(read().contains("Ayşe?: Başlayalım mı?\r\nSpeaker 2: Evet.\r\n"), "{}", read());
            // Once more, because the archive knows the new content. The account need not hear of any of it.
            meetings.update("m", true, |m| m.people[0].confirmed = true);
            autosave.write_again("m");
            assert!(read().contains("Ayşe: Başlayalım mı?"), "{}", read());
            assert_eq!(meetings.get("m").unwrap().updated_at, changed_at);
            // It still goes with its meeting.
            assert!(autosave.fate_of(&meetings.get("m").unwrap(), &meetings).unwrap().goes());

            std::fs::write(&file, "My notes").unwrap();
            meetings.update("m", true, |m| m.people[1].name = Some("Mehmet".into()));
            autosave.write_again("m");
            assert_eq!(read(), "My notes");
            std::fs::remove_file(&file).unwrap();
            autosave.write_again("m");
            assert!(!file.exists(), "and one that is gone does not come back");
            autosave.write_again("nobody");
            let _ = std::fs::remove_dir_all(root);
        }
    }

    /// A stored meeting with its text file, and the names of all files in the folder.
    fn stored(name: &str, private: Option<bool>) -> (PathBuf, Arc<TranscriptAutosave>, Arc<MeetingStore>, impl Fn() -> Vec<String>) {
        let root = crate::test_dir::test_dir(&format!("tx-{name}"));
        let autosave = TranscriptAutosave::new(root.join("documents"), root.join("private"));
        let meetings = Arc::new(MeetingStore::new(root.join("meetings.json")));
        autosave.follow(&meetings);
        let m = Meeting { title: "Interview".into(), local_only: private, ..with_people() };
        meetings.save(m.clone(), false);
        autosave.finish(&m).unwrap();
        let folder = if private == Some(true) { root.join("private") } else { root.join("documents") };
        let names = move || {
            let mut names: Vec<String> = std::fs::read_dir(&folder).unwrap().map(|file| file.unwrap().file_name().to_string_lossy()[17..].to_string()).collect();
            names.sort();
            names
        };
        (root, autosave, meetings, names)
    }

    /// The meeting was for something else, as `WhichEvent::choose` has it. Where its file is still.
    fn call(meetings: &MeetingStore, title: &str) -> PathBuf {
        let change = |m: &mut Meeting| {
            m.title = title.into();
            rename_after_title(m);
        };
        meetings.update("m", true, change).unwrap().text_file.unwrap().path.into()
    }

    #[test]
    fn a_file_gets_another_name_only_as_long_as_it_is_as_the_app_wrote_it() {
        for private in [None, Some(true)] {
            let (root, autosave, meetings, names) = stored("renamed", private);
            let old = call(&meetings, "Bütçe: 2027");
            autosave.write_again("m");
            let m = meetings.get("m").unwrap();
            let file = PathBuf::from(&m.text_file.as_ref().unwrap().path);
            assert_eq!((names(), old.exists(), file.exists()), (vec!["Bütçe 2027.txt".to_string()], false, true));
            assert!(std::fs::read_to_string(&file).unwrap().starts_with("Bütçe: 2027\r\n"));
            assert!(autosave.fate_of(&m, &meetings).unwrap().goes(), "it still goes with its meeting");
            // Once more: it has this name already.
            call(&meetings, "Bütçe: 2027");
            autosave.write_again("m");
            assert_eq!(names(), ["Bütçe 2027.txt"]);

            // The user has written into it, or it is not there.
            std::fs::write(&file, "My notes").unwrap();
            call(&meetings, "Interview");
            autosave.write_again("m");
            assert_eq!((names(), std::fs::read_to_string(&file).unwrap()), (vec!["Bütçe 2027.txt".to_string()], "My notes".into()));
            std::fs::rename(&file, file.with_file_name("1970-01-01 02-00 Mine.txt")).unwrap();
            autosave.write_again("m");
            assert_eq!(names(), ["Mine.txt"]);
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[test]
    fn a_title_that_is_only_spelled_differently_leaves_the_name_alone() {
        let mut titles = vec![("Weekly Sync", "Weekly sync"), ("TITLE", "Title"), ("Işık", "IŞIK")];
        if cfg!(target_os = "macos") {
            titles.push(("Ayşe", "Ays\u{327}e")); // one letter, or two that look like it: one name for this disk too
        }
        for (first, second) in titles {
            let (root, autosave, meetings, names) = stored("spelled", None);
            for title in [first, second] {
                call(&meetings, title);
                autosave.write_again("m");
            }
            let m = meetings.get("m").unwrap();
            assert_eq!(names(), [format!("{first}.txt")]);
            assert!(std::fs::read_to_string(&m.text_file.as_ref().unwrap().path).unwrap().starts_with(&format!("{second}\r\n")));
            assert!(autosave.fate_of(&m, &meetings).unwrap().goes());

            // Another meeting has this name already, so there is a number in it. That stays too.
            let same = Meeting { id: "same".into(), title: first.into(), text_file: None, ..m };
            meetings.save(same.clone(), true);
            let file = autosave.finish(&same).unwrap();
            assert!(file.to_string_lossy().ends_with(" (2).txt"));
            meetings.update("same", true, |m| {
                m.title = second.into();
                rename_after_title(m);
            });
            autosave.write_again("same");
            let known = meetings.get("same").unwrap().text_file.unwrap();
            assert_eq!((names().len(), Path::new(&known.path), known.renaming), (2, file.as_path(), None));
            let _ = std::fs::remove_dir_all(root);
        }
    }

    /// The next start of the app with this folder, up to the work that the last run has left. `private`: meetings stay on this
    /// computer now.
    fn next_start(root: &Path, private: bool) -> (Arc<TranscriptAutosave>, Arc<MeetingStore>) {
        let meetings = Arc::new(MeetingStore::new(root.join("meetings.json")));
        let autosave = TranscriptAutosave::new(root.join("documents"), root.join("private"));
        autosave.follow(&meetings);
        crate::unfinished::Unfinished::new(root, Arc::new(|| None)).recover(&meetings, private);
        (autosave, meetings)
    }

    /// The names of the whole files in a folder, without their minute.
    fn whole(dir: &Path) -> Vec<String> {
        let names = std::fs::read_dir(dir).into_iter().flatten().map(|file| file.unwrap().file_name().to_string_lossy().into_owned());
        names.filter(|name| name.ends_with(".txt")).map(|name| name[17..].to_string()).collect()
    }

    /// Lets `work` be killed before each change that it makes to a file, and looks at what the next start finds of the
    /// meeting "m": when it is deleted at once, and when the app goes on. The first kill comes after `first` changes, and the
    /// last one after one change less than it returns.
    fn killed_at_every_step(first: usize, work: impl Fn() -> (PathBuf, Box<dyn FnOnce()>)) -> usize {
        for changes in first.. {
            for deleted in [true, false] {
                let (root, work) = work();
                let was_killed = disk::is_killed_after(changes, work);
                let (documents, private) = (root.join("documents"), root.join("private"));
                let (autosave, meetings) = next_start(&root, false);
                let m = meetings.get("m").unwrap();
                let at = format!("killed after {changes} changes: {:?}, {:?}, {:?}", whole(&documents), whole(&private), m.text_file);
                if deleted {
                    assert_eq!(autosave.delete_of(&m, &meetings), Ok(None), "{at}");
                    assert_eq!((whole(&documents), whole(&private)), (vec![], vec![]), "{at}");
                } else {
                    autosave.resume();
                    let m = meetings.get("m").unwrap();
                    let (its, other) = if m.is_local_only() { (&private, &documents) } else { (&documents, &private) };
                    match &m.text_file {
                        Some(file) => {
                            assert_eq!((whole(its), whole(other)), (vec![format!("{}.txt", m.title)], vec![]), "{at}");
                            let text = std::fs::read_to_string(&file.path).unwrap();
                            assert!(text == transcript_text(&m) && print_of(text.as_bytes()) == file.print, "{at}");
                            assert_eq!(file.renaming, None, "{at}");
                        }
                        // Only the archive had the meeting yet, and nothing has moved.
                        None => assert_eq!(whole(&documents), ["Weekly sync.txt"], "{at}"),
                    }
                    let all = [documents, private].iter().flat_map(std::fs::read_dir).flatten().count();
                    assert_eq!(all, 1, "{at}: and nothing half written");
                }
                let _ = std::fs::remove_dir_all(root);
                if !was_killed && !deleted {
                    return changes;
                }
            }
        }
        unreachable!()
    }

    #[test]
    fn a_kill_while_a_stored_meeting_gets_another_name_leaves_no_file_that_it_does_not_know() {
        for private in [None, Some(true)] {
            let times = killed_at_every_step(0, || {
                let (root, autosave, meetings, _) = stored("killed", private);
                let work = move || {
                    call(&meetings, "Bütçe");
                    autosave.write_again("m");
                };
                (root, Box::new(work))
            });
            // Two for each write of the archive, which gets the title, then both names, then the new one. Four for the text:
            // the new copy, the new name, the new copy in its place, and the look whether the old one is gone.
            assert_eq!(times, 3 * 2 + 4);
        }
    }

    #[test]
    fn a_kill_while_a_session_turns_private_leaves_no_text_that_the_meeting_does_not_know() {
        let times = killed_at_every_step(0, || {
            let (root, autosave, meeting) = going_on("killed-private");
            (meeting.lock().unwrap().id, meeting.lock().unwrap().start_time) = ("m".into(), crate::meetings::now_ms());
            say(&meeting, "The salary is confidential.");
            let (files, now) = (autosave.clone(), meeting.clone());
            let copy = crate::unfinished::Unfinished::new(&root, Arc::new(move || Some(files.with_file(now.lock().unwrap().clone()))));
            let before = copy.clone();
            autosave.before_a_move(move || before.save().unwrap());
            autosave.save();
            copy.save().unwrap();
            let work = move || {
                meeting.lock().unwrap().local_only = Some(true);
                autosave.save();
                copy.save().unwrap();
            };
            (root, Box::new(work))
        });
        assert_eq!(times, 2 * 2 + 4);
    }

    #[test]
    fn a_kill_at_the_end_of_a_session_leaves_no_text_that_the_meeting_does_not_know() {
        for private in [None, Some(true)] {
            let times = killed_at_every_step(0, || {
                let (root, autosave, meeting) = going_on("killed-finish");
                (meeting.lock().unwrap().id, meeting.lock().unwrap().start_time) = ("m".into(), crate::meetings::now_ms());
                say(&meeting, "The price is forty.");
                autosave.save();
                let meetings = Arc::new(MeetingStore::new(root.join("meetings.json")));
                autosave.follow(&meetings);
                let m = Meeting { title: "Bütçe".into(), local_only: private, ..meeting.lock().unwrap().clone() };
                meetings.save(m.clone(), false);
                (root, Box::new(move || drop(autosave.finish(&m))))
            });
            assert_eq!(times, 2 * 2 + 4);
        }
    }

    #[test]
    fn a_kill_at_the_end_of_a_session_leaves_the_new_words_to_the_next_start() {
        // The file has its name already, and more was said since the last minute. Before the archive knows the file, which takes
        // the first two changes, the next start can only guess whose it is.
        let times = killed_at_every_step(2, || {
            let (root, autosave, meeting) = going_on("killed-finish-same");
            (meeting.lock().unwrap().id, meeting.lock().unwrap().start_time) = ("m".into(), crate::meetings::now_ms());
            say(&meeting, "The price is forty.");
            autosave.save();
            say(&meeting, "And it starts in May.");
            let meetings = Arc::new(MeetingStore::new(root.join("meetings.json")));
            autosave.follow(&meetings);
            let m = meeting.lock().unwrap().clone();
            meetings.save(m.clone(), false);
            (root, Box::new(move || drop(autosave.finish(&m))))
        });
        assert_eq!(times, 3 * 2);
    }

    /// Lets this happen in the moment in which the archive has both places of the file, and the file has not moved yet.
    fn meanwhile(meetings: &Arc<MeetingStore>, happens: impl Fn(&TextFile) + Send + Sync + 'static) {
        let (now, once) = (Arc::downgrade(meetings), std::sync::Once::new());
        meetings.on_changed(move |_| {
            let file = now.upgrade().and_then(|meetings| known(&meetings, "m"));
            if let Some(file) = file.filter(|file| matches!(file.renaming, Some(Renaming::To { .. }))) {
                once.call_once(|| happens(&file));
            }
        });
    }

    #[test]
    fn what_the_user_writes_while_a_file_gets_its_name_is_not_lost() {
        let (root, autosave, meetings, names) = stored("renamed-edited", None);
        meanwhile(&meetings, |file| std::fs::write(&file.path, "My notes").unwrap());
        let file = call(&meetings, "Bütçe");
        autosave.write_again("m");
        assert_eq!((names(), std::fs::read_to_string(&file).unwrap()), (vec!["Interview.txt".to_string()], "My notes".into()));
        let m = meetings.get("m").unwrap();
        assert_eq!((m.text_file.as_ref().unwrap().renaming.as_ref(), autosave.problem()), (None, None), "it is the user's now");
        assert!(autosave.delete_of(&m, &meetings).unwrap().is_some() && file.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_file_that_comes_to_the_new_place_meanwhile_is_not_lost() {
        let theirs = |file: &TextFile| std::fs::write(file.places().last().unwrap(), "From another computer").unwrap();
        for at_the_end_of_a_session in [false, true] {
            for is_restarted in [false, true] {
                let (root, autosave, meetings) = if at_the_end_of_a_session {
                    let (root, autosave, meeting) = going_on("onto-finish");
                    (meeting.lock().unwrap().id, meeting.lock().unwrap().start_time) = ("m".into(), crate::meetings::now_ms());
                    say(&meeting, "The price is forty.");
                    autosave.save();
                    let m = Meeting { title: "Bütçe".into(), ..std::mem::take(&mut *meeting.lock().unwrap()) };
                    let meetings = Arc::new(MeetingStore::new(root.join("meetings.json")));
                    autosave.follow(&meetings);
                    meanwhile(&meetings, theirs);
                    meetings.save(m.clone(), false);
                    assert!(autosave.finish(&m).is_err());
                    (root, autosave, meetings)
                } else {
                    let (root, autosave, meetings, _) = stored("onto", None);
                    meanwhile(&meetings, theirs);
                    call(&meetings, "Bütçe");
                    autosave.write_again("m");
                    (root, autosave, meetings)
                };
                assert!(autosave.problem().is_some());
                let (autosave, meetings) = if is_restarted { next_start(&root, false) } else { (autosave, meetings) };
                if is_restarted { autosave.resume() } else { autosave.save() }
                let mut names = whole(&root.join("documents"));
                names.sort();
                assert_eq!((names, autosave.problem()), (vec!["Bütçe (2).txt".to_string(), "Bütçe.txt".into()], None));
                let m = meetings.get("m").unwrap();
                let file = m.text_file.as_ref().unwrap();
                assert!(file.path.ends_with("Bütçe (2).txt") && std::fs::read_to_string(&file.path).unwrap() == transcript_text(&m));
                assert_eq!(std::fs::read_to_string(file.path.replace(" (2)", "")).unwrap(), "From another computer");
                let _ = std::fs::remove_dir_all(root);
            }
        }
    }

    #[test]
    fn a_folder_that_is_away_for_a_while_ends_no_move() {
        // Killed after each change since the archive has the wish.
        for changes in 2..10 {
            let (root, autosave, meetings, names) = stored("away", None);
            let work = move || {
                call(&meetings, "Bütçe");
                autosave.write_again("m");
            };
            assert!(disk::is_killed_after(changes, work));
            let (documents, away) = (root.join("documents"), root.join("away"));
            // The drive with Documents is not there, once at the start and once while the app runs.
            std::fs::rename(&documents, &away).unwrap();
            let (autosave, meetings) = next_start(&root, false);
            autosave.resume();
            autosave.write_again("m");
            assert!(known(&meetings, "m").unwrap().renaming.is_some() && !documents.exists(), "{changes}");
            std::fs::rename(&away, &documents).unwrap();
            let (autosave, meetings) = next_start(&root, false);
            autosave.resume();
            let m = meetings.get("m").unwrap();
            assert_eq!((names(), m.text_file.as_ref().unwrap().renaming.as_ref()), (vec!["Bütçe.txt".to_string()], None), "{changes}");
            assert!(autosave.fate_of(&m, &meetings).unwrap().goes(), "{changes}");

            // With the folder there, a file that is not is one that the user has taken away.
            std::fs::remove_file(call(&meetings, "Interview")).unwrap();
            autosave.write_again("m");
            assert_eq!(known(&meetings, "m").unwrap().renaming, None);
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[test]
    fn a_meeting_that_the_next_start_makes_private_takes_its_text_out_of_documents() {
        let (root, autosave, meeting) = going_on("private-at-start");
        (meeting.lock().unwrap().id, meeting.lock().unwrap().start_time) = ("m".into(), crate::meetings::now_ms());
        say(&meeting, "The salary is confidential.");
        autosave.save();
        // Killed between the switch and the next minute.
        let copy = autosave.with_file(meeting.lock().unwrap().clone());
        crate::unfinished::Unfinished::new(&root, Arc::new(move || Some(copy.clone()))).save().unwrap();
        let (autosave, meetings) = next_start(&root, true);
        autosave.resume();
        assert_eq!((whole(&root.join("documents")), whole(&root.join("private"))), (vec![], vec!["Weekly sync.txt".to_string()]));
        let m = meetings.get("m").unwrap();
        assert!(m.is_local_only() && autosave.fate_of(&m, &meetings).unwrap().goes());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_file_does_not_move_before_the_archive_on_the_disk_knows_where() {
        let (root, autosave, meetings, names) = stored("renamed-unknown", None);
        let in_the_way = root.join("meetings.json.tmp/x");
        std::fs::create_dir_all(&in_the_way).unwrap();
        call(&meetings, "Bütçe");
        autosave.write_again("m");
        assert_eq!((names(), autosave.problem().is_some()), (vec!["Interview.txt".to_string()], true));
        std::fs::remove_dir_all(in_the_way.parent().unwrap()).unwrap();
        meetings.retry();
        autosave.save();
        assert_eq!((names(), autosave.problem()), (vec!["Bütçe.txt".to_string()], None));
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_the_disk_did_not_take_comes_with_a_later_start() {
        let (root, autosave, meetings, names) = stored("renamed-next-start", None);
        let rights = |mode| std::fs::set_permissions(root.join("documents"), std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
        rights(0o500);
        call(&meetings, "Bütçe");
        autosave.write_again("m");
        drop((autosave, meetings));
        let (autosave, meetings) = next_start(&root, false);
        autosave.resume();
        assert!(autosave.problem().is_some() && autosave.fate_of(&meetings.get("m").unwrap(), &meetings).unwrap().goes());
        rights(0o700);
        assert_eq!(names(), ["Interview.txt"]);
        let (autosave, meetings) = next_start(&root, false);
        autosave.resume();
        assert_eq!((names(), autosave.problem()), (vec!["Bütçe.txt".to_string()], None));
        assert!(autosave.fate_of(&meetings.get("m").unwrap(), &meetings).unwrap().goes());
        // That was all. A title that the meeting gets from its report later is no reason for another name.
        meetings.update("m", true, |m| m.title = "The offer".into());
        autosave.write_again("m");
        next_start(&root, false).0.resume();
        assert_eq!(names(), ["Bütçe.txt"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_file_with_another_name_takes_the_place_of_no_other() {
        let (root, autosave, meetings, names) = stored("renamed-beside", None);
        let old = call(&meetings, "Bütçe");
        let theirs = old.with_file_name(transcript_file_name(meetings.get("m").unwrap().start_time, "Bütçe"));
        std::fs::write(&theirs, "Another meeting").unwrap();
        autosave.write_again("m");
        assert_eq!((names(), std::fs::read_to_string(&theirs).unwrap()), (vec!["Bütçe (2).txt".to_string(), "Bütçe.txt".into()], "Another meeting".into()));
        // The first one is free now, and "(2)" is still a name of this title.
        std::fs::remove_file(&theirs).unwrap();
        call(&meetings, "Bütçe");
        autosave.write_again("m");
        assert_eq!(names(), ["Bütçe (2).txt"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_the_disk_did_not_take_comes_a_minute_later() {
        let (root, autosave, meetings, names) = stored("renamed-late", None);
        let rights = |mode| std::fs::set_permissions(&autosave.dir, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
        rights(0o500);
        call(&meetings, "Bütçe");
        autosave.write_again("m");
        assert!(autosave.problem().is_some());
        // Somebody gets a name meanwhile, and that alone renames no file.
        meetings.update("m", true, |m| m.people[0].confirmed = true);
        autosave.write_again("m");
        rights(0o700);
        assert_eq!(names(), ["Interview.txt"]);
        autosave.save();
        assert_eq!((names(), autosave.problem()), (vec!["Bütçe.txt".to_string()], None));
        let text = std::fs::read_to_string(meetings.get("m").unwrap().text_file.unwrap().path).unwrap();
        assert!(text.starts_with("Bütçe\r\n") && text.contains("Ayşe: Başlayalım mı?"), "{text}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_file_that_the_disk_did_not_take_yet_is_written_with_the_names() {
        let root = crate::test_dir::test_dir("tx-late");
        let autosave = TranscriptAutosave::new(root.join("documents"), root.join("private"));
        let meetings = Arc::new(MeetingStore::new(root.join("meetings.json")));
        autosave.follow(&meetings);
        let before = Meeting { people: vec![], ..with_people() };
        meetings.save(before.clone(), false);
        std::fs::write(root.join("documents"), "").unwrap(); // no folder can be made here
        assert!(autosave.finish(&before).is_err());
        meetings.update("m", true, |m| m.people = with_people().people);
        autosave.write_again("m");
        std::fs::remove_file(root.join("documents")).unwrap();
        autosave.save();
        let file = PathBuf::from(meetings.get("m").unwrap().text_file.unwrap().path);
        assert!(std::fs::read_to_string(file).unwrap().contains("Ayşe?: Başlayalım mı?"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn names_that_the_disk_did_not_take_are_written_a_minute_later() {
        let root = crate::test_dir::test_dir("tx-behind");
        let autosave = TranscriptAutosave::new(root.join("documents"), root.join("private"));
        let meetings = Arc::new(MeetingStore::new(root.join("meetings.json")));
        autosave.follow(&meetings);
        let rights = |mode| std::fs::set_permissions(&autosave.dir, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
        // A finished meeting whose people have come, and the disk takes nothing.
        let refused = |id: &str| {
            let m = Meeting { id: id.into(), title: id.into(), people: vec![], ..with_people() };
            meetings.save(m.clone(), false);
            let file = autosave.finish(&m).unwrap();
            let before = std::fs::read_to_string(&file).unwrap();
            rights(0o500);
            meetings.update(id, true, |m| m.people = with_people().people);
            autosave.write_again(id);
            autosave.save();
            assert!(autosave.problem().unwrap().starts_with("The meeting's text file could not be saved. The system refused access."));
            rights(0o700);
            assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
            file
        };
        let file = refused("late");
        autosave.save();
        assert!(std::fs::read_to_string(&file).unwrap().contains("Ayşe?: Başlayalım mı?"));
        assert_eq!(autosave.problem(), None);
        assert!(autosave.fate_of(&meetings.get("late").unwrap(), &meetings).unwrap().goes(), "the archive knows the new content");

        // Somebody has written into it meanwhile, or its meeting is deleted.
        let file = refused("edited");
        std::fs::write(&file, "My notes").unwrap();
        autosave.save();
        assert_eq!((std::fs::read_to_string(&file).unwrap(), autosave.problem()), ("My notes".into(), None));
        let file = refused("deleted");
        assert_eq!(autosave.delete_of(&meetings.get("deleted").unwrap(), &meetings), Ok(None));
        assert_eq!(autosave.problem(), None);
        autosave.save();
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn an_older_meeting_knows_its_text_file_also_after_its_people_were_mended() {
        let (root, autosave, _) = going_on("older-mended");
        let mut m = older("old", 0, "The price is forty.");
        write_transcript_file(&autosave.private_dir, &m, None);
        crate::who_spoke::assign(&mut m, 0, 0, crate::who_spoke::To::New).unwrap();
        let speaker = m.people[0].speaker;
        crate::who_spoke::name(&mut m, speaker, "Ayşe", None).unwrap();
        assert!(transcript_text(&m).contains("Ayşe: The price is forty."));
        assert_eq!(asked_and_deleted(&autosave, &m, &archive(&root, &[m.clone()])), (true, None));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn rewrites_its_own_file_and_never_overwrites_others() {
        let dir = std::env::temp_dir().join(format!("meetingly-tx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut m = Meeting { title: "Weekly sync".into(), start_time: 0.0, duration: 60_000.0, full_transcript_text: "Them: hi".into(), ..Default::default() };
        let write = |m: &Meeting, previous: Option<&Path>| write_transcript_file(&dir, m, previous);
        let first = write(&m, None);
        let other = write(&m, None);
        assert!(other.to_string_lossy().ends_with("Weekly sync (2).txt"));
        let again = write(&m, Some(&first));
        assert_eq!(again, first);
        m.title = "Renamed".into();
        let renamed = write(&m, Some(&first));
        assert!(!first.exists() && renamed.exists() && other.exists());
        let text = std::fs::read_to_string(&renamed).unwrap();
        assert!(text.starts_with("Renamed\r\n") && text.contains("Them: hi\r\n"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An autosave with one meeting going on, and the texts of the files in a folder.
    fn going_on(name: &str) -> (PathBuf, Arc<TranscriptAutosave>, Arc<Mutex<Meeting>>) {
        let root = crate::test_dir::test_dir(&format!("tx-{name}"));
        let meeting = Arc::new(Mutex::new(Meeting { title: "Weekly sync".into(), ..Default::default() }));
        let autosave = TranscriptAutosave::new(root.join("documents"), root.join("private"));
        let m = meeting.clone();
        autosave.set_draft(Arc::new(move || Some(m.lock().unwrap().clone())));
        (root, autosave, meeting)
    }

    fn say(meeting: &Mutex<Meeting>, text: &str) {
        meeting.lock().unwrap().transcript.push(crate::meetings::Segment { text: text.into(), ..Default::default() });
    }

    fn texts(dir: &Path) -> Vec<String> {
        let mut files: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().map(|f| f.unwrap().path()).filter(|p| p.is_file()).collect();
        files.sort();
        files.iter().map(|f| std::fs::read_to_string(f).unwrap()).collect()
    }

    #[test]
    fn the_file_gets_the_title_of_the_calendar_as_soon_as_that_is_known() {
        let (root, autosave, meeting) = going_on("event");
        say(&meeting, "The price is forty.");
        autosave.save();
        let names = || std::fs::read_dir(&autosave.dir).unwrap().map(|file| file.unwrap().file_name().to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert!(names().len() == 1 && names()[0].ends_with("Weekly sync.txt"));
        // Nobody says anything meanwhile.
        meeting.lock().unwrap().title = "Haftalık: görüşme".into();
        autosave.save();
        assert!(names().len() == 1 && names()[0].ends_with("Haftalık görüşme.txt"), "{:?}", names());
        assert!(texts(&autosave.dir)[0].starts_with("Haftalık: görüşme\r\n"));
        let _ = std::fs::remove_dir_all(root);
    }

    /// Everything that the archive was told about the files of finished meetings.
    fn told(autosave: &TranscriptAutosave) -> Arc<Mutex<Vec<(String, TextFile)>>> {
        let told: Arc<Mutex<Vec<(String, TextFile)>>> = Default::default();
        let log = told.clone();
        autosave.on_written(move |m, file| log.lock().unwrap().push((m.id.clone(), file)));
        told
    }

    /// A finished meeting as the archive has it: with the place of its text file.
    fn finished(autosave: &TranscriptAutosave, meeting: &Mutex<Meeting>) -> Meeting {
        let told = told(autosave);
        let m = meeting.lock().unwrap().clone();
        let path = autosave.finish(&m).unwrap();
        let (id, file) = told.lock().unwrap().pop().unwrap();
        assert_eq!((id, Path::new(&file.path)), (m.id.clone(), path.as_path()));
        Meeting { text_file: Some(file), ..m }
    }

    fn archive(root: &Path, meetings: &[Meeting]) -> MeetingStore {
        let store = MeetingStore::new(root.join(format!("meetings-{}.json", meetings.len())));
        meetings.iter().for_each(|m| store.save(m.clone(), true));
        store
    }

    #[test]
    fn a_meeting_takes_its_text_file_along_and_no_other() {
        for private in [None, Some(true)] {
            let (root, autosave, meeting) = going_on("delete");
            say(&meeting, "The price is forty.");
            meeting.lock().unwrap().local_only = private;
            let other = autosave.finish(&meeting.lock().unwrap()).unwrap(); // another meeting of the same name
            let mut m = finished(&autosave, &meeting);
            // The report has renamed it since.
            m.title = "Pricing".into();
            assert_eq!(asked_and_deleted(&autosave, &m, &archive(&root, &[])), (true, None));
            assert!(other.exists() && !Path::new(&m.text_file.as_ref().unwrap().path).exists());
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[test]
    fn a_text_file_that_is_not_where_it_was_written_is_named_too() {
        let (root, autosave, meeting) = going_on("renamed");
        say(&meeting, "The price is forty.");
        let m = finished(&autosave, &meeting);
        let file = PathBuf::from(&m.text_file.as_ref().unwrap().path);
        let renamed = file.with_file_name("Prices.txt");
        std::fs::rename(&file, &renamed).unwrap();
        let line = asked_and_deleted(&autosave, &m, &archive(&root, &[])).1.expect("the user hears of it");
        assert!(line.contains(&*file.file_name().unwrap().to_string_lossy()) && renamed.exists(), "{line}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_text_file_that_the_user_has_changed_stays_and_is_named() {
        let (root, autosave, meeting) = going_on("edited");
        say(&meeting, "The price is forty.");
        let m = finished(&autosave, &meeting);
        let file = PathBuf::from(&m.text_file.as_ref().unwrap().path);
        let edited = std::fs::read_to_string(&file).unwrap().replace("forty", "forty two");
        std::fs::write(&file, &edited).unwrap();
        let line = autosave.delete_of(&m, &archive(&root, &[])).unwrap().unwrap();
        assert!(line.contains(&*file.file_name().unwrap().to_string_lossy()), "{line}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), edited);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn nothing_outside_the_two_folders_is_deleted_whatever_the_archive_says() {
        let (root, autosave, meeting) = going_on("outside");
        say(&meeting, "The price is forty.");
        let m = finished(&autosave, &meeting);
        let known = m.text_file.clone().unwrap();
        let inside = PathBuf::from(&known.path);
        let elsewhere = root.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let precious = elsewhere.join("precious.txt");
        std::fs::copy(&inside, &precious).unwrap(); // even with the very same words
        std::os::unix::fs::symlink(&elsewhere, autosave.dir.join("link")).unwrap();
        std::os::unix::fs::symlink(&precious, autosave.dir.join("linked.txt")).unwrap();
        for path in [precious.clone(), autosave.dir.join("../elsewhere/precious.txt"), autosave.dir.join("link/precious.txt"), autosave.dir.join("linked.txt"), autosave.dir.join("link"), autosave.dir.clone()] {
            let changed = Meeting { text_file: Some(TextFile { path: path.to_str().unwrap().into(), ..known.clone() }), ..m.clone() };
            assert!(autosave.delete_of(&changed, &archive(&root, &[])).unwrap().is_some(), "{path:?} stays, and the user hears of it");
            assert!(precious.exists() && std::fs::symlink_metadata(&path).is_ok(), "{path:?}");
        }
        for nowhere in ["", "/", "precious.txt", "/no/such/folder/a.txt"] {
            let changed = Meeting { text_file: Some(TextFile { path: nowhere.into(), ..known.clone() }), ..m.clone() };
            let _ = autosave.delete_of(&changed, &archive(&root, &[]));
        }
        assert!(inside.exists() && precious.exists());
        // The user keeps the whole folder in another place, behind a link of the same name. That is still the folder.
        let moved = root.join("moved");
        std::fs::rename(&autosave.dir, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &autosave.dir).unwrap();
        assert_eq!((autosave.delete_of(&m, &archive(&root, &[])), inside.exists()), (Ok(None), false));
        let _ = std::fs::remove_dir_all(root);
    }

    /// A private meeting from before a meeting kept the place of its text file.
    fn older(id: &str, minute: i32, words: &str) -> Meeting {
        let segment = |channel: &str, text: &str| crate::meetings::Segment { text: text.into(), channel: Some(channel.into()), ..Default::default() };
        let start_time = 1_796_390_220_000.0 + f64::from(minute) * 60_000.0;
        Meeting { id: id.into(), title: "Weekly sync".into(), start_time, duration: 90_000.0, local_only: Some(true), transcript: vec![segment("them", words), segment("you", "Fine.")], ..Default::default() }
    }

    /// Deletes the text file, and looks at the question before it: the page must never say anything else.
    fn asked_and_deleted(autosave: &TranscriptAutosave, m: &Meeting, meetings: &MeetingStore) -> (bool, Option<String>) {
        let fate = autosave.fate_of(m, meetings).unwrap();
        assert!(fate.going.iter().all(|file| file.exists()), "a question deletes nothing");
        let answer = autosave.delete_of(m, meetings).unwrap();
        assert_eq!(fate.stays, answer);
        assert!(!fate.going.iter().any(|file| file.exists()));
        (fate.goes(), answer)
    }

    #[test]
    fn the_file_of_an_older_meeting_is_what_the_app_would_have_written_for_it() {
        // Until 2026-12-27 a private one was in Documents too.
        for (folder, private) in [("documents", None), ("documents", Some(true)), ("private", Some(true))] {
            let (root, autosave, _) = going_on("older");
            let write = |m: &Meeting, language: &str| i18n::in_language(language, || write_transcript_file(&root.join(folder), m, None));
            let [old, other] = [older("old", 0, "The price is forty."), older("other", 0, "Something else.")].map(|m| Meeting { local_only: private, ..m });
            let meetings = archive(&root, &[old.clone(), other.clone()]);
            // Next to that of another meeting of the same minute and name, in the interface language of then, and with a
            // title from its report since.
            for (language, title) in [("en", "Weekly sync"), ("tr", "Pricing")] {
                let (theirs, ours) = (write(&other, "en"), write(&old, language));
                let old = Meeting { id: format!("{} {language}", old.id), title: title.into(), ..old.clone() };
                meetings.delete("old");
                assert_eq!(asked_and_deleted(&autosave, &old, &meetings), (true, None), "{folder} {language}");
                assert_eq!((theirs.exists(), ours.exists()), (true, false), "{folder} {language}");
                std::fs::remove_file(theirs).unwrap();
            }
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[test]
    fn an_older_text_file_that_is_not_found_may_still_be_in_documents() {
        let (root, autosave, _) = going_on("older-lost");
        let (old, there) = (older("old", 0, "The price is forty."), "It may still be in Documents/Meetingly.");
        let meetings = archive(&root, &[old.clone()]);
        let not_found = |m: &Meeting| {
            let (goes, line) = asked_and_deleted(&autosave, m, &meetings);
            assert!(!goes && line.as_ref().is_some_and(|line| line.contains(there)), "{line:?}");
        };
        for m in [&old, &Meeting { local_only: None, ..old.clone() }] {
            not_found(m);
            // Under a name of the user's own nobody looks into it.
            let file = write_transcript_file(&autosave.dir, m, None);
            let renamed = file.with_file_name("Prices.txt");
            std::fs::rename(file, &renamed).unwrap();
            not_found(m);
            assert!(renamed.exists());
        }
        // The user, or macOS, does not let the app into the folder. That does not keep the meeting.
        #[cfg(unix)]
        {
            let file = write_transcript_file(&autosave.dir, &old, None);
            let rights = |mode| std::fs::set_permissions(&autosave.dir, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
            rights(0o000);
            not_found(&old);
            rights(0o700);
            assert!(file.exists());
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn an_older_text_file_with_a_single_change_stays_and_is_named() {
        let (root, autosave, _) = going_on("older-changed");
        let old = older("old", 0, "The price is forty.");
        let meetings = archive(&root, &[old.clone()]);
        let long = Meeting { title: "x".repeat(60), ..old.clone() };
        for (what, from, to) in [
            ("a note under the date", "2 min\r\n", "2 min\r\nAsk Ann.\r\n"),
            ("the title", "Weekly sync\r\n", "Prices\r\n"),
            ("the length", "2 min", "3 min"),
            ("the words", "forty", "fifty"),
            ("a line at the end", "Fine.\r\n", "Fine.\r\nAsk Ann.\r\n"),
        ] {
            let file = write_transcript_file(&root.join("private"), &old, None);
            let changed = std::fs::read_to_string(&file).unwrap().replacen(from, to, 1);
            std::fs::write(&file, &changed).unwrap();
            let line = autosave.delete_of(&old, &meetings).unwrap().expect(what);
            assert!(line.contains(&*file.file_name().unwrap().to_string_lossy()), "{line}");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), changed, "{what}");
            std::fs::remove_file(file).unwrap();
        }
        // A note behind a title that is as long as the name of a file has room for.
        let file = write_transcript_file(&root.join("private"), &long, None);
        let changed = std::fs::read_to_string(&file).unwrap().replacen("\r\n", " MY NOTE\r\n", 1);
        std::fs::write(&file, &changed).unwrap();
        assert!(asked_and_deleted(&autosave, &long, &meetings).1.is_some());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), changed);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn two_older_meetings_with_the_same_words_do_not_take_each_others_file() {
        for folder in ["private", "documents"] {
            let (root, autosave, _) = going_on("older-twins");
            let write = |m: &Meeting| write_transcript_file(&root.join(folder), m, None);
            // Whisper hears the same sentence in every noise.
            let (monday, tuesday) = (older("monday", 0, "Altyazı M.K."), older("tuesday", 24 * 60, "Altyazı M.K."));
            let meetings = archive(&root, &[monday.clone(), tuesday.clone()]);
            let (first, second) = (write(&monday), write(&tuesday));
            assert_eq!(autosave.delete_of(&monday, &meetings), Ok(None), "Tuesday's is nothing that the user has to hear of");
            assert_eq!((first.exists(), second.exists()), (false, true));

            // In the same minute nobody can tell whose it is.
            let twin = Meeting { id: "twin".into(), ..tuesday.clone() };
            let meetings = archive(&root, &[monday, tuesday.clone(), twin.clone()]);
            assert!(autosave.delete_of(&twin, &meetings).unwrap().unwrap().contains(&*second.file_name().unwrap().to_string_lossy()));
            assert!(second.exists());
            // Also when the other one has kept a file of this name somewhere else.
            meetings.update("tuesday", true, |m| m.text_file = Some(TextFile { path: format!("/moved/{}", second.file_name().unwrap().to_string_lossy()), ..Default::default() }));
            assert!(autosave.delete_of(&twin, &meetings).unwrap().is_some() && second.exists());
            meetings.update("tuesday", true, |m| m.text_file = None);
            // Unless one of them has kept the place of its file.
            let known = write(&twin);
            meetings.update("twin", true, |m| m.text_file = Some(TextFile { path: known.to_str().unwrap().into(), print: print_of(&std::fs::read(&known).unwrap()), renaming: None }));
            meetings.update("tuesday", true, |m| m.title = "Noise".into());
            assert!(autosave.delete_of(&tuesday, &meetings).is_ok_and(|line| line.is_none()));
            assert_eq!((second.exists(), known.exists()), (false, true));
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[test]
    fn a_file_that_1_3_5_wrote_goes_and_a_form_that_no_version_wrote_stays() {
        let start_time = chrono::TimeZone::with_ymd_and_hms(&chrono::Local, 2026, 12, 4, 16, 17, 0).unwrap().timestamp_millis() as f64;
        let old = Meeting { title: "Fiyat görüşmesi".into(), start_time, local_only: None, ..older("old", 0, "Fiyat kırk.") };
        // To the letter as 1.3.5 wrote it with a Turkish interface: only the minutes are in Turkish.
        let written = "Haftalık toplantı\r\nDecember 4, 2026 at 4:17 PM · 2 dk\r\n\r\nThem: Fiyat kırk.\r\nYou: Fine.\r\n";
        for (what, text, goes) in [
            ("as it was", written.to_string(), true),
            ("one word", written.replace("kırk", "elli"), false),
            ("the date in Turkish, the speakers in English", written.replace("December 4, 2026 at 4:17 PM", "4 Aralık 2026, 16:17"), false),
            ("the date in English, the speakers in Turkish", written.replace("Them:", "Karşı taraf:").replace("You:", "Siz:"), false),
            ("a single speaker in Turkish", written.replace("You:", "Siz:"), false),
        ] {
            for private in [None, Some(true)] {
                let (root, autosave, _) = going_on("older-1-3-5");
                let old = Meeting { local_only: private, ..old.clone() };
                std::fs::create_dir_all(&autosave.dir).unwrap();
                let file = autosave.dir.join("2026-12-04 16-17 Haftalık toplantı.txt");
                std::fs::write(&file, &text).unwrap();
                let (went, line) = asked_and_deleted(&autosave, &old, &archive(&root, &[old.clone()]));
                assert_eq!((went, file.exists()), (goes, !goes), "{what}");
                assert_eq!(line.is_some_and(|line| line.contains("2026-12-04 16-17 Haftalık toplantı.txt")), !goes, "{what}");
                // Another meeting of the same minute with the same words could own it.
                std::fs::write(&file, &text).unwrap();
                let twin = Meeting { id: "twin".into(), ..old.clone() };
                assert!(!asked_and_deleted(&autosave, &old, &archive(&root, &[old.clone(), twin])).0 && file.exists(), "{what}");
                let _ = std::fs::remove_dir_all(root);
            }
        }
    }

    #[test]
    fn a_practice_has_no_text_file_and_hears_of_none() {
        let (root, autosave, _) = going_on("older-practice");
        let meeting = older("old", 0, "The price is forty.");
        let file = write_transcript_file(&root.join("private"), &meeting, None);
        let practice = Meeting { id: "practice".into(), kind: Some("practice".into()), ..older("x", 0, "Why us?") };
        assert_eq!(asked_and_deleted(&autosave, &practice, &archive(&root, &[])), (false, None));
        assert!(file.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_file_of_the_last_minute_stays_too_when_somebody_has_changed_it() {
        let (root, autosave, meeting) = going_on("last-minute");
        meeting.lock().unwrap().id = "m".into();
        say(&meeting, "The price is forty.");
        let meetings = Arc::new(archive(&root, &[meeting.lock().unwrap().clone()]));
        autosave.follow(&meetings);
        autosave.save();
        let file = std::fs::read_dir(&autosave.dir).unwrap().next().unwrap().unwrap().path();
        std::fs::create_dir(file.with_extension("txt.tmp")).unwrap(); // nothing can be written any more
        std::fs::write(&file, "My own notes").unwrap();
        assert!(autosave.finish(&meeting.lock().unwrap()).is_err());
        let m = meetings.get("m").unwrap();
        assert_eq!(m.text_file.as_ref().map(|text| Path::new(&text.path)), Some(file.as_path()), "the page can say that it goes, and the next run finds it");
        assert!(autosave.delete_of(&m, &meetings).unwrap().is_some());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "My own notes");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_file_that_the_disk_did_not_take_yet_does_not_come_after_its_meeting_is_deleted() {
        let (root, autosave, meeting) = going_on("late");
        meeting.lock().unwrap().id = "gone".into();
        say(&meeting, "The price is forty.");
        autosave.save();
        let file = std::fs::read_dir(&autosave.dir).unwrap().next().unwrap().unwrap().path();
        let in_the_way = file.with_extension("txt.tmp");
        std::fs::create_dir(&in_the_way).unwrap();
        let m = meeting.lock().unwrap().clone();
        let told = told(&autosave);
        assert!(autosave.finish(&m).is_err());
        let m = Meeting { text_file: told.lock().unwrap().pop().map(|(_, file)| file), ..m };
        *meeting.lock().unwrap() = Meeting::default();
        assert_eq!(autosave.delete_of(&m, &archive(&root, &[])), Ok(None));
        std::fs::remove_dir(&in_the_way).unwrap();
        autosave.save();
        assert_eq!((texts(&autosave.dir), autosave.problem(), told.lock().unwrap().len()), (vec![], None, 0));

        // Without a deletion the archive hears of it as soon as the disk takes it.
        std::fs::remove_dir_all(&autosave.dir).unwrap();
        std::fs::write(&autosave.dir, "").unwrap();
        assert!(autosave.finish(&m).is_err() && told.lock().unwrap().is_empty());
        std::fs::remove_file(&autosave.dir).unwrap();
        autosave.save();
        let (id, file) = told.lock().unwrap().pop().unwrap();
        assert!(id == "gone" && print_of(&std::fs::read(&file.path).unwrap()) == file.print);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn a_text_file_that_cannot_be_deleted_is_an_error_without_its_name_in_the_log() {
        let (root, autosave, meeting) = going_on("refused");
        meeting.lock().unwrap().title = "HAZELNUT".into();
        say(&meeting, "The price is forty.");
        let m = finished(&autosave, &meeting);
        let rights = |mode| std::fs::set_permissions(&autosave.dir, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
        rights(0o500);
        let refused = autosave.delete_of(&m, &archive(&root, &[]));
        rights(0o700);
        let refused = refused.unwrap_err();
        assert!(refused.starts_with("The meeting's text file could not be deleted. The system refused access."), "{refused}");
        // On a Mac only the user can change that, and nothing else says where.
        assert_eq!(refused.contains("System Settings"), cfg!(target_os = "macos"));
        assert_eq!(why(&std::io::ErrorKind::PermissionDenied.into(), false), "The system refused access.", "the app's own folder");
        assert!(!crate::logger::lines().iter().any(|line| line.contains("HAZELNUT")));
        assert_eq!((autosave.delete_of(&m, &archive(&root, &[])), texts(&autosave.dir)), (Ok(None), vec![]));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_meeting_that_goes_on_knows_the_file_that_was_written_last() {
        let (root, autosave, meeting) = going_on("present");
        let now = || autosave.with_file(meeting.lock().unwrap().clone()).text_file;
        assert_eq!(now(), None);
        say(&meeting, "The price is forty.");
        autosave.save();
        let first = now().unwrap();
        assert_eq!(first.print, print_of(&std::fs::read(&first.path).unwrap()));
        say(&meeting, "And it starts in May.");
        autosave.save();
        let second = now().unwrap();
        assert!(second.path == first.path && second.print == print_of(&std::fs::read(&first.path).unwrap()) && second != first);
        autosave.finish(&meeting.lock().unwrap()).unwrap();
        assert_eq!(now(), None, "from here on the archive has it");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_full_disk_leaves_the_text_of_the_last_minute_and_the_rest_follows_later() {
        let (root, autosave, meeting) = going_on("full");
        say(&meeting, "The price is forty.");
        autosave.save();
        assert_eq!(autosave.problem(), None);
        let file = std::fs::read_dir(&autosave.dir).unwrap().next().unwrap().unwrap().path();
        // The new copy cannot be made any more.
        let in_the_way = file.with_extension("txt.tmp");
        std::fs::create_dir(&in_the_way).unwrap();
        say(&meeting, "And it starts in May.");
        autosave.save();
        assert!(autosave.problem().unwrap().starts_with("The meeting's text file could not be saved."));
        assert!(autosave.finish(&meeting.lock().unwrap()).is_err());
        assert!(texts(&autosave.dir)[0].contains("The price is forty."), "the good copy is untouched");

        // The next session has begun, and the disk has room again.
        autosave.forget();
        *meeting.lock().unwrap() = Meeting::default();
        autosave.save();
        assert!(autosave.problem().is_some());
        std::fs::remove_dir(&in_the_way).unwrap();
        autosave.save();
        assert_eq!(autosave.problem(), None);
        let texts = texts(&autosave.dir);
        assert!(texts.len() == 1 && texts[0].contains("And it starts in May."), "{texts:?}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_private_text_that_could_not_be_deleted_from_documents_is_tried_again() {
        for discarded in [false, true] {
            let (root, autosave, meeting) = going_on("left");
            say(&meeting, "The salary is confidential");
            autosave.save();
            let file = std::fs::read_dir(&autosave.dir).unwrap().next().unwrap().unwrap().path();
            // Something holds the file: here a folder has its name, which cannot be deleted like a file.
            std::fs::rename(&file, root.join("held")).unwrap();
            std::fs::create_dir(&file).unwrap();
            if discarded {
                autosave.discard();
                *meeting.lock().unwrap() = Meeting::default();
            } else {
                meeting.lock().unwrap().local_only = Some(true);
                autosave.save();
                assert_eq!(texts(&root.join("private")).len(), 1);
            }
            assert!(autosave.problem().unwrap().contains("could not be deleted"));
            std::fs::remove_dir(&file).unwrap();
            std::fs::rename(root.join("held"), &file).unwrap();
            autosave.save(); // the next minute, without a new word
            assert_eq!((texts(&autosave.dir), autosave.problem()), (vec![], None));
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_old_file_that_cannot_be_moved_or_deleted_leaves_one_new_one() {
        let (root, autosave, meeting) = going_on("held");
        let documents = autosave.dir.clone();
        let rights = |mode| std::fs::set_permissions(&documents, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
        let files = || (texts(&documents).len(), texts(&root.join("private")).len());
        say(&meeting, "The salary is confidential.");
        autosave.save();
        rights(0o500); // on Windows a program that has the file open is enough
        meeting.lock().unwrap().local_only = Some(true);
        for minute in 1..=3 {
            say(&meeting, "And it stays that way.");
            autosave.save();
            assert_eq!(files(), (1, 1), "minute {minute}");
        }
        assert_eq!(autosave.with_file(Meeting::default()).text_file.unwrap().places().count(), 2, "the meeting knows both");
        rights(0o700);
        autosave.save();
        assert_eq!((files(), autosave.problem()), ((0, 1), None));
        let _ = std::fs::remove_dir_all(root);
    }

    /// With a disk of its own: `hdiutil create -size 6m -fs APFS -volname full /tmp/full && hdiutil attach /tmp/full.dmg`,
    /// then `MEETINGLY_FULL_DISK=/Volumes/full cargo test --lib full_disk -- --ignored`.
    #[test]
    #[ignore = "needs a small disk"]
    fn on_a_real_full_disk_nothing_that_was_saved_is_lost() {
        let root = PathBuf::from(std::env::var("MEETINGLY_FULL_DISK").unwrap()).join(crate::chat::new_id());
        let meetings = crate::meetings::MeetingStore::new(root.join("meetings.json"));
        let autosave = TranscriptAutosave::new(root.join("documents"), root.join("private"));
        let meeting = Arc::new(Mutex::new(Meeting { id: "now".into(), title: "Weekly sync".into(), ..Default::default() }));
        let m = meeting.clone();
        autosave.set_draft(Arc::new(move || Some(m.lock().unwrap().clone())));
        meetings.save(Meeting { id: "before".into(), ..Default::default() }, false);
        (0..500).for_each(|_| say(&meeting, "The price is forty two thousand."));
        autosave.save();
        let minute = texts(&autosave.dir);
        // Something else fills the disk.
        let mut filler = std::fs::File::create(root.join("filler")).unwrap();
        while std::io::Write::write_all(&mut filler, &[7; 4096]).is_ok() {}
        drop(filler);
        (0..8_000).for_each(|_| say(&meeting, "And it starts in May."));
        let now = meeting.lock().unwrap().clone();
        meetings.save(now.clone(), false);
        let finished = autosave.finish(&now).map(|_| ());
        println!("full: {:?}; {finished:?}; {:?}", meetings.unsaved(), autosave.problem());
        println!("the app lists {} meetings, the file {}; the text file holds {} bytes", meetings.list().len(), crate::meetings::MeetingStore::new(root.join("meetings.json")).list().len(), texts(&autosave.dir)[0].len());
        assert_eq!((meetings.unsaved().as_deref(), finished.is_err()), (Some("The disk is full."), true));
        assert_eq!((texts(&autosave.dir), crate::meetings::MeetingStore::new(root.join("meetings.json")).list().len()), (minute, 1));
        std::fs::remove_file(root.join("filler")).unwrap();
        *meeting.lock().unwrap() = Meeting::default();
        meetings.retry();
        autosave.save();
        println!("with room again: {:?}; {:?}; the text file holds {} bytes", meetings.unsaved(), autosave.problem(), texts(&autosave.dir)[0].len());
        assert_eq!((meetings.unsaved(), autosave.problem()), (None, None));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_save_that_started_before_the_session_turned_private_cannot_bring_the_file_back() {
        let root = std::env::temp_dir().join(format!("meetingly-tx-late-{}-{}", std::process::id(), crate::chat::new_id()));
        let (dir, private_dir) = (root.join("documents"), root.join("private"));
        let count = |d: &Path| std::fs::read_dir(d).map(|r| r.count()).unwrap_or(0);
        let meeting = Arc::new(Mutex::new(Meeting {
            title: "Weekly sync".into(),
            transcript: vec![crate::meetings::Segment { text: "hi".into(), confidence: 1.0, ..Default::default() }],
            ..Default::default()
        }));
        let autosave = TranscriptAutosave::new(dir.clone(), private_dir.clone());
        let (read, was_read) = std::sync::mpsc::channel();
        let m = meeting.clone();
        let first = std::sync::atomic::AtomicBool::new(true);
        autosave.set_draft(Arc::new(move || {
            let draft = m.lock().unwrap().clone();
            // The one-minute save is held up right after it read the session.
            if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                read.send(()).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            Some(draft)
        }));

        let minute = autosave.clone();
        let minute = std::thread::spawn(move || minute.save());
        was_read.recv().unwrap();
        meeting.lock().unwrap().local_only = Some(true);
        autosave.save(); // what follow_privacy does
        minute.join().unwrap();
        assert_eq!((count(&dir), count(&private_dir)), (0, 1));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_private_session_keeps_its_file_out_of_the_normal_folder() {
        let root = std::env::temp_dir().join(format!("meetingly-tx-private-{}-{}", std::process::id(), crate::chat::new_id()));
        let (dir, private_dir) = (root.join("documents"), root.join("private"));
        let count = |d: &Path| std::fs::read_dir(d).map(|r| r.count()).unwrap_or(0);
        let meeting = Arc::new(Mutex::new(Meeting {
            title: "Weekly sync".into(),
            transcript: vec![crate::meetings::Segment { text: "hi".into(), confidence: 1.0, ..Default::default() }],
            ..Default::default()
        }));
        let autosave = TranscriptAutosave::new(dir.clone(), private_dir.clone());
        let m = meeting.clone();
        autosave.set_draft(Arc::new(move || Some(m.lock().unwrap().clone())));

        // A file from an earlier meeting with the same name is never touched.
        let earlier = write_transcript_file(&dir, &meeting.lock().unwrap(), None);
        autosave.save();
        assert_eq!((count(&dir), count(&private_dir)), (2, 0));

        meeting.lock().unwrap().local_only = Some(true); // no new words
        autosave.save();
        assert_eq!((count(&dir), count(&private_dir)), (1, 1));
        assert!(earlier.exists());

        autosave.discard();
        assert_eq!((count(&dir), count(&private_dir)), (1, 0));

        // Private only at the end: the finished file replaces the one in the normal folder.
        meeting.lock().unwrap().local_only = None;
        autosave.save();
        meeting.lock().unwrap().local_only = Some(true);
        let done = autosave.finish(&meeting.lock().unwrap()).unwrap();
        assert!(done.starts_with(&private_dir));
        assert_eq!((count(&dir), count(&private_dir)), (1, 1));
        let _ = std::fs::remove_dir_all(root);
    }
}
