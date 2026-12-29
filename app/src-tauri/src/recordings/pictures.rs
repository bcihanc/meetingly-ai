//! The picture of a call, beside the sound of its meeting. While the session runs it is written in parts
//! (screen_recorder.rs), and the name of each says where in the meeting it begins, in ms: picture-000012340.mp4.
//! Afterwards meeting.mp4 is made of them and of the sound, with nothing encoded again.
//!
//! That waits until nobody needs the sound any more. Only then is it clear whether it stays, and so whether it may be in
//! the film. The parts go when the film is complete and on the disk. What fails is tried again at the next start, three
//! times in all. Then the parts stay as they are, and the meeting's page says so.
//!
//! The film gets its name in the last step. So a folder that has it needs nothing else, and parts beside it are what a kill
//! or a failed deletion has left. No meeting gets another part after its film: that is made when the session is over, and
//! no session goes on later.

use super::{is_there, new_file, remove, remove_files, Recordings, Shared, Stage, PACKED, VIDEO};
use crate::disk;
use crate::i18n::t;
use futures_util::future::BoxFuture;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};
use std::time::Instant;

const PART: &str = "picture-";
/// The film, until it is complete. Meanwhile film/join.rs and AVFoundation have files beside it, whose names begin like
/// this too.
const JOINING: &str = "meeting.tmp.mp4";
const HALF: &str = "meeting.tmp.";
/// How often it was tried.
const TRIES: &str = "picture.tries";
const MOST_TRIES: u32 = 3;
/// The picture ends while there is still so much room on the disk. The sound goes on for hours in it, and the film needs
/// as much room as the parts. It is also left free when a film is made: another meeting can be going on.
const PICTURE_KEEPS_FREE: u64 = 1024 * 1024 * 1024;

/// Makes a film (the last one) of these parts, each with its place in ms, and of the sound (film/join.rs). False when there
/// is nothing to see in any part, and so no film.
pub(crate) type Join = Arc<dyn Fn(Vec<(u64, PathBuf)>, Option<PathBuf>, PathBuf) -> BoxFuture<'static, Result<bool, String>> + Send + Sync>;

pub(super) fn join_parts() -> Join {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return Arc::new(|parts, sound, out| Box::pin(crate::film::join::join(parts, sound, out)));
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    Arc::new(|_, _, _| Box::pin(async { Err("not possible on this computer".into()) }))
}

/// How the film of a meeting went in this run of the app.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Film {
    /// It is being made. So often it was tried before.
    Joining(u32),
    NoRoom,
    Failed,
}

fn part_name(from: u64) -> String {
    format!("{PART}{from:09}.mp4")
}

/// Where a part goes that begins at this moment of the meeting.
pub(super) fn part_at(folder: &Path, from: u64) -> PathBuf {
    folder.join(part_name(from))
}

/// Where the part with this name begins. None for every other file, also for a copy that the user has made.
fn place_of(name: &str) -> Option<u64> {
    let place = name.strip_prefix(PART)?.strip_suffix(".mp4")?.parse().ok()?;
    (part_name(place) == name).then_some(place)
}

/// Whether this is a name that the app gives to something of the picture.
pub(super) fn is_of_picture(name: &str) -> bool {
    [VIDEO, TRIES].contains(&name) || name.starts_with(HALF) || place_of(name).is_some()
}

/// The parts that are there, each with its place in ms, in order.
pub(super) fn parts_in(folder: &Path) -> Vec<(u64, PathBuf)> {
    let files = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut parts: Vec<_> = files.filter_map(|file| Some((place_of(&file.file_name().to_string_lossy())?, file.path()))).filter(|(_, file)| is_there(file)).collect();
    parts.sort();
    parts
}

/// Deletes everything that belongs to the picture, but the film when it `stays`.
pub(super) fn remove_pictures(folder: &Path, film_stays: bool) -> std::io::Result<()> {
    remove_files(folder, |name| is_of_picture(name) && !(film_stays && name == VIDEO))
}

fn tries(folder: &Path) -> u32 {
    fs::read_to_string(folder.join(TRIES)).ok().and_then(|text| text.trim().parse().ok()).unwrap_or(0)
}

/// On the disk before the try begins: one that ends the whole app must count as well.
fn set_tries(folder: &Path, tries: u32) -> std::io::Result<()> {
    let file = folder.join(TRIES);
    remove(&file)?;
    let mut file = new_file(&file)?;
    file.write_all(tries.to_string().as_bytes())?;
    disk::sync(&file)
}

