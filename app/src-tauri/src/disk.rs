//! Files that hold what the user cannot get back. The good copy is replaced only by a new one that is complete and on
//! the disk, so a full disk, a crash or a power cut leaves the old one. A file that cannot be read is set aside and never
//! written over.

use crate::i18n::t;
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Who may read a file. It has these rights from its first moment.
#[derive(Clone, Copy, PartialEq)]
pub enum Access {
    /// Only this user: everything in the app's own folder.
    Private,
    /// As the folder has it, such as Documents.
    Shared,
}

/// Creates the folder, which only this user can open.
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// The app's own folder: closed to others, also when it was there before.
pub fn close_dir(dir: &Path) -> std::io::Result<()> {
    create_private_dir(dir)?;
    #[cfg(unix)]
    std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

/// A new copy has the name of its file and this, until it is complete.
const HALF: &str = ".tmp";

/// Removes the new copies that a run of the app left behind when it was killed in the middle of a write. They can hold
/// words of a private meeting, and nobody reads them. `is_ours`: by the name of the file itself.
pub fn remove_half_written(dir: &Path, is_ours: impl Fn(&str) -> bool) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().strip_suffix(HALF).is_some_and(&is_ours) {
            if let Err(e) = std::fs::remove_file(entry.path()) {
                crate::warn!("disk", "a half written file could not be removed: {e}");
            }
        }
    }
}

#[cfg(test)]
thread_local!(static CHANGES_LEFT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) });

/// Comes before each change that this module makes to a file, so that a test can let the app end there.
fn step() {
    #[cfg(test)]
    CHANGES_LEFT.with(|left| match left.get() {
        Some(0) => std::panic::resume_unwind(Box::new(Killed)),
        some => left.set(some.map(|n| n - 1)),
    });
}

#[cfg(test)]
struct Killed;

/// Lets this work make so many changes to files on this thread, and ends it then as a kill does. False when it needed no
/// more of them.
#[cfg(test)]
pub(crate) fn is_killed_after(changes: usize, work: impl FnOnce()) -> bool {
    CHANGES_LEFT.set(Some(changes));
    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
    CHANGES_LEFT.set(None);
    match ended {
        Err(e) if !e.is::<Killed>() => std::panic::resume_unwind(e),
        result => result.is_err(),
    }
}

/// Looks into a folder, and does no more. At the first look into Documents macOS asks the user, and whoever looks waits for the
/// answer. When the folder is not there yet, the one that it will be in is as good.
pub fn look_into(dir: &Path) {
    #[cfg(test)]
    tests::wait_for_the_answer(dir);
    if let (Err(_), Some(parent)) = (std::fs::read_dir(dir), dir.parent()) {
        let _ = std::fs::read_dir(parent);
    }
}

/// Puts this content in the place of the file, in one step. When that fails, the file is as it was.
pub fn replace(file: &Path, content: &[u8], access: Access) -> std::io::Result<()> {
    put(Some(file), file, content, access, || Ok(()))
}

