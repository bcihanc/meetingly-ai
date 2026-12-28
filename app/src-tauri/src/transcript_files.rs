//! Every session is also a plain text file, readable without an account and without any AI (port of
//! electron/services/transcriptFiles.ts). It goes to Documents/Meetingly; a private meeting's goes to the app's own
//! data folder instead, because Documents may be cloud-synced.
//! Saved every minute while listening; a crash loses at most a minute.

use crate::archive::labelled;
use crate::disk::{self, Access};
use crate::i18n::{locale, t, tv};
use crate::meetings::Meeting;
use crate::session::{format_transcript, RecordingSession};
use chrono::Datelike;
use regex::Regex;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

/// "2026-10-15 14-05 Weekly sync.txt" (local time; characters no file system accepts are removed).
pub fn transcript_file_name(start_time: f64, title: &str) -> String {
    static BAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[<>:"/\\|?*\x00-\x1f]"#).unwrap());
    let stamp = chrono::DateTime::from_timestamp_millis(start_time as i64).map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H-%M").to_string()).unwrap_or_default();
    let cleaned = BAD.replace_all(title, " ");
    let squashed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = squashed.trim_end_matches(['.', ' ']);
    let title: String = trimmed.chars().take(60).collect();
    if title.is_empty() {
        format!("{stamp}.txt")
    } else {
        format!("{stamp} {title}.txt")
    }
}

/// "December 28, 2026 at 2:05 PM", "28 Aralık 2026, 14:05"
fn date(ms: f64) -> String {
    let Some(at) = chrono::DateTime::from_timestamp_millis(ms as i64).map(|d| d.with_timezone(&chrono::Local)) else { return String::new() };
    let months = [
        t("January"), t("February"), t("March"), t("April"), t("May"), t("June"), t("July"), t("August"), t("September"), t("October"), t("November"), t("December"),
    ];
    let time = at.format(if locale() == "en" { "%-I:%M %p" } else { "%H:%M" }).to_string();
    let month = months[at.month0() as usize].clone();
    tv("{month} {day}, {year} at {time}", &[("month", month), ("day", at.day().to_string()), ("year", at.year().to_string()), ("time", time)])
}

/// "You", "Them", "Speaker 2" and "Unknown" are data words; the page has their translations too (speakerText).
fn speaker(label: &str) -> String {
    match label.strip_prefix("Speaker ") {
        Some(n) => tv("Speaker {n}", &[("n", n.into())]),
        None => t(label),
    }
}

/// Title, date and length, then the transcript with the speaker on each turn, in the interface language of now. The app
/// never reads the file back. Windows line endings open everywhere.
pub fn transcript_text(m: &Meeting) -> String {
    let minutes = ((m.duration / 60_000.0).round() as i64).max(1);
    let body = if m.transcript.is_empty() { m.full_transcript_text.clone() } else { format_transcript(&m.transcript) };
    let turn = |line: &str| match labelled(line) {
        ("", text) => text.to_string(),
        (label, text) => format!("{}:{text}", speaker(label)),
    };
    let body = body.lines().map(turn).collect::<Vec<_>>().join("\n");
    let text = [m.title.clone(), format!("{} · {}", date(m.start_time), tv("{minutes} min", &[("minutes", minutes.to_string())])), String::new(), body, String::new()].join("\n");
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

/// "Name.txt" itself or a numbered copy of it ("Name (2).txt").
fn is_name_or_copy(file: &Path, name: &str) -> bool {
    let own = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if own == name {
        return true;
    }
    let base = name.strip_suffix(".txt").unwrap_or(name);
    own.strip_prefix(&format!("{base} (")).and_then(|r| r.strip_suffix(").txt")).map_or(false, |n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let base = name.strip_suffix(".txt").unwrap_or(name);
    let mut candidate = dir.join(name);
    let mut i = 2;
    while candidate.exists() {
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

/// Writes the meeting's file. `previous` (this session's own file) is rewritten or renamed; others are never touched.
/// Also gives the previous one back when it should be gone and could not be deleted.
fn write_transcript_file(dir: &Path, m: &Meeting, previous: Option<&Path>) -> std::io::Result<(PathBuf, Option<PathBuf>)> {
    remove_half_written(dir);
    let name = transcript_file_name(m.start_time, &m.title);
    let file = match previous {
        Some(p) if p.parent() == Some(dir) && is_name_or_copy(p, &name) => p.to_path_buf(),
        _ => unique_path(dir, &name),
    };
    disk::replace(&file, transcript_text(m).as_bytes(), if m.is_local_only() { Access::Private } else { Access::Shared })?;
    // The new file is complete before the old one goes, so a crash in between leaves a copy rather than nothing.
    let left = previous.filter(|p| *p != file && !delete(p)).map(Path::to_path_buf);
    Ok((file, left))
}

/// True when the file is gone.
fn delete(file: &Path) -> bool {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != ErrorKind::NotFound => {
            crate::warn!("session", "could not delete an earlier transcript file: {e}");
            false
        }
        _ => true,
    }
}

type Draft = Arc<dyn Fn() -> Option<Meeting> + Send + Sync>;

#[derive(Default)]
struct Files {
    /// The file of the session that runs, and how much of the session it holds.
    current: Option<PathBuf>,
    written: usize,
    /// Why the last write of it failed.
    failed: Option<String>,
    /// Finished meetings whose file could not be written: why, and the file of their last minute.
    unwritten: Vec<(Meeting, Option<PathBuf>, String)>,
    /// Files that should be gone and could not be deleted, and whether their text is private.
    left: Vec<(PathBuf, bool)>,
}

pub struct TranscriptAutosave {
    pub dir: PathBuf,
    private_dir: PathBuf,
    draft: Mutex<Option<Draft>>,
    state: Mutex<Files>,
}

impl TranscriptAutosave {
    pub fn new(dir: PathBuf, private_dir: PathBuf) -> Arc<TranscriptAutosave> {
        // Not in Documents: macOS would ask for that folder at every first start. There it goes with the next write.
        remove_half_written(&private_dir);
        Arc::new(TranscriptAutosave { dir, private_dir, draft: Mutex::new(None), state: Mutex::default() })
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
    }

    pub fn set_draft(&self, f: Draft) {
        *self.draft.lock().unwrap() = Some(f);
    }

    /// Writes the transcript so far, when something was heard since the last write or its folder changed. What could not
    /// be written or deleted before is tried again.
    pub fn save(&self) {
        // Locked before the session is read: a save that waited would write what the session was before it turned
        // private, or before it ended. The session never calls in here while it holds its own lock.
        let mut st = self.state.lock().unwrap();
        st.left.retain(|(file, _)| !delete(file));
        for (m, previous, _) in std::mem::take(&mut st.unwritten) {
            let _ = self.write_finished(&mut st, &m, previous);
        }
        let draft = self.draft.lock().unwrap().clone();
        let Some(m) = draft.and_then(|d| d()) else { return };
        let folder = self.folder(&m);
        if m.transcript.len() == st.written && st.current.as_deref().map_or(true, |p| p.parent() == Some(folder)) {
            return;
        }
        match write_transcript_file(folder, &m, st.current.as_deref()) {
            Ok((file, left)) => {
                (st.current, st.written, st.failed) = (Some(file), m.transcript.len(), None);
                st.left.extend(left.map(|file| (file, m.is_local_only())));
            }
            Err(e) => {
                crate::warn!("session", "could not save the transcript so far: {e}");
                st.failed = Some(disk::why(&e));
            }
        }
    }

    fn write_finished(&self, st: &mut Files, m: &Meeting, previous: Option<PathBuf>) -> std::io::Result<PathBuf> {
        match write_transcript_file(self.folder(m), m, previous.as_deref()) {
            Ok((file, left)) => {
                st.left.extend(left.map(|file| (file, m.is_local_only())));
                Ok(file)
            }
            Err(e) => {
                st.unwritten.push((m.clone(), previous, disk::why(&e)));
                Err(e)
            }
        }
    }

    /// The finished session's file, named after its final title. When it cannot be written, `save` tries it again.
    pub fn finish(&self, m: &Meeting) -> std::io::Result<PathBuf> {
        let mut st = self.state.lock().unwrap();
        let previous = st.current.take();
        (st.written, st.failed) = (0, None);
        self.write_finished(&mut st, m, previous)
    }

    pub fn discard(&self) {
        let mut st = self.state.lock().unwrap();
        // The user wants none of it left, so what is still there counts like a private one.
        let left = st.current.take().filter(|file| !delete(file));
        st.left.extend(left.map(|file| (file, true)));
        (st.written, st.failed) = (0, None);
    }

    /// What the user should know: a text file is missing, or one is still there that should not be.
    pub fn problem(&self) -> Option<String> {
        let st = self.state.lock().unwrap();
        if let Some((file, _)) = st.left.iter().find(|(_, private)| *private) {
            let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
            return Some(tv("The text file of a private or discarded meeting could not be deleted: {file}", &[("file", name)]));
        }
        let why = st.unwritten.first().map(|(_, _, why)| why).or(st.failed.as_ref())?;
        Some(format!("{} {why}", t("The meeting's text file could not be saved.")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_a_file_of_a_killed_run_does_not_stay() {
        let root = std::env::temp_dir().join(format!("meetingly-transcripts-half-{}-{}", std::process::id(), crate::chat::new_id()));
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

    #[test]
    fn rewrites_its_own_file_and_never_overwrites_others() {
        let dir = std::env::temp_dir().join(format!("meetingly-tx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut m = Meeting { title: "Weekly sync".into(), start_time: 0.0, duration: 60_000.0, full_transcript_text: "Them: hi".into(), ..Default::default() };
        let write = |m: &Meeting, previous: Option<&Path>| write_transcript_file(&dir, m, previous).unwrap().0;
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
        let root = std::env::temp_dir().join(format!("meetingly-tx-{name}-{}-{}", std::process::id(), crate::chat::new_id()));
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
            transcript: vec![crate::meetings::Segment { text: "hi".into(), timestamp: 0.0, confidence: 1.0, speaker: None, channel: None }],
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
            transcript: vec![crate::meetings::Segment { text: "hi".into(), timestamp: 0.0, confidence: 1.0, speaker: None, channel: None }],
            ..Default::default()
        }));
        let autosave = TranscriptAutosave::new(dir.clone(), private_dir.clone());
        let m = meeting.clone();
        autosave.set_draft(Arc::new(move || Some(m.lock().unwrap().clone())));

        // A file from an earlier meeting with the same name is never touched.
        let earlier = write_transcript_file(&dir, &meeting.lock().unwrap(), None).unwrap().0;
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
