//! Files that hold what the user cannot get back. The good copy is replaced only by a new one that is complete and on
//! the disk, so a full disk, a crash or a power cut leaves the old one. A file that cannot be read is set aside and never
//! written over.

use crate::i18n::t;
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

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

/// Puts this content in the place of the file, in one step. When that fails, the file is as it was.
pub fn replace(file: &Path, content: &[u8], access: Access) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        if access == Access::Private { create_private_dir(dir)? } else { std::fs::create_dir_all(dir)? }
    }
    let mut name = file.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    let tmp = file.with_file_name(name);
    // One that an earlier try left behind keeps its rights.
    let _ = std::fs::remove_file(&tmp);
    let written = write_new(&tmp, content, access).and_then(|_| std::fs::rename(&tmp, file));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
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
fn sync(file: &File) -> std::io::Result<()> {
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
        read_json(&self.file).unwrap_or_else(|e| {
            crate::error!("disk", "{} cannot be read: {e}", self.file.display());
            self.in_the_way = true;
            if let Err(e) = self.clear_the_way() {
                crate::error!("disk", "and it could not be set aside: {e}");
            }
            None
        })
    }

    fn clear_the_way(&mut self) -> std::io::Result<()> {
        if self.in_the_way {
            self.set_aside = Some(set_aside(&self.file)?);
            self.in_the_way = false;
        }
        Ok(())
    }

    /// An error is in words for the user, and `unsaved` has it until a write works.
    pub fn write(&mut self, content: &impl Serialize) -> Result<(), String> {
        let written = self.clear_the_way().and_then(|_| replace(&self.file, &serde_json::to_vec_pretty(content)?, Access::Private));
        self.unsaved = written.as_ref().err().map(why);
        written.map_err(|e| {
            crate::error!("disk", "{} cannot be written: {e}", self.file.display());
            why(&e)
        })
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

/// Why a file could not be written, in words for the user.
pub fn why(e: &std::io::Error) -> String {
    match e.kind() {
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => t("The disk is full."),
        ErrorKind::PermissionDenied => t("The system refused access."),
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

/// Renames a file that cannot be read to "<name>.damaged-<date>", and gives its new place.
pub fn set_aside(file: &Path) -> std::io::Result<PathBuf> {
    let name = format!("{}.damaged-{}", file.file_name().unwrap_or_default().to_string_lossy(), chrono::Local::now().format("%Y-%m-%d-%H%M%S"));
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
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("meetingly-disk-{name}-{}-{}", std::process::id(), crate::chat::new_id()))
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(path).unwrap().permissions()) & 0o777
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