/// The same for a file that was somewhere else until now, or nowhere. It moves in a step of its own, after the new content is
/// on the disk and before that takes its place, so there is never a second one with the same words. Only where it cannot be
/// moved, as from one drive to another, it stays beside the new one. When another file is at the new place, all stays as it
/// is, and the error is `AlreadyExists`. `look` comes last before anything changes, and can still stop it.
pub fn put(before: Option<&Path>, file: &Path, content: &[u8], access: Access, look: impl FnOnce() -> std::io::Result<()>) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        #[cfg(test)]
        tests::wait_for_the_answer(dir);
        if access == Access::Private { create_private_dir(dir)? } else { std::fs::create_dir_all(dir)? }
    }
    let mut name = file.file_name().unwrap_or_default().to_os_string();
    name.push(HALF);
    let tmp = file.with_file_name(name);
    // One that an earlier try left behind keeps its rights.
    let _ = std::fs::remove_file(&tmp);
    step();
    let written = write_new(&tmp, content, access).and_then(|_| {
        look()?;
        // A folder that has the name of the file is not the file.
        let moves = before.filter(|before| *before != file && std::fs::symlink_metadata(before).is_ok_and(|it| it.is_file()));
        let mut is_there = before == Some(file);
        if let Some(before) = moves {
            step();
            is_there = match move_to_free(before, file) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => return Err(e),
                moved => moved.is_ok(),
            };
        }
        step();
        if !is_there {
            return move_to_free(&tmp, file);
        }
        std::fs::rename(&tmp, file).inspect_err(|_| {
            if let Some(before) = moves {
                let _ = move_to_free(file, before);
            }
        })
    });
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// Moves a file to where none is. When there is one, the system itself refuses, so that none is lost that came a moment ago.
/// Only on a drive that cannot do that, as some network drives, a look has to do.
fn move_to_free(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(not(windows))]
    let moved = rustix::fs::renameat_with(rustix::fs::CWD, from, rustix::fs::CWD, to, rustix::fs::RenameFlags::NOREPLACE);
    #[cfg(windows)]
    let moved = {
        use windows::core::HSTRING;
        use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVE_FILE_FLAGS};
        // No flag, so also not the one that lets it take the place of another file, which `std::fs::rename` sets.
        unsafe { MoveFileExW(&HSTRING::from(from), &HSTRING::from(to), MOVE_FILE_FLAGS(0)) }
    };
    moved.or_else(|_| if std::fs::symlink_metadata(to).is_ok() { Err(ErrorKind::AlreadyExists.into()) } else { std::fs::rename(from, to) })
}

fn write_new(file: &Path, content: &[u8], access: Access) -> std::io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if access == Access::Private {
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    }
    #[cfg(not(unix))]
    let _ = access;
    let mut out = options.open(file)?;
    out.write_all(content)?;
    sync(&out)
}

/// Waits until the file is on the disk. Some network drives cannot tell, and that is no error. The tests do not wait: a
/// Mac empties the disk's whole cache for it, and many test runs at once then stand in line for seconds.
pub fn sync(file: &File) -> std::io::Result<()> {
    const ENOTTY: i32 = 25;
    if cfg!(test) {
        return Ok(());
    }
    match file.sync_all() {
        Err(e) if matches!(e.kind(), ErrorKind::Unsupported | ErrorKind::InvalidInput) || e.raw_os_error() == Some(ENOTTY) => Ok(()),
        result => result,
    }
}

/// One JSON file of the app's own folder, and what the disk does not have of it. Its store holds it under a lock.
pub struct JsonFile {
    file: PathBuf,
    /// Why the last write failed: the memory is ahead of the disk.
    unsaved: Option<String>,
    /// The file could not be read and is still in its place, so nothing may be written there.
    in_the_way: bool,
    /// The user has not closed the line about this one, now or in an earlier run.
    set_aside: Option<PathBuf>,
}

impl JsonFile {
    pub fn new(file: PathBuf) -> JsonFile {
        JsonFile { file, unsaved: None, in_the_way: false, set_aside: None }
    }

    /// None when there is no file. One that cannot be read is set aside, and there is none then.
    pub fn read<T: DeserializeOwned>(&mut self) -> Option<T> {
        // An older version may have left it open to others.
        #[cfg(unix)]
        let _ = std::fs::set_permissions(&self.file, std::os::unix::fs::PermissionsExt::from_mode(0o600));
        let content = read_json(&self.file).unwrap_or_else(|e| {
            crate::error!("disk", "{} cannot be read: {e}", self.file.display());
            self.in_the_way = true;
            if let Err(e) = self.clear_the_way() {
                crate::error!("disk", "and it could not be set aside: {e}");
            }
            None
        });
        if let (None, Some(dir), Some(name)) = (&self.set_aside, self.file.parent(), self.file.file_name()) {
            self.set_aside = damaged(dir, &name.to_string_lossy());
        }
        content
    }

