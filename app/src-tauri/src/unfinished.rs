//! The meeting or practice that is going on, on the disk (unfinished-<id>.json) from its first minute until the archive
//! has it there. When the app ends in between, by a crash, a power cut or a log out that did not wait, the next start puts
//! it into the archive. Each has a file of its own: one that the archive could not store yet is not in the next one's way.

use crate::disk::{self, Access};
use crate::meetings::{Meeting, MeetingEvent, MeetingStore, TextFile};
use crate::practice::PracticeService;
use crate::session::RecordingSession;
use crate::transcript_files::last_words_to_come;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

type Draft = Arc<dyn Fn() -> Option<Meeting> + Send + Sync>;

/// What a copy on the disk is good for: whose it is, how much was said, whether it is private, its text file and its event.
type Holds = (String, usize, bool, Option<TextFile>, Option<MeetingEvent>);

fn holds(m: &Meeting) -> Holds {
    (m.id.clone(), m.transcript.len(), m.is_local_only(), m.text_file.clone(), m.event.clone())
}

const NAME: &str = "unfinished-";

pub struct Unfinished {
    dir: PathBuf,
    /// What is going on as it would be stored now. None as soon as the archive has it, or nothing is to be kept.
    draft: Draft,
    on_disk: Mutex<Vec<Holds>>,
}

impl Unfinished {
    /// `dir`: the app's own folder.
    pub fn new(dir: &Path, draft: Draft) -> Arc<Unfinished> {
        Arc::new(Unfinished { dir: dir.into(), draft, on_disk: Mutex::default() })
    }

    fn file(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{NAME}{id}.json"))
    }

    /// One that could not be read, until the user has seen the line about it.
    pub fn damaged(&self) -> Option<PathBuf> {
        disk::damaged(&self.dir, NAME)
    }

    /// Whether there is a copy of this meeting, also one that cannot be read, set aside or not. And when nobody can look.
    pub fn has(&self, id: &str) -> bool {
        let copy = format!("{NAME}{id}.json");
        std::fs::read_dir(&self.dir).map_or(true, |files| files.flatten().any(|file| file.file_name().to_string_lossy().starts_with(&copy)))
    }

    /// Whether a copy of this meeting could not be read and was set aside, now or at an earlier start.
    pub fn was_set_aside(&self, id: &str) -> bool {
        !disk::copies_set_aside(&self.dir, &format!("{NAME}{id}.json")).is_empty()
    }

    /// The meeting is being deleted, and with it every copy, also one that cannot be read: it has its words.
    pub fn forget(&self, id: &str) -> std::io::Result<()> {
        let mut on_disk = self.on_disk.lock().unwrap();
        let copy = format!("{NAME}{id}.json");
        for file in std::fs::read_dir(&self.dir)?.flatten().filter(|file| file.file_name().to_string_lossy().starts_with(&copy)) {
            std::fs::remove_file(file.path())?;
        }
        on_disk.retain(|holds| holds.0 != id);
        Ok(())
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
        let holds = holds(&m);
        if on_disk.contains(&holds) {
            return Ok(());
        }
        disk::replace(&self.file(&m.id), &serde_json::to_vec(&m)?, Access::Private)?;
        on_disk.retain(|(id, ..)| *id != m.id);
        on_disk.push(holds);
        Ok(())
    }

