//! The meeting or practice that is going on, on the disk (unfinished.json) from its first minute until the archive has
//! it. When the app ends in between, by a crash, a power cut or a log out that did not wait, the next start puts it
//! into the archive.

use crate::disk::{self, Access};
use crate::meetings::{Meeting, MeetingStore};
use crate::practice::PracticeService;
use crate::session::RecordingSession;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

type Draft = Arc<dyn Fn() -> Option<Meeting> + Send + Sync>;

/// What a copy on the disk is good for: whose it is, how much was said, and whether it is private.
type Holds = (String, usize, bool);

pub struct Unfinished {
    file: PathBuf,
    /// What is going on as it would be stored now. None as soon as the archive has it, or nothing is to be kept.
    draft: Draft,
    on_disk: Mutex<Option<Holds>>,
}

impl Unfinished {
    pub fn new(file: PathBuf, draft: Draft) -> Arc<Unfinished> {
        Arc::new(Unfinished { file, draft, on_disk: Mutex::default() })
    }

    /// The file goes with every normal end: when the archive has the meeting or the practice, and when it is discarded.
    pub fn follow(self: &Arc<Self>, session: &RecordingSession, practice: &PracticeService, meetings: &Arc<MeetingStore>) {
        let (me, meetings_now) = (self.clone(), Arc::downgrade(meetings));
        let tidy = move || {
            if let Some(meetings) = meetings_now.upgrade() {
                me.tidy(&meetings);
            }
        };
        let after = tidy.clone();
        meetings.on_changed(move |_| after()); // also when a later try has brought it to the disk
        let after = tidy.clone();
        practice.events.on("settled", move |_| after());
        let after = tidy.clone();
        session.events.on("stored", move |_| after());
        session.events.on("state", move |state| {
            if state["status"] == "idle" {
                tidy();
            }
        });
    }

    /// Writes what is going on, when that is more than the disk has.
    pub fn save(&self) -> std::io::Result<()> {
        // Locked before the draft is taken: a save that waited would bring back what `tidy` has removed.
        let mut on_disk = self.on_disk.lock().unwrap();
        let Some(m) = (self.draft)() else { return Ok(()) };
        let holds = (m.id.clone(), m.transcript.len(), m.is_local_only());
        if on_disk.as_ref() == Some(&holds) {
            return Ok(());
        }
        disk::replace(&self.file, &serde_json::to_vec(&m)?, Access::Private)?;
        *on_disk = Some(holds);
        Ok(())
    }

    /// Removes the file when nothing is going on any more. It stays as long as the archive is not on the disk.
    pub fn tidy(&self, meetings: &MeetingStore) {
        let mut on_disk = self.on_disk.lock().unwrap();
        if on_disk.is_none() || (self.draft)().is_some() || meetings.unsaved().is_some() {
            return;
        }
        match std::fs::remove_file(&self.file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => crate::warn!("session", "could not remove {}: {e}", self.file.display()),
            _ => *on_disk = None,
        }
    }

