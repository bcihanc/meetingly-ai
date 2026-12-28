//! Every session is also a plain text file, readable without an account and without any AI (port of
//! electron/services/transcriptFiles.ts). It goes to Documents/Meetingly; a private meeting's goes to the app's own
//! data folder instead, because Documents may be cloud-synced.
//! Saved every minute while listening; a crash loses at most a minute.

use crate::archive::labelled;
use crate::i18n::{locale, t, tv};
use crate::meetings::Meeting;
use crate::session::{format_transcript, RecordingSession};
use chrono::Datelike;
use regex::Regex;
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

/// Writes the meeting's file. `previous` (this session's own file) is rewritten or renamed; others are never touched.
pub fn write_transcript_file(dir: &Path, m: &Meeting, previous: Option<&Path>) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let name = transcript_file_name(m.start_time, &m.title);
    let file = match previous {
        Some(p) if p.parent() == Some(dir) && is_name_or_copy(p, &name) => p.to_path_buf(),
        _ => unique_path(dir, &name),
    };
    std::fs::write(&file, transcript_text(m))?;
    // The new file is complete before the old one goes, so a crash in between leaves a copy rather than nothing.
    if let Some(p) = previous {
        if p != file {
            if let Err(e) = std::fs::remove_file(p) {
                crate::warn!("session", "could not remove the earlier transcript file in {}: {e}", dir.display());
            }
        }
    }
    Ok(file)
}

type Draft = Arc<dyn Fn() -> Option<Meeting> + Send + Sync>;

pub struct TranscriptAutosave {
    pub dir: PathBuf,
    private_dir: PathBuf,
    draft: Mutex<Option<Draft>>,
    state: Mutex<(Option<PathBuf>, usize)>,
}

impl TranscriptAutosave {
    pub fn new(dir: PathBuf, private_dir: PathBuf) -> Arc<TranscriptAutosave> {
        Arc::new(TranscriptAutosave { dir, private_dir, draft: Mutex::new(None), state: Mutex::new((None, 0)) })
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
            if let Err(e) = self.save() {
                crate::warn!("session", "could not save the transcript so far: {e}");
            }
        }
    }

    /// A new session begins: an earlier one that never finished keeps its file.
    pub fn forget(&self) {
        *self.state.lock().unwrap() = (None, 0);
    }

    pub fn set_draft(&self, f: Draft) {
        *self.draft.lock().unwrap() = Some(f);
    }

    /// Writes the transcript so far, when something was heard since the last write or its folder changed.
    pub fn save(&self) -> std::io::Result<()> {
        // Locked before the session is read: a save that waited would write what the session was before it turned
        // private, or before it ended. The session never calls in here while it holds its own lock.
        let mut st = self.state.lock().unwrap();
        let draft = self.draft.lock().unwrap().clone();
        let Some(m) = draft.and_then(|d| d()) else { return Ok(()) };
        let folder = self.folder(&m);
        if m.transcript.len() == st.1 && st.0.as_deref().map_or(true, |p| p.parent() == Some(folder)) {
            return Ok(());
        }
        st.0 = Some(write_transcript_file(folder, &m, st.0.as_deref())?);
        st.1 = m.transcript.len();
        Ok(())
    }

    /// The finished session's file, named after its final title.
    pub fn finish(&self, m: &Meeting) -> std::io::Result<PathBuf> {
        let mut st = self.state.lock().unwrap();
        let result = write_transcript_file(self.folder(m), m, st.0.as_deref());
        *st = (None, 0);
        result
    }

    pub fn discard(&self) {
        let mut st = self.state.lock().unwrap();
        if let Some(f) = st.0.take() {
            let _ = std::fs::remove_file(f);
        }
        st.1 = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let first = write_transcript_file(&dir, &m, None).unwrap();
        let other = write_transcript_file(&dir, &m, None).unwrap();
        assert!(other.to_string_lossy().ends_with("Weekly sync (2).txt"));
        let again = write_transcript_file(&dir, &m, Some(&first)).unwrap();
        assert_eq!(again, first);
        m.title = "Renamed".into();
        let renamed = write_transcript_file(&dir, &m, Some(&first)).unwrap();
        assert!(!first.exists() && renamed.exists() && other.exists());
        let text = std::fs::read_to_string(&renamed).unwrap();
        assert!(text.starts_with("Renamed\r\n") && text.contains("Them: hi\r\n"));
        let _ = std::fs::remove_dir_all(dir);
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
        let minute = std::thread::spawn(move || minute.save().unwrap());
        was_read.recv().unwrap();
        meeting.lock().unwrap().local_only = Some(true);
        autosave.save().unwrap(); // what follow_privacy does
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
        let earlier = write_transcript_file(&dir, &meeting.lock().unwrap(), None).unwrap();
        autosave.save().unwrap();
        assert_eq!((count(&dir), count(&private_dir)), (2, 0));

        meeting.lock().unwrap().local_only = Some(true); // no new words
        autosave.save().unwrap();
        assert_eq!((count(&dir), count(&private_dir)), (1, 1));
        assert!(earlier.exists());

        autosave.discard();
        assert_eq!((count(&dir), count(&private_dir)), (1, 0));

        // Private only at the end: the finished file replaces the one in the normal folder.
        meeting.lock().unwrap().local_only = None;
        autosave.save().unwrap();
        meeting.lock().unwrap().local_only = Some(true);
        let done = autosave.finish(&meeting.lock().unwrap()).unwrap();
        assert!(done.starts_with(&private_dir));
        assert_eq!((count(&dir), count(&private_dir)), (1, 1));
        let _ = std::fs::remove_dir_all(root);
    }
}
