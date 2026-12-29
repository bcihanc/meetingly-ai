//! Meetings persisted as one JSON array, newest first (port of electron/services/meetings.ts; same file,
//! <userData>/meetings.json). Records are typed where the app reads them and keep any other field as it was.

use crate::calendar::Guest;
use crate::disk::{self, JsonFile};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    pub text: String,
    #[serde(default)]
    pub timestamp: f64,
    #[serde(default)]
    pub confidence: f64,
    /// Of the other side the person in `Meeting::people`. From an engine that hears both sides as one (Deepgram) its own
    /// number, and then there is no channel.
    #[serde(default)]
    pub speaker: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    /// Where it begins and ends in the sound of its session, in ms. Pauses are not in that sound. None when the engine
    /// did not tell, and in meetings from before this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<f64>,
    /// Nobody but its speaker is heard in it, so it can be played to say who that is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub one_voice: bool,
}

/// Somebody on the other side of a meeting (who_spoke.rs).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Person {
    /// The number that their segments have in `speaker`. It stays when others come or go.
    pub speaker: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The user has said that the name is right. Until then it is a guess.
    #[serde(default)]
    pub confirmed: bool,
    /// The saved person whose voice it is (saved_people.rs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person_id: Option<String>,
    /// The ids of the saved people whose voice it can be, when there are several. The user has not said yet which one it is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offered: Vec<String>,
    /// Nothing but the event of the calendar stands behind the name, so a guess goes with it (meeting_event.rs).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub invited: bool,
    /// The user has said no to a name, or has taken one away. So none comes by itself any more.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refused: bool,
}

/// The event of the calendar that a meeting is for, as it was when it was chosen (meeting_event.rs).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct MeetingEvent {
    #[serde(default)]
    pub id: String,
    /// In one line, and empty when it has none.
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub guests: Vec<Guest>,
}

/// What the report was written from.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Reported {
    /// The names that went along with the request.
    pub names: Vec<String>,
    /// The guests of the event that the request had. When the meeting has one of them no more, the report can name somebody who
    /// had nothing to do with it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guests: Vec<String>,
    /// The SHA-256 of the transcript as the model has read it. When it has another one, somebody was named since, or lines
    /// went to somebody else.
    pub print: String,
}

/// The text file of a meeting (transcript_files.rs), so that it can be found again.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct TextFile {
    /// Its name is made from the title, so it never goes into the log.
    pub path: String,
    /// The SHA-256 of what was written. When the file has another one, somebody has changed it.
    pub print: String,
    /// Set until the file has the name, the folder and the content that it is to have. What one run does not finish the next
    /// start does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renaming: Option<Renaming>,
}

