//! The one thread that writes and deletes everything of the recordings, in the order in which it was asked (recordings.rs).

use super::pictures::{is_waited_for, part_at, parts_in, remove_pictures};
use super::{folders, is_link, is_ours, new_file, remove, remove_empty, remove_files, Room, Shared, Stage, What, GOING, HALF_PACKED, KEEPS_FREE, NOT_STORED, OURS, PACKED, PEOPLE_LATER, UNPACKED, WAV};
use crate::disk;
use crate::i18n::t;
use crate::settings::SettingsStore;
use crate::sound_file::{complete, header, LONGEST, SECOND_BYTES};
use serde_json::Value;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Error, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc, PoisonError};
use tokio::sync::oneshot;

pub(super) enum Job {
    Sound(String, Vec<u8>),
    /// A place for a part of the picture, which begins at so many ms.
    Part(String, u64, oneshot::Sender<std::io::Result<PathBuf>>),
    PartEnded(String),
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

struct Open {
    id: String,
    /// None once the sound has ended.
    file: Option<File>,
    bytes: u64,
}

pub(super) struct Writer {
    dir: PathBuf,
    settings: Arc<SettingsStore>,
    shared: Arc<Shared>,
    room: Room,
    /// The meeting that is going on.
    open: Option<Open>,
    /// No sound is begun twice: the second beginning would be somewhere in the middle of the session.
    begun: HashSet<String>,
    /// The meetings of which a part of the picture is being written now.
    filming: Vec<String>,
}

impl Writer {
    pub(super) fn new(dir: PathBuf, settings: Arc<SettingsStore>, shared: Arc<Shared>, room: Room) -> Writer {
        Writer { dir, settings, shared, room, open: None, begun: HashSet::new(), filming: vec![] }
    }

    pub(super) fn work(mut self, todo: mpsc::Receiver<Job>) {
        for job in todo {
            match job {
                Job::Sound(id, pcm16) => {
                    self.sound(&id, &pcm16);
                    self.shared.waiting.fetch_sub(pcm16.len(), Ordering::SeqCst);
                }
                Job::Part(id, from, done) => drop(done.send(self.part(&id, from))),
                Job::PartEnded(id) => {
                    if let Some(n) = self.filming.iter().position(|other| *other == id) {
                        self.filming.remove(n);
                    }
                    self.settled(&id);
                }
                Job::Close(id) => {
                    if self.is_open(&id) {
                        self.close();
                    }
                    self.shared.over(&id);
                    self.settled(&id);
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
                    self.settled(&id);
                }
                Job::PeopleLater(id) => {
                    if let Err(e) = self.people_later(&id) {
                        crate::warn!("recordings", "the people of a meeting stay untold: {e}");
                    }
                    self.settled(&id);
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

    /// Only beside a sound: without that nobody knows where in the meeting it is.
    fn part(&mut self, id: &str, from: u64) -> std::io::Result<PathBuf> {
        let folder = self.dir.join(id);
        if !self.is_open(id) || !folder.is_dir() {
            return Err(ErrorKind::NotFound.into());
        }
        self.filming.push(id.into());
        Ok(part_at(&folder, from))
    }

    /// Tells when the picture of a meeting can be put together: it is over, and nobody writes or needs anything of it.
    fn settled(&self, id: &str) {
        let folder = self.dir.join(id);
        if !self.is_open(id) && !self.filming.iter().any(|other| other == id) && !is_waited_for(&folder) && !parts_in(&folder).is_empty() {
            self.shared.events.emit("settled", &Value::from(id));
        }
    }

    fn people_later(&self, id: &str) -> std::io::Result<()> {
        let folder = self.dir.join(id);
        let (open, later) = (folder.join(Stage::People.mark()), folder.join(PEOPLE_LATER));
        if ![WAV, PACKED].iter().any(|sound| folder.join(sound).exists()) {
            return self.ended(id, Stage::People); // nobody can ever be heard in it
        }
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
            self.take_off(id, PEOPLE_LATER)?;
        }
        let is_open = |stage: Stage| folder.join(stage.mark()).exists();
        if !is_open(stage) {
            return Ok(());
        }
        let last = Stage::ALL.into_iter().all(|other| other == stage || !is_open(other));
        if last && !self.settings.get().keep_recordings {
            {
                let _files = self.shared.files.lock().unwrap_or_else(PoisonError::into_inner);
                for name in [WAV, HALF_PACKED, UNPACKED, PACKED, PEOPLE_LATER] {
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
        // A picture can be left in it.
        remove_empty(&folder);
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
            return remove_pictures(&folder, false);
        }
        // Renamed first. So it is gone in one step, and whoever still packs it cannot put anything into it.
        let going = self.dir.join(format!("{id}{GOING}"));
        // Of a run that was killed.
        remove_ours(&going, &folder)?;
        match fs::rename(&folder, &going) {
            Ok(()) => remove_ours(&going, &folder),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

/// Deletes what the app has made in `going`. What the user has put there is then in `folder`, as it was before. Of a link
/// only the link goes.
fn remove_ours(going: &Path, folder: &Path) -> std::io::Result<()> {
    if is_link(going) {
        return fs::remove_file(going);
    }
    remove_files(going, is_ours)?;
    if going.exists() { fs::rename(going, folder) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Meta;
    use crate::sound_file::HEADER;
    use crate::test_dir::test_dir;

    #[test]
    fn a_sound_is_never_longer_than_its_header_can_say() {
        let dir = test_dir("recordings-long");
        fs::create_dir_all(&dir).unwrap();
        let mut file = File::create(dir.join(WAV)).unwrap();
        let settings = Arc::new(SettingsStore::new(test_dir("recordings-long-settings").join("settings.json"), Meta { version: "0".into(), platform: "darwin".into(), locale: "en".into() }));
        let mut writer = Writer::new(dir, settings, Arc::default(), Arc::new(|_| None));
        let mut bytes = LONGEST - 4;
        assert!(writer.append(&mut file, &mut bytes, &[0; 4]).is_ok());
        assert_eq!(writer.append(&mut file, &mut bytes, &[0; 4]).unwrap_err().to_string(), "A recording can be at most 18 hours long.");
        assert!(LONGEST + HEADER <= u64::from(u32::MAX) && LONGEST == 18 * 3600 * SECOND_BYTES);
        writer.close();
    }
}