    /// At the start of the app: a meeting or practice that the last run did not finish goes into the archive. A normal
    /// one waits for its report there like any other. `private`: meetings stay on this computer now, so this one does
    /// too, whatever it was.
    pub fn recover(&self, meetings: &MeetingStore, private: bool) -> Option<Meeting> {
        let mut on_disk = self.on_disk.lock().unwrap();
        let mut m = match disk::read_json::<Meeting>(&self.file) {
            Ok(m) => m?,
            Err(e) => {
                crate::error!("session", "the unfinished meeting cannot be read: {e}");
                if let Err(e) = disk::set_aside(&self.file) {
                    crate::error!("session", "and it could not be set aside: {e}");
                }
                return None;
            }
        };
        // The end came between the archive and this file.
        let stored = meetings.get(&m.id).is_some();
        if !stored {
            m.unfinished = Some(true);
            if private {
                m.local_only = Some(true);
            }
            if m.is_local_only() && !m.is_practice() {
                m.status = "completed".into(); // as Finish does: its report waits for the button
            }
            meetings.save(m.clone(), false);
            crate::info!("session", "a meeting that was not finished is in the archive now ({} pieces)", m.transcript.len());
        }
        *on_disk = Some((m.id.clone(), m.transcript.len(), m.is_local_only()));
        drop(on_disk);
        self.tidy(meetings);
        (!stored).then_some(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meetings::Segment;

    fn meeting(id: &str, words: &[&str]) -> Meeting {
        let transcript = words.iter().map(|w| Segment { text: w.to_string(), channel: Some("them".into()), ..Default::default() }).collect();
        Meeting { id: id.into(), title: "Weekly".into(), status: "processing".into(), transcript, ..Default::default() }
    }

    struct Desk {
        dir: PathBuf,
        /// What is going on.
        now: Arc<Mutex<Option<Meeting>>>,
        meetings: MeetingStore,
        unfinished: Arc<Unfinished>,
    }

    /// One run of the app in this folder.
    fn run(dir: PathBuf) -> Desk {
        let now = Arc::new(Mutex::new(None));
        let draft = now.clone();
        let unfinished = Unfinished::new(dir.join("unfinished.json"), Arc::new(move || draft.lock().unwrap().clone()));
        Desk { meetings: MeetingStore::new(dir.join("meetings.json")), dir, now, unfinished }
    }

    fn folder(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("meetingly-unfinished-{name}-{}-{}", std::process::id(), crate::chat::new_id()))
    }

    impl Desk {
        fn is_going_on(&self, m: Option<Meeting>) {
            *self.now.lock().unwrap() = m;
        }
        fn is_there(&self) -> bool {
            self.dir.join("unfinished.json").exists()
        }
    }

    #[test]
    fn after_a_crash_the_meeting_of_the_last_minute_is_in_the_archive() {
        for (local_only, switch, private, status) in [(None, false, None, "processing"), (Some(true), false, Some(true), "completed"), (None, true, Some(true), "completed")] {
            let dir = folder("crash");
            let first = run(dir.clone());
            assert_eq!(first.unfinished.recover(&first.meetings, false), None, "nothing is left from before");
            first.is_going_on(Some(Meeting { local_only, ..meeting("m", &["one"]) }));
            first.unfinished.save().unwrap();
            first.is_going_on(Some(Meeting { local_only, ..meeting("m", &["one", "two"]) }));
            first.unfinished.save().unwrap();
            drop(first); // no word to anybody: a crash

            let next = run(dir.clone());
            let back = next.unfinished.recover(&next.meetings, switch).unwrap();
            assert_eq!((back.transcript.len(), back.unfinished, back.local_only, back.status.as_str()), (2, Some(true), private, status));
            assert_eq!((next.meetings.list().len(), next.meetings.get("m").unwrap().title), (1, "Weekly".into()));
            assert_eq!(crate::archive::view(&next.meetings.get("m").unwrap())["unfinished"], true, "the page says so");
            assert!(!next.is_there());
            assert_eq!(run(dir.clone()).unfinished.recover(&next.meetings, switch), None, "only once");
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn it_goes_once_the_archive_is_on_the_disk_and_not_before() {
        let dir = folder("tidy");
        let d = run(dir.clone());
        d.is_going_on(Some(meeting("m", &["one"])));
        d.unfinished.save().unwrap();
        d.unfinished.tidy(&d.meetings);
        assert!(d.is_there(), "the meeting goes on");

        // The archive cannot be written: a folder is in the way.
        let in_the_way = dir.join("meetings.json.tmp/x");
        std::fs::create_dir_all(&in_the_way).unwrap();
        d.meetings.save(meeting("m", &["one", "two"]), false);
        d.is_going_on(None);
        d.unfinished.tidy(&d.meetings);
        assert!(d.is_there(), "it is all that the disk has");

        std::fs::remove_dir_all(dir.join("meetings.json.tmp")).unwrap();
        d.meetings.retry();
        d.unfinished.tidy(&d.meetings);
        assert!(!d.is_there());
        d.unfinished.save().unwrap();
        assert!(!d.is_there(), "a late save does not bring it back");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn what_the_archive_has_already_does_not_come_twice() {
        let dir = folder("twice");
        let d = run(dir.clone());
        d.is_going_on(Some(meeting("m", &["one"])));
        d.unfinished.save().unwrap();
        d.meetings.save(meeting("m", &["one", "two"]), false);
        let next = run(dir.clone());
        assert_eq!(next.unfinished.recover(&next.meetings, false), None);
        assert_eq!((next.meetings.get("m").unwrap().transcript.len(), next.meetings.get("m").unwrap().unfinished, next.is_there()), (2, None, false));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn it_is_written_when_there_is_something_new() {
        let dir = folder("new");
        let d = run(dir.clone());
        let written = || std::fs::remove_file(dir.join("unfinished.json")).is_ok();
        let mut m = meeting("m", &["one"]);
        for (changed, expected) in [(m.clone(), true), (m.clone(), false), ({ m.local_only = Some(true); m.clone() }, true), (meeting("n", &["one"]), true)] {
            d.is_going_on(Some(changed));
            d.unfinished.save().unwrap();
            assert_eq!(written(), expected);
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