/// Whether somebody still needs the sound of this meeting.
pub(super) fn is_waited_for(folder: &Path) -> bool {
    Stage::ALL.iter().any(|stage| folder.join(stage.mark()).exists())
}

impl Shared {
    fn film(&self, id: &str, film: Option<Film>) {
        let mut status = self.status.lock().unwrap();
        match film {
            Some(film) => status.films.insert(id.into(), film),
            None => status.films.remove(id),
        };
    }
}

impl Recordings {
    /// Whether a picture may begin, or go on. The sound needs far less room.
    pub fn has_room_for_picture(&self) -> bool {
        (self.room)(&self.dir).is_none_or(|free| free >= PICTURE_KEEPS_FREE)
    }

    /// For the page of a stored meeting whose picture is not put together. None when there is no such picture.
    pub(super) fn about_picture(&self, id: &str, folder: &Path) -> Option<String> {
        if parts_in(folder).is_empty() || is_there(&folder.join(VIDEO)) {
            return None;
        }
        let film = self.shared.status.lock().unwrap().films.get(id).copied();
        Some(match film {
            Some(Film::Joining(_)) => t("The picture is being put together with the sound."),
            _ if tries(folder) >= MOST_TRIES => t("The picture could not be put together. Its parts are kept, and “Show in Finder” leads to them."),
            Some(Film::Failed) => t("The picture could not be put together. Meetingly tries again at its next start."),
            Some(Film::NoRoom) => t("There is not enough free space to put the picture together. Meetingly tries again at its next start."),
            None => t("The picture is put together as soon as the report is done."),
        })
    }

    /// Makes meeting.mp4 of the parts of a meeting that is over, once for each start of the app. Nothing to do is no error,
    /// and neither is a sound that somebody still needs: this is called again then.
    pub async fn join(&self, id: &str) -> Result<(), String> {
        let folder = self.folder(id)?;
        self.closed(id).await?;
        {
            let mut status = self.shared.status.lock().unwrap();
            if status.films.contains_key(id) {
                return Ok(());
            }
            status.films.insert(id.into(), Film::Joining(tries(&folder)));
        }
        let (has_film, was_cleared) = self.clear(&folder);
        if has_film || parts_in(&folder).is_empty() || is_waited_for(&folder) || tries(&folder) >= MOST_TRIES {
            self.shared.film(id, None);
            if was_cleared {
                // A page that is open asks for the size that the recording had.
                self.shared.changed();
            }
            return Ok(());
        }
        self.shared.changed();
        let joined = self.try_join(id, &folder).await;
        let film = joined.as_ref().map_or(Some(Film::Failed), |film| *film);
        if let Err(e) = &joined {
            crate::warn!("recordings", "the picture of a meeting stays in parts: {e}");
        }
        self.shared.film(id, film);
        self.shared.changed();
        joined.map(|_| ())
    }

    /// Deletes what a run that was killed, or a deletion that failed, has left: beside a film everything, else half of one.
    /// Says whether there is a film, because then nothing is to be made of a part that is still there, and whether something
    /// was left.
    fn clear(&self, folder: &Path) -> (bool, bool) {
        let _files = self.shared.files.lock().unwrap_or_else(PoisonError::into_inner);
        let has_film = is_there(&folder.join(VIDEO));
        let is_left = |name: &str| if has_film { is_of_picture(name) && name != VIDEO } else { name.starts_with(HALF) };
        let was_left = fs::read_dir(folder).into_iter().flatten().flatten().any(|file| is_left(&file.file_name().to_string_lossy()));
        if let Err(e) = remove_files(folder, is_left) {
            crate::warn!("recordings", "what is left of a picture could not be deleted: {e}");
        }
        (has_film, was_left)
    }

