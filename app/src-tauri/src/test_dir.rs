//! Folders for the tests. All of them are in one folder of this test run, which is deleted when the run ends.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

/// The folder of a run: this and the number of its process.
const RUN_FOLDER: &str = "meetingly-tests-";

/// A run that was killed leaves its folder behind. A later run deletes it when it is older than this, so that it
/// never takes the folder of a run that is still going.
const LEFT_BEHIND: Duration = Duration::from_secs(60 * 60);

static RUN: OnceLock<PathBuf> = OnceLock::new();

/// A path that no other test has. Nothing exists there yet: the stores make the folder at their first save.
pub fn test_dir(name: &str) -> PathBuf {
    let run = RUN.get_or_init(|| {
        let temp = std::env::temp_dir();
        delete_runs(&temp, LEFT_BEHIND);
        let run = temp.join(format!("{RUN_FOLDER}{}", std::process::id()));
        std::fs::create_dir_all(&run).unwrap();
        // The test harness has no hook for the end of a run.
        unsafe { atexit(delete_run) };
        run
    });
    run.join(format!("{name}-{}", uuid::Uuid::new_v4().simple()))
}

extern "C" {
    fn atexit(callback: extern "C" fn()) -> std::ffi::c_int;
}

extern "C" fn delete_run() {
    if let Some(run) = RUN.get() {
        let _ = std::fs::remove_dir_all(run);
    }
}

fn delete_runs(temp: &Path, age: Duration) {
    for entry in std::fs::read_dir(temp).into_iter().flatten().flatten() {
        let old = || entry.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e >= age));
        if entry.file_name().to_string_lossy().starts_with(RUN_FOLDER) && old() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[test]
fn only_folders_of_old_runs_are_deleted() {
    let temp = test_dir("temp");
    let (killed, foreign) = (temp.join(format!("{RUN_FOLDER}1")), temp.join("someone-else"));
    for dir in [&killed, &foreign] {
        std::fs::create_dir_all(dir.join("session")).unwrap();
    }
    delete_runs(&temp, LEFT_BEHIND);
    assert!(killed.exists(), "it may belong to a run that is still going");
    delete_runs(&temp, Duration::ZERO);
    assert!(!killed.exists());
    assert!(foreign.join("session").exists(), "the system's temp folder has the files of other programs");
}
