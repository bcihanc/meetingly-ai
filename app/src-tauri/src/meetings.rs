//! Meetings persisted as one JSON array, newest first (port of electron/services/meetings.ts; same file,
//! <userData>/meetings.json). Records are typed where the app reads them and keep any other field as it was.

use crate::disk::{self, Access};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    pub text: String,
    #[serde(default)]
    pub timestamp: f64,
    #[serde(default)]
    pub confidence: f64,
    #[serde(default)]
    pub speaker: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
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
    format!("meeting_{}_{}", start as u64, &crate::chat::new_id()[..6].to_lowercase())
}

type Listener = Arc<dyn Fn(bool) + Send + Sync>;

/// The archive in memory, and what the disk does not have of it.
#[derive(Default)]
struct Archive {
    meetings: Vec<Meeting>,
    /// Records of the file that this version cannot read. They are written back as they were.
    unreadable: Vec<Value>,
    /// Why the last write failed: the memory is ahead of the disk.
    unsaved: Option<String>,
    /// The file could not be read and is still in its place, so nothing may be written there.
    in_the_way: bool,
    set_aside: Option<PathBuf>,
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
        let mut archive = Archive::default();
        match disk::read_json::<Vec<Value>>(&self.file) {
            Ok(records) => {
                for record in records.unwrap_or_default() {
                    match Meeting::deserialize(&record) {
                        Ok(m) => archive.meetings.push(m),
                        // One unreadable record must not cost the rest, nor itself.
                        Err(e) => {
                            crate::error!("meetings", "a record cannot be read, and stays as it is: {e}");
                            archive.unreadable.push(record);
                        }
                    }
                }
            }
            Err(e) => {
                crate::error!("meetings", "failed to read store: {e}");
                archive.in_the_way = true;
                let _ = self.clear_the_way(&mut archive);
            }
        }
        archive
    }

    fn clear_the_way(&self, archive: &mut Archive) -> std::io::Result<()> {
        if archive.in_the_way {
            archive.set_aside = Some(disk::set_aside(&self.file)?);
            archive.in_the_way = false;
        }
        Ok(())
    }

    /// Where the file went when it could not be read, for the one time that the user is told.
    pub fn take_set_aside(&self) -> Option<PathBuf> {
        self.with_all(|archive| archive.set_aside.take())
    }

    /// Why the disk does not have the newest state. None when it has.
    pub fn unsaved(&self) -> Option<String> {
        self.with_all(|archive| archive.unsaved.clone())
    }

    /// Writes again what could not be written.
    pub fn retry(&self) -> Result<(), String> {
        self.with_all(|archive| {
            if archive.unsaved.is_some() {
                self.persist(archive);
            }
            archive.unsaved.clone().map_or(Ok(()), Err)
        })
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

    fn persist(&self, archive: &mut Archive) {
        archive.meetings.sort_by(|a, b| b.start_time.partial_cmp(&a.start_time).unwrap_or(std::cmp::Ordering::Equal));
        let written = self.clear_the_way(archive).and_then(|_| {
            let records: Vec<Record> = archive.meetings.iter().map(Record::Meeting).chain(archive.unreadable.iter().map(Record::Unreadable)).collect();
            disk::replace(&self.file, &serde_json::to_vec_pretty(&records)?, Access::Private)
        });
        archive.unsaved = written.as_ref().err().map(disk::why);
        if let Err(e) = written {
            crate::error!("meetings", "failed to write store: {e}");
        }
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