    /// None when there is nothing left to do.
    async fn try_join(&self, id: &str, folder: &Path) -> Result<Option<Film>, String> {
        let why = |e: std::io::Error| e.to_string();
        let packed = self.pack(id).await;
        let _alone = self.converts.lock().await;
        let (parts, sound) = (parts_in(folder), Some(folder.join(PACKED)).filter(|sound| is_there(sound)));
        let size = |file: &PathBuf| fs::metadata(file).map_or(0, |file| file.len());
        let sound_size = sound.as_ref().map_or(0, size);
        let film_size = parts.iter().map(|(_, part)| size(part)).sum::<u64>() + sound_size;
        // AVFoundation writes the film twice, to have its table at the beginning. And film/join.rs makes a copy of the sound.
        let needs = 2 * film_size + sound_size;
        if (self.room)(&self.dir).is_some_and(|free| free < needs + PICTURE_KEEPS_FREE) {
            crate::warn!("recordings", "the disk has no room to put {} MB of a picture together", film_size / 1_000_000);
            return Ok(Some(Film::NoRoom));
        }
        set_tries(folder, tries(folder) + 1).map_err(why)?;
        packed?;
        let (half, began, count) = (folder.join(JOINING), Instant::now(), parts.len());
        let made = (self.join)(parts, sound, half.clone()).await;

        let _files = self.shared.files.lock().unwrap_or_else(PoisonError::into_inner);
        if parts_in(folder).is_empty() {
            // Deleted meanwhile, so nobody wants the film.
            let _ = remove_pictures(folder, true);
            return Ok(None);
        }
        let has_film = made.inspect_err(|_| drop(fs::remove_file(&half)))?;
        if has_film {
            File::open(&half).and_then(|file| disk::sync(&file)).map_err(why)?;
            fs::rename(&half, folder.join(VIDEO)).map_err(why)?;
            crate::info!("recordings", "{count} parts of a picture, {} MB, put together in {} ms", film_size / 1_000_000, began.elapsed().as_millis());
        } else {
            crate::info!("recordings", "there is nothing to see in {count} parts of a picture");
        }
        // The film is good, whatever happens to the parts now. One that cannot be deleted goes at the next start (`clear`).
        if let Err(e) = remove_pictures(folder, has_film) {
            crate::warn!("recordings", "a part of a picture could not be deleted: {e}");
        }
        Ok(None)
    }