    /// Removes every copy that nobody needs any more: the meeting is over, and it was discarded or is in the archive on
    /// the disk.
    pub fn tidy(&self, meetings: &MeetingStore) {
        let mut on_disk = self.on_disk.lock().unwrap();
        if on_disk.is_empty() {
            return;
        }
        let going_on = (self.draft)().map(|m| m.id);
        on_disk.retain(|(id, ..)| {
            if going_on.as_ref() == Some(id) || (meetings.unsaved().is_some() && meetings.get(id).is_some()) {
                return true;
            }
            match std::fs::remove_file(self.file(id)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    crate::warn!("session", "could not remove the copy of a meeting that is over: {e}");
                    true
                }
                _ => false,
            }
        });
    }

    /// At the start of the app: a meeting or practice that the last run did not finish goes into the archive. A normal
    /// one waits for its report there like any other. `private`: meetings stay on this computer now, so this one does
    /// too, whatever it was.
    pub fn recover(&self, meetings: &MeetingStore, private: bool) -> Vec<Meeting> {
        // Of all stores. The good copy of each is beside it.
        disk::remove_half_written(&self.dir, |file| file.ends_with(".json"));
        let names = std::fs::read_dir(&self.dir).into_iter().flatten().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned());
        let ids: Vec<String> = names.filter_map(|name| Some(name.strip_prefix(NAME)?.strip_suffix(".json")?.to_string())).collect();
        let back = ids.iter().filter_map(|id| self.recover_one(id, meetings, private)).collect();
        self.tidy(meetings);
        back
    }

    fn recover_one(&self, id: &str, meetings: &MeetingStore, private: bool) -> Option<Meeting> {
        let file = self.file(id);
        let mut m = match disk::read_json::<Meeting>(&file) {
            Ok(m) => m?,
            Err(e) => {
                crate::error!("session", "the unfinished meeting cannot be read: {e}");
                if let Err(e) = disk::set_aside(&file) {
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
            last_words_to_come(&mut m); // or it is still in Documents
            if m.is_local_only() && !m.is_practice() {
                m.status = "completed".into(); // as Finish does: its report waits for the button
            }
            meetings.save(m.clone(), false);
            crate::info!("session", "a meeting that was not finished is in the archive now ({} pieces)", m.transcript.len());
        }
        self.on_disk.lock().unwrap().push(holds(&m));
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
        let unfinished = Unfinished::new(&dir, Arc::new(move || draft.lock().unwrap().clone()));
        Desk { meetings: MeetingStore::new(dir.join("meetings.json")), dir, now, unfinished }
    }

    fn folder(name: &str) -> PathBuf {
        crate::test_dir::test_dir(&format!("unfinished-{name}"))
    }

    impl Desk {
        fn is_going_on(&self, m: Option<Meeting>) {
            *self.now.lock().unwrap() = m;
        }
        fn is_there(&self) -> bool {
            !self.copies().is_empty()
        }
        /// Whose copies there are.
        fn copies(&self) -> Vec<String> {
            let names = std::fs::read_dir(&self.dir).into_iter().flatten().flatten().map(|entry| entry.file_name().into_string().unwrap());
            let mut ids: Vec<String> = names.filter_map(|name| Some(name.strip_prefix(NAME)?.strip_suffix(".json")?.to_string())).collect();
            ids.sort();
            ids
        }
        /// The archive cannot be written: a folder is in the way.
        fn archive_is_stuck(&self, stuck: bool) {
            let in_the_way = self.dir.join("meetings.json.tmp");
            if stuck { std::fs::create_dir_all(in_the_way.join("x")).unwrap() } else { std::fs::remove_dir_all(in_the_way).unwrap() }
        }
    }

    #[test]
    fn after_a_crash_the_meeting_of_the_last_minute_is_in_the_archive() {
        for (local_only, switch, private, status) in [(None, false, None, "processing"), (Some(true), false, Some(true), "completed"), (None, true, Some(true), "completed")] {
            let dir = folder("crash");
            let first = run(dir.clone());
            assert_eq!(first.unfinished.recover(&first.meetings, false), [], "nothing is left from before");
            first.is_going_on(Some(Meeting { local_only, ..meeting("m", &["one"]) }));
            first.unfinished.save().unwrap();
            first.is_going_on(Some(Meeting { local_only, ..meeting("m", &["one", "two"]) }));
            first.unfinished.save().unwrap();
            drop(first); // no word to anybody: a crash

            let next = run(dir.clone());
            let back = next.unfinished.recover(&next.meetings, switch).remove(0);
            assert_eq!((back.transcript.len(), back.unfinished, back.local_only, back.status.as_str()), (2, Some(true), private, status));
            assert_eq!((next.meetings.list().len(), next.meetings.get("m").unwrap().title), (1, "Weekly".into()));
            assert_eq!(crate::archive::view(&next.meetings.get("m").unwrap())["unfinished"], true, "the page says so");
            assert!(!next.is_there());
            assert_eq!(run(dir.clone()).unfinished.recover(&next.meetings, switch), [], "only once");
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

        d.archive_is_stuck(true);
        d.meetings.save(meeting("m", &["one", "two"]), false);
        d.is_going_on(None);
        d.unfinished.tidy(&d.meetings);
        assert!(d.is_there(), "it is all that the disk has");

        d.archive_is_stuck(false);
        d.meetings.retry();
        d.unfinished.tidy(&d.meetings);
        assert!(!d.is_there());
        d.unfinished.save().unwrap();
        assert!(!d.is_there(), "a late save does not bring it back");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn while_the_archive_cannot_be_written_every_meeting_has_its_own_copy_and_a_discarded_one_none() {
        let dir = folder("several");
        let d = run(dir.clone());
        // The first one is over, and only the memory and its copy have it.
        d.is_going_on(Some(meeting("first", &["one"])));
        d.unfinished.save().unwrap();
        d.archive_is_stuck(true);
        d.meetings.save(meeting("first", &["one"]), false);
        d.is_going_on(None);
        d.unfinished.tidy(&d.meetings);
        for (id, discarded) in [("second", true), ("third", false)] {
            d.is_going_on(Some(meeting(id, &["a", "b"])));
            d.unfinished.save().unwrap();
            d.unfinished.tidy(&d.meetings);
            assert_eq!(d.copies(), ["first", id], "the minute of the next one leaves the first alone");
            if discarded {
                d.is_going_on(None);
                d.unfinished.tidy(&d.meetings);
                assert_eq!(d.copies(), ["first"], "nobody wants the second back");
            }
        }
        drop(d); // a crash
        std::fs::remove_dir_all(dir.join("meetings.json.tmp")).unwrap();
        let next = run(dir.clone());
        let mut back: Vec<String> = next.unfinished.recover(&next.meetings, false).into_iter().map(|m| m.id).collect();
        back.sort();
        assert_eq!((back, next.meetings.list().len(), next.copies()), (vec!["first".to_string(), "third".into()], 2, vec![]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn what_a_killed_run_was_writing_does_not_stay() {
        let dir = folder("half");
        let d = run(dir.clone());
        d.is_going_on(Some(meeting("m", &["one"])));
        d.unfinished.save().unwrap();
        for name in ["unfinished-m.json.tmp", "unfinished-old.json.tmp", "meetings.json.tmp", "documents.json.tmp", "other.tmp"] {
            std::fs::write(dir.join(name), "{\"text\":\"between us").unwrap();
        }
        let next = run(dir.clone());
        assert_eq!(next.unfinished.recover(&next.meetings, false).len(), 1);
        let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["meetings.json", "other.tmp"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_copy_that_cannot_be_read_is_told_and_is_not_in_the_way_of_the_others() {
        let dir = folder("damaged");
        let d = run(dir.clone());
        d.is_going_on(Some(meeting("m", &["one"])));
        d.unfinished.save().unwrap();
        std::fs::write(d.unfinished.file("x"), "{\"id\":").unwrap();
        let next = run(dir.clone());
        assert_eq!(next.unfinished.recover(&next.meetings, false).len(), 1);
        assert!(!next.is_there() && next.unfinished.damaged().is_some());
        disk::damaged_seen(&dir).unwrap();
        assert_eq!(next.unfinished.damaged(), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_deleted_meeting_leaves_no_copy_whether_it_can_be_read_or_not() {
        let dir = folder("forget");
        let d = run(dir.clone());
        for id in ["m", "m2"] {
            d.is_going_on(Some(meeting(id, &["one"])));
            d.unfinished.save().unwrap();
        }
        let damaged = d.unfinished.file("x");
        std::fs::write(&damaged, "{").unwrap();
        disk::set_aside(&damaged).unwrap();
        disk::damaged_seen(&dir).unwrap();
        assert_eq!(["m", "x", "y"].map(|id| d.unfinished.was_set_aside(id)), [false, true, false], "also when the user has read of it");
        d.unfinished.forget("m").unwrap();
        d.unfinished.forget("x").unwrap();
        d.unfinished.forget("never there").unwrap();
        assert_eq!((d.copies(), d.unfinished.has("x")), (vec!["m2".to_string()], false));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_copy_has_the_newest_text_file_of_the_meeting() {
        let dir = folder("text-file");
        let d = run(dir.clone());
        let with_file = |print: &str| Meeting { text_file: Some(crate::meetings::TextFile { path: "/a.txt".into(), print: print.into(), renaming: None }), ..meeting("m", &["one"]) };
        // The text file is written after the copy, and that is no new word.
        for m in [meeting("m", &["one"]), with_file("1"), with_file("2")] {
            d.is_going_on(Some(m));
            d.unfinished.save().unwrap();
        }
        let next = run(dir.clone());
        // And the archive the mark that its last words are still to be written.
        let mut m = with_file("2");
        last_words_to_come(&mut m);
        assert_eq!(next.unfinished.recover(&next.meetings, false)[0].text_file, m.text_file);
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
        assert_eq!(next.unfinished.recover(&next.meetings, false), []);
        assert_eq!((next.meetings.get("m").unwrap().transcript.len(), next.meetings.get("m").unwrap().unfinished, next.is_there()), (2, None, false));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn it_is_written_when_there_is_something_new() {
        let dir = folder("new");
        let d = run(dir.clone());
        let written = || d.copies().iter().filter(|id| std::fs::remove_file(d.unfinished.file(id)).is_ok()).count() == 1;
        let mut m = meeting("m", &["one"]);
        for (changed, expected) in [(m.clone(), true), (m.clone(), false), ({ m.local_only = Some(true); m.clone() }, true), ({ m.event = Some(Default::default()); m.clone() }, true), (m.clone(), false), (meeting("n", &["one"]), true)] {
            d.is_going_on(Some(changed));
            d.unfinished.save().unwrap();
            assert_eq!(written(), expected);
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