impl TextFile {
    /// Where the file can be.
    pub fn places(&self) -> impl Iterator<Item = &str> {
        let next = match &self.renaming {
            Some(Renaming::To { path, .. }) => Some(path.as_str()),
            _ => None,
        };
        [self.path.as_str()].into_iter().chain(next).filter(|place| !place.is_empty())
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Renaming {
    /// Nothing of it is written yet, or it is at `path` already. That is empty before anybody has looked for a free name.
    New,
    /// The file is to have the title that the meeting has now in its name, and to be in the folder where such a meeting's belongs.
    Wanted,
    /// The file can be here already, with its old content or with that of this print. When the place is the old one, only the
    /// content is another. An empty place is as `Wanted`, and the file can have that content already where it is.
    To { path: String, print: String },
}

/// What a practice was about, in the user's words. Its feedback can be written again from this and the transcript.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct PracticeAbout {
    pub who: String,
    pub topic: String,
    pub use_documents: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Meeting {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_id: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub start_time: f64,
    #[serde(default)]
    pub end_time: f64,
    #[serde(default)]
    pub duration: f64,
    #[serde(default)]
    pub transcript: Vec<Segment>,
    #[serde(default)]
    pub full_transcript_text: String,
    #[serde(default)]
    pub language: String,
    /// "processing" | "completed" | "failed"
    #[serde(default)]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<Value>,
    /// Why the last report failed, in words for the user. It quotes nothing of the meeting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_only: Option<bool>,
    /// "practice", or none for a meeting that was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub practice: Option<PracticeAbout>,
    /// The app ended while it was going on (unfinished.rs), so its end can be missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unfinished: Option<bool>,
    /// None when it has none, when it could not be written, and in meetings from before this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_file: Option<TextFile>,
    /// Who speaks on the other side. Empty until they are told apart, and when that could not be done.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub people: Vec<Person>,
    /// None in meetings from before this field, and without a report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported: Option<Reported>,
    /// Which tasks of the report are in the user's reminders, by their places in it. Whoever changes the report has to let
    /// them follow (`follow` in reminders.rs).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reminded: Vec<usize>,
    /// None when nobody knows of one. Only `put` in meeting_event.rs changes it, because the title and a guess follow it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<MeetingEvent>,
    #[serde(default)]
    pub created_at: f64,
    #[serde(default)]
    pub updated_at: f64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Meeting {
    pub fn is_local_only(&self) -> bool {
        self.local_only == Some(true)
    }

    pub fn is_practice(&self) -> bool {
        self.kind.as_deref() == Some("practice")
    }
}

pub fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as f64).unwrap_or(0.0)
}

pub fn new_meeting_id(start: f64) -> String {
    // Its end is random. Its beginning is the time, which two of them can share.
    let id = crate::chat::new_id();
    format!("meeting_{}_{}", start as u64, &id[id.len() - 5..])
}

type Listener = Arc<dyn Fn(bool) + Send + Sync>;

/// The archive in memory.
struct Archive {
    meetings: Vec<Meeting>,
    /// Records of the file that this version cannot read. They are written back as they were.
    unreadable: Vec<Value>,
    file: JsonFile,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Record<'a> {
    Meeting(&'a Meeting),
    Unreadable(&'a Value),
}

/// Events: listeners get `quiet` (true for sync's own writes, which windows still refresh on but sync ignores).
pub struct MeetingStore {
    file: PathBuf,
    archive: Mutex<Option<Archive>>,
    listeners: Mutex<Vec<Listener>>,
}

impl MeetingStore {
    pub fn new(file: PathBuf) -> MeetingStore {
        MeetingStore { file, archive: Mutex::new(None), listeners: Default::default() }
    }

    pub fn on_changed(&self, listener: impl Fn(bool) + Send + Sync + 'static) {
        self.listeners.lock().unwrap().push(Arc::new(listener));
    }

    fn with_all<R>(&self, f: impl FnOnce(&mut Archive) -> R) -> R {
        f(self.archive.lock().unwrap().get_or_insert_with(|| self.load()))
    }

    fn load(&self) -> Archive {
        let mut archive = Archive { meetings: vec![], unreadable: vec![], file: JsonFile::new(self.file.clone()) };
        for record in archive.file.read::<Vec<Value>>().unwrap_or_default() {
            match Meeting::deserialize(&record) {
                Ok(m) => archive.meetings.push(m),
                // One unreadable record must not cost the rest, nor itself.
                Err(e) => {
                    crate::error!("meetings", "a record cannot be read, and stays as it is: {}", disk::broken(&e));
                    archive.unreadable.push(record);
                }
            }
        }
        archive
    }

    /// Where the file went when it could not be read, for the one time that the user is told.
    pub fn take_set_aside(&self) -> Option<PathBuf> {
        self.with_all(|archive| archive.file.take_set_aside())
    }

    /// Why the disk does not have the newest state. None when it has.
    pub fn unsaved(&self) -> Option<String> {
        self.with_all(|archive| archive.file.unsaved())
    }

    /// Writes again what could not be written.
    pub fn retry(&self) {
        self.with_all(|archive| {
            if archive.file.unsaved().is_some() {
                self.persist(archive);
            }
        });
    }

    /// Looks at the stored meetings without copying them. The store stays locked, so `f` must not call it.
    pub fn read<R>(&self, f: impl FnOnce(&[Meeting]) -> R) -> R {
        self.with_all(|archive| f(&archive.meetings))
    }

    pub fn list(&self) -> Vec<Meeting> {
        self.read(|all| all.to_vec())
    }

    pub fn get(&self, id: &str) -> Option<Meeting> {
        self.read(|all| all.iter().find(|m| m.id == id).cloned())
    }

    /// Whether the archive on the disk has this meeting, and not only the memory.
    pub fn is_on_disk(&self, id: &str) -> bool {
        self.with_all(|archive| archive.file.unsaved().is_none() && archive.meetings.iter().any(|m| m.id == id))
    }

    /// Whether the archive has this meeting, also as a record that this version cannot read.
    pub fn knows(&self, id: &str) -> bool {
        self.with_all(|archive| archive.meetings.iter().any(|m| m.id == id) || archive.unreadable.iter().any(|record| record["id"] == id))
    }

    /// The names of damaged archives that were set aside and can still have a meeting that began at this time. One that was
    /// written last before that cannot.
    pub fn damaged_with(&self, start_time: f64) -> Vec<String> {
        let (Some(dir), Some(name)) = (self.file.parent(), self.file.file_name()) else { return vec![] };
        let written = |file: &Path| Some(std::fs::metadata(file).ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as f64);
        let mut names: Vec<String> = disk::copies_set_aside(dir, &name.to_string_lossy())
            .iter()
            .filter(|file| written(file).is_none_or(|at| at >= start_time))
            .filter_map(|file| Some(file.file_name()?.to_string_lossy().into_owned()))
            .collect();
        names.sort();
        names
    }

    /// `quiet` writes without bumping updatedAt and is ignored by sync (used by sync itself to avoid echo loops).
    pub fn save(&self, mut meeting: Meeting, quiet: bool) {
        self.with_all(|archive| {
            if !quiet {
                meeting.updated_at = now_ms();
            }
            let all = &mut archive.meetings;
            match all.iter().position(|m| m.id == meeting.id) {
                Some(i) => all[i] = meeting,
                None => all.insert(0, meeting),
            }
            self.persist(archive);
        });
        self.emit(quiet);
    }

    /// Changes a stored meeting in place, if it still exists. Nobody else changes it meanwhile: the store stays locked,
    /// so `f` must not call it.
    pub fn update(&self, id: &str, quiet: bool, f: impl FnOnce(&mut Meeting)) -> Option<Meeting> {
        let changed = self.with_all(|archive| {
            let meeting = archive.meetings.iter_mut().find(|m| m.id == id)?;
            f(meeting);
            if !quiet {
                meeting.updated_at = now_ms();
            }
            let changed = meeting.clone();
            self.persist(archive);
            Some(changed)
        })?;
        self.emit(quiet);
        Some(changed)
    }

    /// The same for all of them, with one write. `f` says whether it has changed the meeting.
    pub fn update_all(&self, quiet: bool, mut f: impl FnMut(&mut Meeting) -> bool) {
        let changed = self.with_all(|archive| {
            let mut changed = false;
            for meeting in archive.meetings.iter_mut().filter_map(|m| f(m).then_some(m)) {
                changed = true;
                if !quiet {
                    meeting.updated_at = now_ms();
                }
            }
            if changed {
                self.persist(archive);
            }
            changed
        });
        if changed {
            self.emit(quiet);
        }
    }

    pub fn delete(&self, id: &str) -> bool {
        let removed = self.with_all(|archive| {
            let before = archive.meetings.len();
            archive.meetings.retain(|m| m.id != id);
            let removed = archive.meetings.len() != before;
            if removed {
                self.persist(archive);
            }
            removed
        });
        if removed {
            self.emit(false);
        }
        removed
    }

    /// What the disk does not take stays in memory, and `unsaved` says why.
    fn persist(&self, archive: &mut Archive) {
        archive.meetings.sort_by(|a, b| b.start_time.partial_cmp(&a.start_time).unwrap_or(std::cmp::Ordering::Equal));
        let records: Vec<Record> = archive.meetings.iter().map(Record::Meeting).chain(archive.unreadable.iter().map(Record::Unreadable)).collect();
        let _ = archive.file.write(&records);
    }

    fn emit(&self, quiet: bool) {
        let listeners: Vec<Listener> = self.listeners.lock().unwrap().clone();
        for l in listeners {
            l(quiet);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kind_of_a_meeting_is_read_and_written_back_as_it_was() {
        let dir = std::env::temp_dir().join(format!("meetingly-meetings-kind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("meetings.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&file, r#"[{"id":"p","startTime":2,"kind":"practice"},{"id":"o","startTime":1}]"#).unwrap();
        let store = MeetingStore::new(file.clone());
        assert_eq!(store.read(|all| all.iter().map(|m| m.is_practice()).collect::<Vec<_>>()), [true, false]);
        store.update("o", false, |m| m.title = "changed".into());
        let written: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(written[0]["kind"], "practice");
        assert!(written[1].get("kind").is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_meeting_from_before_the_times_in_its_sound_is_written_back_unchanged() {
        let dir = folder("times");
        let file = dir.join("meetings.json");
        let line = |text: &str, channel: &str| serde_json::json!({ "text": text, "timestamp": 1.5, "confidence": 1.0, "speaker": null, "channel": channel });
        let old = serde_json::json!([{
            "id": "m", "title": "Launch", "startTime": 1.0, "endTime": 9.0, "duration": 8.0, "transcript": [line("Hello", "them"), line("Hi", "you")],
            "fullTranscriptText": "Them: Hello\nYou: Hi", "language": "en", "status": "completed", "createdAt": 9.0, "updatedAt": 9.0
        }]);
        std::fs::write(&file, serde_json::to_vec(&old).unwrap()).unwrap();
        let store = MeetingStore::new(file.clone());
        store.update("m", true, |m| assert_eq!((m.transcript[0].from, m.transcript[1].to), (None, None)));
        assert_eq!(records(&file), *old.as_array().unwrap());

        // A new line keeps its place.
        store.update("m", true, |m| m.transcript.push(Segment { text: "Bye".into(), from: Some(2000.0), to: Some(3500.0), ..Default::default() }));
        let new = records(&file)[0]["transcript"][2].clone();
        assert_eq!((new["from"].as_f64(), new["to"].as_f64()), (Some(2000.0), Some(3500.0)));
        assert_eq!(MeetingStore::new(file).get("m"), store.get("m"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn what_a_practice_was_about_is_optional_in_the_file() {
        // From before the field, with its kind and without: read, and written back without anything new.
        for old in [r#"{"id":"o","status":"completed"}"#, r#"{"id":"p","kind":"practice"}"#] {
            let old: Meeting = serde_json::from_str(old).unwrap();
            assert_eq!(old.practice, None);
            assert!(serde_json::to_value(&old).unwrap().get("practice").is_none());
        }
        let about = PracticeAbout { who: "Ada".into(), topic: "sales".into(), use_documents: true };
        let written = serde_json::to_value(Meeting { practice: Some(about.clone()), ..Default::default() }).unwrap();
        assert_eq!(written["practice"], serde_json::json!({ "who": "Ada", "topic": "sales", "useDocuments": true }));
        assert_eq!(serde_json::from_value::<Meeting>(written).unwrap().practice, Some(about));
    }

    #[test]
    fn the_reason_of_a_failed_report_is_optional_in_the_file() {
        let old: Meeting = serde_json::from_str(r#"{"id":"o","status":"failed"}"#).unwrap();
        assert_eq!(old.report_error, None);
        assert!(serde_json::to_value(&old).unwrap().get("reportError").is_none());
        let failed = Meeting { report_error: Some("why".into()), ..old };
        let written = serde_json::to_value(&failed).unwrap();
        assert_eq!(written["reportError"], "why");
        assert_eq!(serde_json::from_value::<Meeting>(written).unwrap(), failed);
    }

    fn folder(name: &str) -> PathBuf {
        let dir = crate::test_dir::test_dir(&format!("archive-{name}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn records(file: &std::path::Path) -> Vec<Value> {
        serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
    }

    #[test]
    fn a_damaged_archive_is_set_aside_and_never_written_over() {
        let whole = serde_json::to_vec(&(0..200).map(|i| Meeting { id: format!("m{i}"), title: "Ünlü".into(), start_time: i as f64, ..Default::default() }).collect::<Vec<_>>()).unwrap();
        let mut no_text = whole.clone();
        no_text[5000] = 0xff;
        for damaged in [whole[..whole.len() - 2].to_vec(), no_text, vec![]] {
            let dir = folder("damaged");
            let file = dir.join("meetings.json");
            std::fs::write(&file, &damaged).unwrap();
            let store = MeetingStore::new(file.clone());
            assert!(store.list().is_empty());
            store.save(Meeting { id: "new".into(), ..Default::default() }, false);
            let aside = store.take_set_aside().unwrap();
            assert_eq!(std::fs::read(&aside).unwrap(), damaged);
            assert_eq!((records(&file).len(), store.take_set_aside(), store.unsaved()), (1, None, None), "told once");
            assert_eq!(MeetingStore::new(file.clone()).take_set_aside(), Some(aside), "and at the next start, until it is seen");
            disk::damaged_seen(&dir).unwrap();
            assert_eq!(MeetingStore::new(file).take_set_aside(), None);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn a_damaged_archive_can_have_the_meetings_that_were_there_before_it() {
        let dir = folder("damaged-with");
        let file = dir.join("meetings.json");
        let before = now_ms() - 60_000.0;
        std::fs::write(&file, "[{").unwrap();
        std::fs::write(dir.join("documents.json.damaged-2026-12-28-101500"), "[{").unwrap();
        let store = MeetingStore::new(file);
        let name = store.take_set_aside().unwrap().file_name().unwrap().to_string_lossy().into_owned();
        disk::damaged_seen(&dir).unwrap();
        assert_eq!(store.damaged_with(before), [name], "also when the user has closed the line about it");
        assert_eq!(store.damaged_with(now_ms() + 60_000.0), Vec::<String>::new());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn records_that_this_version_cannot_read_stay_as_they_are() {
        let dir = folder("records");
        let file = dir.join("meetings.json");
        let odd = [serde_json::json!({ "id": "x", "transcript": [{ "text": "hi", "speaker": "Ann" }], "later": [1, 2.5] }), serde_json::json!({ "id": "y", "duration": null }), serde_json::json!(7)];
        std::fs::write(&file, serde_json::to_vec(&[&[serde_json::json!({ "id": "a", "startTime": 1 })][..], &odd].concat()).unwrap()).unwrap();
        for id in ["b", "c"] {
            let store = MeetingStore::new(file.clone());
            assert_eq!(["a", "x", "y", "z"].map(|id| store.knows(id)), [true, true, true, false], "it knows them all the same");
            store.save(Meeting { id: id.into(), ..Default::default() }, false);
            store.delete(id);
        }
        let kept = records(&file);
        assert_eq!((kept.len(), &kept[1..]), (4, &odd[..]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_damaged_archive_that_cannot_be_moved_is_not_written_over_either() {
        use std::os::unix::fs::PermissionsExt;
        let dir = folder("stuck");
        let file = dir.join("meetings.json");
        std::fs::write(&file, "[{").unwrap();
        let rights = |mode| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
        rights(0o500);
        let store = MeetingStore::new(file.clone());
        store.save(Meeting { id: "new".into(), ..Default::default() }, false);
        let (unsaved, still) = (store.unsaved(), std::fs::read(&file).unwrap());
        rights(0o700);
        assert_eq!((unsaved.as_deref(), still.as_slice()), (Some("The system refused access."), &b"[{"[..]));
        store.retry();
        assert_eq!((store.unsaved(), records(&file).len()), (None, 1));
        assert_eq!(std::fs::read(store.take_set_aside().unwrap()).unwrap(), b"[{");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn what_the_disk_does_not_take_stays_in_memory_until_it_does() {
        let dir = folder("full");
        let file = dir.join("meetings.json");
        let store = MeetingStore::new(file.clone());
        store.save(Meeting { id: "a".into(), ..Default::default() }, false);
        // As on a full disk, the new copy cannot be made.
        let in_the_way = dir.join("meetings.json.tmp");
        std::fs::create_dir(&in_the_way).unwrap();
        store.save(Meeting { id: "b".into(), ..Default::default() }, false);
        store.update("a", false, |m| m.title = "changed".into());
        assert!(store.unsaved().is_some());
        assert_eq!((store.list().len(), records(&file).len()), (2, 1), "the good copy is untouched");
        assert!(!store.is_on_disk("b"));
        store.retry();
        assert!(store.unsaved().is_some());
        std::fs::remove_dir(&in_the_way).unwrap();
        store.retry();
        assert_eq!((store.unsaved(), MeetingStore::new(file).list()), (None, store.list()));
        assert!(store.is_on_disk("b") && !store.is_on_disk("c"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_change_of_many_is_one_write_and_none_when_nothing_changes() {
        let dir = folder("all");
        let file = dir.join("meetings.json");
        let store = MeetingStore::new(file.clone());
        for id in ["a", "b", "c"] {
            store.save(Meeting { id: id.into(), ..Default::default() }, true);
        }
        let told = Arc::new(Mutex::new(vec![]));
        let log = told.clone();
        store.on_changed(move |quiet| log.lock().unwrap().push(quiet));
        std::fs::remove_file(&file).unwrap();
        store.update_all(true, |_| false);
        assert!(!file.exists() && told.lock().unwrap().is_empty());
        store.update_all(true, |m| {
            m.title = format!("not {}", m.id);
            m.id != "b"
        });
        assert_eq!((records(&file).len(), told.lock().unwrap().clone()), (3, vec![true]));
        assert!(store.list().iter().all(|m| m.updated_at == 0.0));
        store.update_all(false, |m| m.id == "b");
        assert_eq!(store.list().iter().filter(|m| m.updated_at > 0.0).map(|m| m.id.clone()).collect::<Vec<_>>(), ["b"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn two_changes_at_once_both_count() {
        let dir = folder("both");
        let store = Arc::new(MeetingStore::new(dir.join("meetings.json")));
        store.save(Meeting { id: "a".into(), ..Default::default() }, false);
        let add = |field: fn(&mut Meeting) -> &mut f64| {
            let store = store.clone();
            std::thread::spawn(move || (0..60).for_each(|_| drop(store.update("a", true, |m| *field(m) += 1.0))))
        };
        let (reports, sync) = (add(|m| &mut m.duration), add(|m| &mut m.end_time));
        reports.join().unwrap();
        sync.join().unwrap();
        let m = store.get("a").unwrap();
        assert_eq!((m.duration, m.end_time), (60.0, 60.0));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn keeps_newest_first_stamps_updates_and_keeps_unknown_fields() {
        let dir = std::env::temp_dir().join(format!("meetingly-meetings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("meetings.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&file, r#"[{"id":"a","startTime":1,"status":"completed","futureField":42},{"bad":true}]"#).unwrap();
        let store = MeetingStore::new(file.clone());
        assert_eq!(store.list().len(), 1);
        store.save(Meeting { id: "b".into(), start_time: 5.0, status: "processing".into(), ..Default::default() }, false);
        let list = store.list();
        assert_eq!(list.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["b", "a"]);
        assert!(list[0].updated_at > 0.0);
        store.update("a", true, |m| m.status = "failed".into());
        let reread = MeetingStore::new(file).get("a").unwrap();
        assert_eq!(reread.status, "failed");
        assert_eq!(reread.extra["futureField"], 42);
        assert!(store.delete("b") && !store.delete("b"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