    /// The app quits, so a film that is being made now is not finished. That is no failure.
    pub fn leaving(&self) {
        let films = self.shared.status.lock().unwrap().films.clone();
        for (id, film) in films {
            if let (Film::Joining(before), Ok(folder)) = (film, self.folder(&id)) {
                if tries(&folder) > before {
                    let _ = set_tries(&folder, before);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recordings::tests::{after_a_kill, names, run_joining, sound, Desk};
    use crate::recordings::{Files, What, GOING, PEOPLE_LATER as LATER};
    use crate::session::tests::until;
    use crate::test_dir::test_dir;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
    use std::sync::Mutex;
    use std::time::Duration;
    use tokio::sync::Semaphore;

    /// Puts films together as the test wants it, and remembers of what.
    struct Table {
        asked: Mutex<Vec<(Vec<(u64, String)>, bool)>>,
        fails: Mutex<bool>,
        /// The parts have no picture in them.
        is_empty: Mutex<bool>,
        /// Each film waits for its turn.
        turns: Semaphore,
        free: AtomicU64,
    }

    impl Table {
        fn new() -> Arc<Table> {
            Arc::new(Table { asked: Default::default(), fails: Default::default(), is_empty: Default::default(), turns: Semaphore::new(1000), free: AtomicU64::new(u64::MAX) })
        }
        fn run(self: &Arc<Self>, dir: &Path) -> Desk {
            let (table, disk) = (self.clone(), self.clone());
            let join: Join = Arc::new(move |parts, sound, out| {
                let table = table.clone();
                Box::pin(async move {
                    let read = |file: &PathBuf| fs::read_to_string(file).unwrap();
                    table.asked.lock().unwrap().push((parts.iter().map(|(from, file)| (*from, read(file))).collect(), sound.is_some_and(|file| file.exists())));
                    fs::write(&out, "half a film").unwrap();
                    table.turns.acquire().await.unwrap().forget();
                    // The end of it can come after somebody has deleted everything.
                    let _ = fs::write(&out, "a film");
                    if *table.fails.lock().unwrap() { Err("it cannot be read".into()) } else { Ok(!*table.is_empty.lock().unwrap()) }
                })
            });
            run_joining(dir, Arc::new(move |_| Some(disk.free.load(SeqCst))), join)
        }
        fn asked(&self) -> usize {
            self.asked.lock().unwrap().len()
        }
    }

    /// A session with a sound of two seconds and these parts of a picture, all of them closed.
    async fn session_with(d: &Desk, parts: &[(u64, &str)]) {
        d.session.start().await.unwrap();
        d.session.send_audio(&sound(2));
        d.recordings.written().await;
        for (from, content) in parts {
            fs::write(d.recordings.new_part(&d.newest(), *from).await.unwrap(), content).unwrap();
            d.recordings.part_ended(&d.newest());
        }
    }

    fn folder(d: &Desk, id: &str) -> PathBuf {
        d.recordings.folder(id).unwrap()
    }

    /// Until nothing is put together any more.
    async fn done(d: &Desk, id: &str) {
        d.recordings.written().await;
        let busy = || matches!(d.recordings.shared.status.lock().unwrap().films.get(id), Some(Film::Joining(_)));
        tokio::time::sleep(Duration::from_millis(50)).await;
        until("the end of the film", || !busy()).await;
    }

    fn notice(d: &Desk, id: &str) -> String {
        d.recordings.of(id).unwrap().notice.unwrap_or_default()
    }

    /// A meeting with a picture that is not put together, and the folder of the app as a kill leaves it for the next start.
    async fn killed(name: &str) -> (PathBuf, String) {
        let (dir, table) = (test_dir(name), Table::new());
        let d = table.run(&dir);
        session_with(&d, &TWO).await;
        let id = d.finish().await;
        // Nothing is put together in this run.
        table.free.store(0, SeqCst);
        d.recordings.ended(&id, Stage::People);
        done(&d, &id).await;
        let next = after_a_kill(&dir);
        assert_eq!(names(&next.join("recordings").join(&id)), [ONE, OTHER, PACKED]);
        (next, id)
    }

    const ONE: &str = "picture-000000500.mp4";
    const OTHER: &str = "picture-000001200.mp4";
    const TWO: [(u64, &str); 2] = [(500, "the first"), (1200, "the second")];

    #[tokio::test]
    async fn the_parts_become_a_film_as_soon_as_nobody_needs_the_sound_any_more() {
        let (dir, table) = (test_dir("pictures"), Table::new());
        let d = table.run(&dir);
        session_with(&d, &TWO).await;
        let id = d.finish().await;
        // The report has ended, and people are still told apart. Whether the sound stays is not clear yet.
        done(&d, &id).await;
        let there = d.recordings.of(&id).unwrap();
        assert_eq!((table.asked(), there.video, there.parts), (0, false, true));
        assert_eq!(there.notice.unwrap(), "The picture is put together as soon as the report is done.");
        assert!(there.bytes > (TWO[0].1.len() + TWO[1].1.len()) as u64 + 100_000, "the parts are counted too");

        table.turns.forget_permits(1000);
        d.recordings.ended(&id, Stage::People);
        until("the film", || table.asked() == 1).await;
        assert_eq!(notice(&d, &id), "The picture is being put together with the sound.");
        table.turns.add_permits(1);
        done(&d, &id).await;
        assert_eq!(*table.asked.lock().unwrap(), [(vec![(500, "the first".into()), (1200, "the second".into())], true)]);
        assert_eq!(names(&folder(&d, &id)), [VIDEO, PACKED]);
        let there = d.recordings.of(&id).unwrap();
        assert_eq!((there.sound, there.video, there.parts, there.notice), (true, true, false, None));
        // And once is enough.
        d.recordings.join(&id).await.unwrap();
        assert_eq!(table.asked(), 1);
    }

    /// The model that tells people apart can come days later. The film does not wait for that, and its sound stays for it.
    #[tokio::test]
    async fn the_film_does_not_wait_for_people_who_are_told_apart_later() {
        let (dir, table) = (test_dir("pictures-later"), Table::new());
        let d = table.run(&dir);
        session_with(&d, &TWO).await;
        // The report has ended before, as without a model for it.
        let id = d.finish().await;
        done(&d, &id).await;
        assert_eq!(table.asked(), 0);
        d.recordings.people_later(&id);
        until("the film", || d.recordings.files(&id).video.is_some()).await;
        done(&d, &id).await;
        assert!(table.asked.lock().unwrap()[0].1, "with its sound");
        assert_eq!((names(&folder(&d, &id)), d.recordings.for_later()), (vec![VIDEO.to_string(), LATER.into(), PACKED.into()], vec![id.clone()]));
        // They are found, and everything is as if they had been at once.
        d.recordings.ended(&id, Stage::People);
        done(&d, &id).await;
        assert_eq!((names(&folder(&d, &id)), table.asked()), (vec![VIDEO.to_string(), PACKED.into()], 1));
    }

    /// Whoever deletes a recording deletes its marks too, or its people would be looked for at every start.
    #[tokio::test]
    async fn nothing_of_a_deleted_recording_waits_for_its_people() {
        for picture_first in [false, true] {
            let (dir, table) = (test_dir("pictures-later-deleted"), Table::new());
            let d = table.run(&dir);
            session_with(&d, &TWO).await;
            let id = d.finish().await;
            d.recordings.people_later(&id);
            until("the film", || d.recordings.files(&id).video.is_some()).await;
            done(&d, &id).await;
            if picture_first {
                d.recordings.delete(&id, What::Picture).await.unwrap();
                assert_eq!((names(&folder(&d, &id)), d.recordings.for_later()), (vec![LATER.to_string(), PACKED.into()], vec![id.clone()]), "the sound still waits");
            }
            d.recordings.delete(&id, What::All).await.unwrap();
            assert_eq!((names(&dir.join("recordings")), d.recordings.for_later()), (vec![], vec![]));
        }
    }

    #[tokio::test]
    async fn with_recordings_off_the_picture_stays_and_has_no_sound() {
        let (dir, table) = (test_dir("pictures-silent"), Table::new());
        let d = table.run(&dir);
        session_with(&d, &TWO).await;
        let id = d.finish().await;
        // Switched off after the meeting, while somebody still needed the sound.
        d.set(json!({ "keepRecordings": false }));
        d.recordings.ended(&id, Stage::People);
        until("the film", || d.recordings.files(&id).video.is_some()).await;
        done(&d, &id).await;
        assert!(!table.asked.lock().unwrap()[0].1);
        assert_eq!(names(&folder(&d, &id)), [VIDEO]);
    }

    #[tokio::test]
    async fn nothing_is_made_of_a_part_that_is_still_being_written() {
        let (dir, table) = (test_dir("pictures-writing"), Table::new());
        let d = table.run(&dir);
        session_with(&d, &TWO[..1]).await;
        let last = d.recordings.new_part(&d.newest(), 1200).await.unwrap();
        fs::write(&last, "half of it").unwrap();
        let id = d.finish().await;
        d.recordings.ended(&id, Stage::People);
        done(&d, &id).await;
        assert_eq!(table.asked(), 0);
        fs::write(&last, "all of it").unwrap();
        d.recordings.part_ended(&id);
        until("the film", || d.recordings.files(&id).video.is_some()).await;
        assert_eq!(table.asked.lock().unwrap()[0].0[1].1, "all of it");
    }

    #[tokio::test]
    async fn a_part_belongs_to_the_meeting_that_is_going_on_and_goes_with_it() {
        let (dir, table) = (test_dir("pictures-discard"), Table::new());
        let d = table.run(&dir);
        assert!(d.recordings.new_part("meeting_1_a", 0).await.is_err() && d.recordings.new_part("../x", 0).await.is_err());
        session_with(&d, &TWO).await;
        let id = d.newest();
        d.recordings.new_part(&id, 1900).await.unwrap();
        d.session.cancel();
        d.recordings.part_ended(&id);
        done(&d, &id).await;
        assert_eq!((names(&dir.join("recordings")), table.asked()), (vec![], 0));
        assert!(d.recordings.new_part(&id, 2000).await.is_err());
        // A practice has no sound, and so it can have no picture.
        d.session.start_practice().await.unwrap();
        d.session.send_audio(&sound(1));
        assert!(d.recordings.new_part(&id, 0).await.is_err());
        assert_eq!(names(&dir.join("recordings")), [""; 0]);
    }

    #[tokio::test]
    async fn a_film_that_fails_keeps_its_parts_and_is_tried_at_three_starts() {
        let (mut dir, table) = (test_dir("pictures-failed"), Table::new());
        *table.fails.lock().unwrap() = true;
        let d = table.run(&dir);
        session_with(&d, &TWO).await;
        let id = d.finish().await;
        d.recordings.ended(&id, Stage::People);
        let parts = [ONE, OTHER];
        let mut d = d;
        for tried in 1..=3 {
            until("a try", || table.asked() == tried).await;
            done(&d, &id).await;
            assert_eq!(names(&folder(&d, &id)), [parts[0], parts[1], TRIES, PACKED]);
            let again = "The picture could not be put together. Meetingly tries again at its next start.";
            assert_eq!(notice(&d, &id) == again, tried < 3, "{}", notice(&d, &id));
            // Not over and over again in the same run.
            d.recordings.join(&id).await.unwrap();
            d.recordings.tidy(&d.meetings, &crate::unfinished::Unfinished::new(&dir, Arc::new(|| None))).await;
            assert_eq!(table.asked(), tried);
            dir = after_a_kill(&dir);
            d = table.run(&dir);
            d.begin().await;
        }
        done(&d, &id).await;
        assert_eq!(table.asked(), 3, "the fourth start leaves it alone");
        assert_eq!(notice(&d, &id), "The picture could not be put together. Its parts are kept, and “Show in Finder” leads to them.");
        assert_eq!(d.recordings.files(&id).parts, parts.map(|part| folder(&d, &id).join(part)));
        d.recordings.delete(&id, What::Picture).await.unwrap();
        assert_eq!((names(&folder(&d, &id)), d.recordings.of(&id).unwrap().notice), (vec![PACKED.to_string()], None));
    }

    #[tokio::test]
    async fn the_next_start_makes_the_film_that_a_kill_or_a_quit_prevented() {
        for quits in [false, true] {
            let (dir, table) = (test_dir("pictures-kill"), Table::new());
            let d = table.run(&dir);
            session_with(&d, &TWO).await;
            let id = d.finish().await;
            table.turns.forget_permits(1000);
            d.recordings.ended(&id, Stage::People);
            until("a try", || table.asked() == 1).await;
            if quits {
                d.recordings.leaving();
            }
            let next = after_a_kill(&dir);
            // A crash in the middle of it counts as a failure, so that it cannot come at every start for ever.
            assert_eq!(tries(&next.join("recordings").join(&id)), if quits { 0 } else { 1 });
            table.turns.add_permits(1000);
            let d = table.run(&next);
            d.begin().await;
            done(&d, &id).await;
            assert_eq!(names(&folder(&d, &id)), [VIDEO, PACKED]);
        }
    }

    #[tokio::test]
    async fn without_room_for_a_second_copy_the_parts_stay_and_that_is_no_failure() {
        let (dir, table) = (test_dir("pictures-room"), Table::new());
        let d = table.run(&dir);
        session_with(&d, &TWO).await;
        let id = d.finish().await;
        // The film is written twice, and the sound once more. And a gigabyte must stay, or the picture of a meeting that
        // goes on would end, and soon its sound.
        d.recordings.pack(&id).await.unwrap();
        let size = |name: &str| fs::metadata(folder(&d, &id).join(name)).unwrap().len();
        let needs = 2 * (size(ONE) + size(OTHER) + size(PACKED)) + size(PACKED);
        table.free.store(PICTURE_KEEPS_FREE + needs - 1, SeqCst);
        d.recordings.ended(&id, Stage::People);
        done(&d, &id).await;
        assert_eq!((table.asked(), notice(&d, &id).starts_with("There is not enough free space")), (0, true));
        assert_eq!(tries(&folder(&d, &id)), 0);
        for (free, has_room) in [(PICTURE_KEEPS_FREE - 1, false), (PICTURE_KEEPS_FREE, true)] {
            table.free.store(free, SeqCst);
            assert_eq!(d.recordings.has_room_for_picture(), has_room);
        }
        table.free.store(PICTURE_KEEPS_FREE + needs, SeqCst);
        let d = table.run(&after_a_kill(&dir));
        d.begin().await;
        done(&d, &id).await;
        assert_eq!(names(&folder(&d, &id)), [VIDEO, PACKED]);
    }

    /// The rename is the last step of a good joining. Whatever was left to do after it, the film is the whole one.
    #[tokio::test]
    async fn a_kill_after_any_step_of_the_joining_loses_nothing() {
        let steps: [(&str, &[&str], bool); 9] = [
            ("the try is counted", &[ONE, OTHER, TRIES], true),
            ("half of the film is there", &[ONE, OTHER, TRIES, JOINING], true),
            ("the film is complete, and not yet in its place", &[ONE, OTHER, TRIES, JOINING, "meeting.tmp.sound.mp4", "meeting.tmp.mp4.sb-8bf09a9d-o2JJDu"], true),
            ("the film is in its place", &[ONE, OTHER, TRIES, VIDEO], false),
            ("one part is deleted", &[OTHER, TRIES, VIDEO], false),
            ("the other one is", &[ONE, TRIES, VIDEO], false),
            ("both are", &[TRIES, VIDEO], false),
            ("the count is, and a part is not", &[ONE, VIDEO], false),
            ("all are", &[VIDEO], false),
        ];
        for (step, there, is_joined) in steps {
            for tries_before in [1, MOST_TRIES] {
                let (dir, id) = killed("pictures-step").await;
                let place = dir.join("recordings").join(&id);
                for name in [ONE, OTHER] {
                    fs::remove_file(place.join(name)).unwrap();
                }
                for name in there {
                    let content = match *name {
                        ONE => "the first".into(),
                        OTHER => "the second".into(),
                        TRIES => tries_before.to_string(),
                        _ => "the whole film".into(),
                    };
                    fs::write(place.join(name), content).unwrap();
                }
                let table = Table::new();
                let d = table.run(&dir);
                d.begin().await;
                done(&d, &id).await;
                let is_joined = is_joined && tries_before < MOST_TRIES;
                let both = vec![(500, "the first".to_string()), (1200, "the second".to_string())];
                assert_eq!(*table.asked.lock().unwrap(), if is_joined { vec![(both, true)] } else { vec![] }, "{step}, {tries_before}");
                if there.contains(&VIDEO) || is_joined {
                    assert_eq!(names(&place), [VIDEO, PACKED], "{step}, {tries_before}");
                    assert_eq!(fs::read_to_string(place.join(VIDEO)).unwrap(), if is_joined { "a film" } else { "the whole film" }, "{step}");
                    assert_eq!((d.recordings.of(&id).unwrap().parts, notice(&d, &id)), (false, String::new()), "{step}, {tries_before}");
                } else {
                    // It was the third try. The parts stay, and what it has begun goes.
                    assert_eq!(names(&place), [ONE, OTHER, TRIES, PACKED], "{step}");
                }
                // No part of another film can come beside one that is complete.
                assert!(d.recordings.new_part(&id, 3000).await.is_err());
            }
        }
    }

    /// The address of a recording has its size in it. A page that was opened before the leftovers went would ask for the old
    /// one, and get nothing.
    #[tokio::test]
    async fn a_page_hears_of_leftovers_that_were_deleted() {
        // Beside a film every part is one, and beside the parts only half of a film.
        for (left, tries_before) in [(ONE, 1), (JOINING, MOST_TRIES)] {
            let (dir, id) = killed("pictures-cleared").await;
            let place = dir.join("recordings").join(&id);
            if left == ONE {
                fs::write(place.join(VIDEO), "the whole film").unwrap();
            }
            fs::write(place.join(left), "a leftover").unwrap();
            fs::write(place.join(TRIES), tries_before.to_string()).unwrap();
            let table = Table::new();
            let d = table.run(&dir);
            // What the page of the meeting reads, and that of the settings.
            let read = |recordings: &Recordings, id: &str| (recordings.of(id).unwrap(), recordings.bytes());
            let before = read(&d.recordings, &id);
            let heard = Arc::new(Mutex::new(vec![]));
            let (log, recordings, its) = (heard.clone(), Arc::downgrade(&d.recordings), id.clone());
            d.recordings.events.on("changed", move |_| log.lock().unwrap().push(read(&recordings.upgrade().unwrap(), &its)));
            d.recordings.join(&id).await.unwrap();
            let now = read(&d.recordings, &id);
            assert!(!place.join(left).exists() && now.1 < before.1 && (left != ONE || now.0.bytes < before.0.bytes));
            assert_eq!(*heard.lock().unwrap(), [now], "{left}");
            // And only then: every page would read its recording again.
            d.recordings.join(&id).await.unwrap();
            assert_eq!((heard.lock().unwrap().len(), table.asked()), (1, 0), "{left}");
        }
    }

    #[cfg(target_os = "macos")]
    fn locked(file: &Path, is_locked: bool) {
        let flag = if is_locked { "uchg" } else { "nouchg" };
        assert!(std::process::Command::new("chflags").arg(flag).arg(file).status().unwrap().success());
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_part_that_cannot_be_deleted_does_not_cost_the_film() {
        let (dir, id) = killed("pictures-locked").await;
        let place = dir.join("recordings").join(&id);
        let table = Table::new();
        locked(&place.join(ONE), true);
        for start in 1..=2 {
            let d = table.run(&dir);
            d.begin().await;
            done(&d, &id).await;
            // The other one goes all the same, and nothing is wrong for the user.
            let there = d.recordings.of(&id).unwrap();
            let left = (names(&place), table.asked(), there.video, there.parts, there.notice);
            if left != (vec![VIDEO.to_string(), ONE.into(), PACKED.into()], 1, true, false, None) {
                locked(&place.join(ONE), false);
                panic!("start {start}: {left:?}");
            }
            assert_eq!(fs::read_to_string(place.join(VIDEO)).unwrap(), "a film");
        }
        locked(&place.join(ONE), false);
        let d = table.run(&dir);
        d.begin().await;
        done(&d, &id).await;
        assert_eq!((names(&place), table.asked()), (vec![VIDEO.to_string(), PACKED.into()], 1));
    }

    #[tokio::test]
    async fn parts_with_nothing_in_them_go_and_nobody_is_told_of_them() {
        for keeps in [true, false] {
            let (dir, id) = killed("pictures-empty").await;
            let table = Table::new();
            *table.is_empty.lock().unwrap() = true;
            let d = table.run(&dir);
            if !keeps {
                fs::remove_file(folder(&d, &id).join(PACKED)).unwrap();
            }
            d.begin().await;
            done(&d, &id).await;
            assert_eq!((names(&folder(&d, &id)), table.asked()), (if keeps { vec![PACKED.to_string()] } else { vec![] }, 1));
            assert_eq!((d.recordings.of(&id).map(|it| it.notice), folder(&d, &id).exists()), (keeps.then_some(None), keeps));
        }
    }

    /// "Show in Finder" leads the user into this folder.
    #[tokio::test]
    async fn a_file_that_the_app_has_not_made_is_never_deleted() {
        let theirs = ["my cut.mp4", "notes.txt", "picture-000000500 copy.mp4", "picture-1.mp4", "meeting copy.mp4", "sound.mp3"];
        let (dir, id) = killed("pictures-theirs").await;
        let (all, place) = (dir.join("recordings"), dir.join("recordings").join(&id));
        for name in theirs.into_iter().chain([".DS_Store"]) {
            fs::write(place.join(name), "of the user").unwrap();
        }
        let and = |ours: &[&str]| {
            let mut all: Vec<String> = theirs.iter().chain(ours).map(|name| name.to_string()).collect();
            all.sort();
            all
        };
        let table = Table::new();
        let d = table.run(&dir);
        d.begin().await;
        done(&d, &id).await;
        assert_eq!(table.asked.lock().unwrap()[0].0.len(), 2, "nor is it a part");
        assert_eq!(names(&place), and(&[".DS_Store", VIDEO, PACKED]));
        let ours = [VIDEO, PACKED].map(|name| fs::metadata(place.join(name)).unwrap().len()).iter().sum::<u64>();
        assert_eq!(d.recordings.bytes(), ours, "and it is not counted");
        d.recordings.delete(&id, What::Picture).await.unwrap();
        assert_eq!(names(&place), and(&[".DS_Store", PACKED]));
        for _ in 0..2 {
            d.recordings.delete(&id, What::All).await.unwrap();
            assert_eq!((names(&place), names(&all)), (and(&[".DS_Store"]), vec![id.clone()]));
            d.recordings.delete_all().await.unwrap();
        }
        // And after a kill in the middle of a deletion.
        let going = all.join(format!("{id}{GOING}"));
        fs::rename(&place, &going).unwrap();
        fs::write(going.join(PACKED), "a sound").unwrap();
        let d = table.run(&dir);
        d.begin().await;
        assert_eq!((names(&place), names(&all)), (and(&[".DS_Store"]), vec![id.clone()]));
        assert_eq!((d.recordings.of(&id), d.recordings.bytes()), (None, 0));
        // The note of the Finder alone keeps no folder.
        theirs.iter().for_each(|name| fs::remove_file(place.join(name)).unwrap());
        d.recordings.delete(&id, What::All).await.unwrap();
        assert_eq!(names(&all), [""; 0]);
    }

    #[tokio::test]
    async fn what_is_deleted_while_it_is_put_together_does_not_come_back() {
        for what in [What::Picture, What::All] {
            let (dir, table) = (test_dir("pictures-deleted"), Table::new());
            let d = table.run(&dir);
            session_with(&d, &TWO).await;
            let id = d.finish().await;
            table.turns.forget_permits(1000);
            d.recordings.ended(&id, Stage::People);
            until("a try", || table.asked() == 1).await;
            d.recordings.delete(&id, what).await.unwrap();
            table.turns.add_permits(1);
            done(&d, &id).await;
            let left = d.recordings.files(&id);
            assert_eq!(left, Files { sound: left.sound.clone(), ..Files::default() });
            assert_eq!(names(&dir.join("recordings").join(&id)), if what == What::All { vec![] } else { vec![PACKED.to_string()] });
        }
    }

    /// From the made-up pictures to the film, with nothing made up in between.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[tokio::test]
    async fn a_meeting_with_a_picture_ends_as_a_film() {
        use crate::film::tests::{part, shown};
        let dir = test_dir("pictures-real");
        let d = run_joining(&dir, Arc::new(|_| None), join_parts());
        d.session.start().await.unwrap();
        d.session.send_audio(&sound(10));
        d.recordings.written().await;
        let id = d.newest();
        for (from, pictures, end) in [(0, [(0, 50), (2000, 100)], 3000), (3000, [(4000, 150), (5000, 200)], 5500)] {
            part(&d.recordings.new_part(&id, from).await.unwrap(), &pictures, end, false).await;
            d.recordings.part_ended(&id);
        }
        assert_eq!(d.finish().await, id);
        d.recordings.ended(&id, Stage::People);
        until("the film", || d.recordings.files(&id).video.is_some()).await;
        assert_eq!(shown(&d.recordings.files(&id).video.unwrap(), &[0, 2500, 4000, 7500, 8400]), (10_000, vec![50, 100, 15, 150, 200]));
        assert_eq!(names(&folder(&d, &id)), [VIDEO, PACKED]);
    }
}