    fn clear_the_way(&mut self) -> std::io::Result<()> {
        if self.in_the_way {
            match set_aside(&self.file) {
                Ok(aside) => self.set_aside = Some(aside),
                // Somebody has taken it away by hand.
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            self.in_the_way = false;
        }
        Ok(())
    }

    /// An error is in words for the user, and `unsaved` has it until a write works.
    pub fn write(&mut self, content: &impl Serialize) -> Result<(), String> {
        let written = self.clear_the_way().and_then(|_| replace(&self.file, &serde_json::to_vec(content)?, Access::Private));
        self.unsaved = written.as_ref().err().map(why);
        written.map_err(|e| {
            crate::error!("disk", "{} cannot be written: {e}", self.file.display());
            why(&e)
        })
    }

    /// Everything of it that is not the file itself: a new copy that a kill has left behind, and the damaged ones that were
    /// set aside.
    pub fn delete_copies(&mut self) -> std::io::Result<()> {
        let (Some(dir), Some(name)) = (self.file.parent(), self.file.file_name()) else { return Ok(()) };
        let name = name.to_string_lossy();
        self.set_aside = None;
        copies_set_aside(dir, &name).iter().chain([&dir.join(format!("{name}{HALF}"))]).try_for_each(|copy| gone(copy))
    }

    /// The file and every copy of it.
    pub fn delete(&mut self) -> std::io::Result<()> {
        gone(&self.file)?;
        (self.in_the_way, self.unsaved) = (false, None);
        self.delete_copies()
    }

    /// Why the disk does not have the newest state. None when it has.
    pub fn unsaved(&self) -> Option<String> {
        self.unsaved.clone()
    }

    /// Where the file went when it could not be read, for the one time that the user is told.
    pub fn take_set_aside(&mut self) -> Option<PathBuf> {
        self.set_aside.take()
    }
}

/// Deletes a file. One that is not there is no error.
pub fn gone(file: &Path) -> std::io::Result<()> {
    step();
    std::fs::remove_file(file).or_else(|e| if e.kind() == ErrorKind::NotFound { Ok(()) } else { Err(e) })
}

/// The answer of `why` for a full disk.
pub fn full() -> String {
    t("The disk is full.")
}

/// Why a file could not be written, in words for the user.
pub fn why(e: &std::io::Error) -> String {
    match e.kind() {
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => full(),
        ErrorKind::PermissionDenied => t("The system refused access."),
        ErrorKind::AlreadyExists => t("Another file has this name."),
        _ => e.to_string(),
    }
}

/// Where JSON is broken, for the log. The error's own words can quote what somebody said.
pub fn broken(e: &serde_json::Error) -> String {
    format!("{:?} error, line {} column {}", e.classify(), e.line(), e.column())
}

/// The JSON of a file. None when there is no file, and an error for the log when there is one that cannot be read.
pub fn read_json<T: DeserializeOwned>(file: &Path) -> Result<Option<T>, String> {
    match std::fs::read(file) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| broken(&e)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

const DAMAGED: &str = ".damaged-";
/// The names of the damaged files that the user knows of.
const SEEN: &str = "damaged-seen.json";

/// The names of all files that were set aside in this folder.
fn all_damaged(dir: &Path) -> Vec<String> {
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    files.map(|entry| entry.file_name().to_string_lossy().into_owned()).filter(|name| name.contains(DAMAGED)).collect()
}

/// The newest file with such a name that was set aside here, until the user has closed the line about it.
pub fn damaged(dir: &Path, begins: &str) -> Option<PathBuf> {
    let seen: Vec<String> = read_json(&dir.join(SEEN)).ok().flatten().unwrap_or_default();
    let unseen = all_damaged(dir).into_iter().filter(|name| name.starts_with(begins) && !seen.contains(name));
    unseen.max_by_key(|name| name.split(DAMAGED).last().map(String::from)).map(|name| dir.join(name))
}

/// The files of this name that were set aside here, also when the user has closed the line about them.
pub fn copies_set_aside(dir: &Path, name: &str) -> Vec<PathBuf> {
    let begins = format!("{name}{DAMAGED}");
    all_damaged(dir).into_iter().filter(|aside| aside.starts_with(&begins)).map(|aside| dir.join(aside)).collect()
}

/// The lines about files that were set aside at this start. Each one is true for as long as its file is there.
#[derive(Default)]
pub struct Told(Mutex<Vec<(PathBuf, String)>>);

impl Told {
    pub fn set(&self, files: Vec<(PathBuf, String)>) {
        *self.0.lock().unwrap() = files;
    }

    /// What the user still has to know.
    pub fn line(&self) -> Option<String> {
        let mut files = self.0.lock().unwrap();
        files.retain(|(file, _)| file.exists());
        (!files.is_empty()).then(|| files.iter().map(|(_, line)| line.as_str()).collect::<Vec<_>>().join(" "))
    }
}

/// The user has closed the line about them.
pub fn damaged_seen(dir: &Path) -> std::io::Result<()> {
    replace(&dir.join(SEEN), &serde_json::to_vec(&all_damaged(dir))?, Access::Private)
}

/// Renames a file that cannot be read to "<name>.damaged-<date>", and gives its new place.
pub fn set_aside(file: &Path) -> std::io::Result<PathBuf> {
    let name = format!("{}{DAMAGED}{}", file.file_name().unwrap_or_default().to_string_lossy(), chrono::Local::now().format("%Y-%m-%d-%H%M%S"));
    let mut aside = file.with_file_name(&name);
    let mut n = 2;
    while aside.exists() {
        aside = file.with_file_name(format!("{name}-{n}"));
        n += 1;
    }
    std::fs::rename(file, &aside)?;
    Ok(aside)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    static HELD: Mutex<Vec<(PathBuf, usize)>> = Mutex::new(vec![]);

    /// Whoever looks into this folder, or writes there, waits until this is dropped, as macOS has them wait for the user.
    pub(crate) struct Question(PathBuf);

    impl Question {
        pub(crate) fn about(dir: &Path) -> Question {
            HELD.lock().unwrap().push((dir.into(), 0));
            Question(dir.into())
        }

        /// How many wait for the answer.
        pub(crate) fn waiting(&self) -> usize {
            HELD.lock().unwrap().iter().find(|(dir, _)| *dir == self.0).unwrap().1
        }
    }

    impl Drop for Question {
        fn drop(&mut self) {
            HELD.lock().unwrap().retain(|(dir, _)| *dir != self.0);
        }
    }

    pub(super) fn wait_for_the_answer(dir: &Path) {
        let mut waits = false;
        loop {
            match HELD.lock().unwrap().iter_mut().find(|(held, _)| held == dir) {
                None => return,
                Some(held) if !waits => {
                    held.1 += 1;
                    waits = true;
                }
                Some(_) => {}
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn folder(name: &str) -> PathBuf {
        crate::test_dir::test_dir(&format!("disk-{name}"))
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(path).unwrap().permissions()) & 0o777
    }

    #[test]
    fn a_file_never_moves_onto_one_that_is_there() {
        let dir = folder("onto");
        let (ours, theirs) = (dir.join("ours"), dir.join("theirs"));
        replace(&ours, b"old", Access::Shared).unwrap();
        replace(&theirs, b"theirs", Access::Shared).unwrap();
        let read = |file: &Path| String::from_utf8(std::fs::read(file).unwrap()).unwrap();
        let both_are_there = || {
            assert_eq!((read(&ours), read(&theirs)), ("old".into(), "theirs".into()));
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "nothing is left beside them");
        };
        // One that has a place already, one whose place is empty now, and a new one.
        for before in [Some(&*ours), Some(&*dir.join("nowhere")), None] {
            let refused = put(before, &theirs, b"new", Access::Shared, || Ok(())).unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::AlreadyExists);
            both_are_there();
        }
        assert_eq!(why(&ErrorKind::AlreadyExists.into()), "Another file has this name.");
        let free = dir.join("free");
        move_to_free(&ours, &free).unwrap();
        assert_eq!((read(&free), ours.exists()), ("old".into(), false));

        // The last look comes when the new content is complete, and before anything else has changed.
        let look = || {
            assert_eq!((read(&dir.join("ours.tmp")), read(&free), ours.exists()), ("new".into(), "old".into(), false));
            Err(ErrorKind::NotFound.into())
        };
        assert!(put(Some(&free), &ours, b"new", Access::Shared, look).is_err());
        assert_eq!((read(&free), std::fs::read_dir(&dir).unwrap().count()), ("old".into(), 2));
        put(Some(&free), &ours, b"new", Access::Shared, || Ok(())).unwrap();
        assert_eq!((read(&ours), free.exists()), ("new".into(), false));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_write_that_fails_leaves_the_good_copy() {
        let dir = folder("fails");
        let file = dir.join("a.json");
        replace(&file, b"good", Access::Private).unwrap();
        // The new copy cannot be made, as on a full disk: a folder is in its way.
        std::fs::create_dir_all(dir.join("a.json.tmp/x")).unwrap();
        assert!(replace(&file, b"new", Access::Private).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"good");
        std::fs::remove_dir_all(dir.join("a.json.tmp")).unwrap();
        replace(&file, b"new", Access::Private).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing is left beside it");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn what_the_app_keeps_is_closed_to_others_from_the_start() {
        let dir = folder("mode").join("data");
        // Left behind by an earlier version, open to everybody.
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        std::fs::write(dir.join("a.json.tmp"), "half").unwrap();
        close_dir(&dir).unwrap();
        replace(&dir.join("a.json"), b"{}", Access::Private).unwrap();
        replace(&dir.join("new/b.json"), b"{}", Access::Private).unwrap();
        assert_eq!([mode(&dir), mode(&dir.join("a.json")), mode(&dir.join("new")), mode(&dir.join("new/b.json"))], [0o700, 0o600, 0o700, 0o600]);
        std::fs::write(dir.join("old.json"), "[]").unwrap();
        assert_eq!(JsonFile::new(dir.join("old.json")).read::<Vec<u8>>(), Some(vec![]));
        assert_eq!(mode(&dir.join("old.json")), 0o600);
        // A file in Documents has the rights that the folder's other files have.
        let (ours, theirs) = (dir.join("ours.txt"), dir.join("theirs.txt"));
        std::fs::write(&theirs, "").unwrap();
        replace(&ours, b"", Access::Shared).unwrap();
        assert_eq!(mode(&ours), mode(&theirs));
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn nothing_is_written_over_a_damaged_file_that_cannot_be_moved() {
        let dir = folder("stuck");
        // Its name is so long that there is no room for the date, and any other write works.
        let path = dir.join(format!("{}.json", "a".repeat(236)));
        replace(&path, b"[1,2", Access::Private).unwrap();
        let mut file = JsonFile::new(path.clone());
        assert_eq!(file.read::<Vec<u8>>(), None);
        assert!(file.write(&[3]).is_err() && file.unsaved().is_some());
        assert_eq!(std::fs::read(&path).unwrap(), b"[1,2");
        // Taken away by hand, it is in nobody's way.
        std::fs::remove_file(&path).unwrap();
        file.write(&[3]).unwrap();
        assert_eq!((read_json(&path), file.unsaved()), (Ok(Some(vec![3])), None));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_file_is_deleted_with_every_copy_of_it_and_nothing_else() {
        let dir = folder("delete");
        let path = dir.join("a.json");
        let names = || {
            let mut names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        };
        // Damaged at an earlier start, killed in the middle of a write, and two files that only look alike.
        replace(&path, b"[1,2", Access::Private).unwrap();
        let mut file = JsonFile::new(path.clone());
        assert_eq!(file.read::<Vec<u8>>(), None);
        file.write(&[3]).unwrap();
        for name in ["a.json.tmp", "b.json", "xa.json.damaged-2026-12-28-101500"] {
            std::fs::write(dir.join(name), "[]").unwrap();
        }
        assert_eq!(names().len(), 5);
        file.delete_copies().unwrap();
        assert_eq!((names(), file.take_set_aside()), (vec!["a.json".to_string(), "b.json".into(), "xa.json.damaged-2026-12-28-101500".into()], None));
        for _ in 0..2 {
            file.delete().unwrap();
            assert_eq!(names(), ["b.json", "xa.json.damaged-2026-12-28-101500"]);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_line_about_a_damaged_file_goes_with_the_file() {
        let dir = folder("told");
        std::fs::create_dir_all(&dir).unwrap();
        let files: Vec<_> = ["a", "b"].map(|name| (dir.join(name), format!("{name} is kept."))).into();
        files.iter().for_each(|(file, _)| std::fs::write(file, "x").unwrap());
        let told = Told::default();
        assert_eq!(told.line(), None);
        told.set(files);
        assert_eq!(told.line().as_deref(), Some("a is kept. b is kept."));
        std::fs::remove_file(dir.join("a")).unwrap();
        assert_eq!(told.line().as_deref(), Some("b is kept."));
        std::fs::remove_file(dir.join("b")).unwrap();
        assert_eq!(told.line(), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_damaged_file_is_told_at_every_start_until_the_user_has_seen_it() {
        let dir = folder("seen");
        let path = dir.join("a.json");
        let start = || {
            let mut file = JsonFile::new(path.clone());
            file.read::<Vec<u8>>();
            file.take_set_aside()
        };
        replace(&path, b"[1", Access::Private).unwrap();
        let aside = start().unwrap();
        replace(&path, b"[2]", Access::Private).unwrap();
        assert_eq!(start().as_ref(), Some(&aside), "the user has quit before reading it");
        assert_eq!(damaged(&dir, "b.json"), None);
        damaged_seen(&dir).unwrap();
        assert_eq!(start(), None);
        replace(&path, b"[3", Access::Private).unwrap();
        assert!(start().is_some_and(|new| new != aside), "that is another one");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_damaged_file_is_told_from_a_missing_one_and_set_aside_under_a_name_of_its_own() {
        let dir = folder("aside");
        let file = dir.join("a.json");
        assert_eq!(read_json::<Vec<u8>>(&file), Ok(None));
        let mut kept = vec![];
        for damaged in [&b"[1,2"[..], b"[1,\xff]", b""] {
            replace(&file, damaged, Access::Private).unwrap();
            assert!(read_json::<Vec<u8>>(&file).is_err());
            let aside = set_aside(&file).unwrap();
            assert!(aside.file_name().unwrap().to_string_lossy().starts_with("a.json.damaged-20"), "{}", aside.display());
            assert_eq!((std::fs::read(&aside).unwrap().as_slice(), file.exists()), (damaged, false));
            kept.push(aside);
        }
        // A record of the wrong kind: serde would name the value.
        replace(&file, br#"[{"text":"the salary is confidential","speaker":"Ann"}]"#, Access::Private).unwrap();
        let why = read_json::<Vec<crate::meetings::Segment>>(&file).unwrap_err();
        assert!(why.starts_with("Data error, line 1 column ") && !why.contains("Ann"), "{why}");
        kept.dedup();
        assert_eq!(kept.len(), 3, "also three in one second");
        replace(&file, b"[1,2]", Access::Private).unwrap();
        assert_eq!(read_json(&file), Ok(Some(vec![1, 2])));
        let _ = std::fs::remove_dir_all(dir);
    }
}
