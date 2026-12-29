//! Folders for the tests, which need not remove them: they go when the test process ends. A test
//! could not do it, because its server lets go of its files only after the test's own variables.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::time::Duration;

/// Holds the folders of this process. A run that failed or crashed leaves its folders to look at;
/// a run at least a day later removes them.
static RUN: LazyLock<PathBuf> = LazyLock::new(|| {
    let all = std::env::temp_dir().join("bunshn-tests");
    for run in std::fs::read_dir(&all).into_iter().flatten().flatten() {
        let changed = run.metadata().and_then(|m| m.modified()).ok();
        let age = changed.and_then(|t| t.elapsed().ok());
        if age.is_some_and(|a| a > Duration::from_secs(24 * 60 * 60)) {
            let _ = std::fs::remove_dir_all(run.path());
        }
    }
    atexit(remove);
    all.join(std::process::id().to_string())
});

unsafe extern "C" {
    safe fn atexit(f: extern "C" fn()) -> std::ffi::c_int;
}

extern "C" fn remove() {
    // What the last test started may take a moment to end.
    for _ in 0..30 {
        // One by one: `remove_dir_all` gives up at the first file it cannot delete.
        for dir in std::fs::read_dir(&*RUN).into_iter().flatten().flatten() {
            let _ = std::fs::remove_dir_all(dir.path());
        }
        if std::fs::remove_dir(&*RUN).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A new, empty folder.
pub fn temp_dir(label: &str) -> PathBuf {
    let dir = RUN.join(format!("{label}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The templates of this process, in a name that no earlier one with its number has had.
static OWN: LazyLock<PathBuf> = LazyLock::new(|| temp_dir("template"));

/// The folder `build` fills, built once for the test run, to copy with [`copy_repo`]. Never write
/// into it. nextest has a process for each test, so there the processes of a run share it.
pub fn template(name: &str, build: impl FnOnce(&Path)) -> PathBuf {
    let shared = match std::env::var("NEXTEST_RUN_ID") {
        Ok(run) => RUN.with_file_name(format!("template-{run}")),
        Err(_) => OWN.clone(),
    };
    let made = shared.join(name);
    if made.is_dir() {
        return made;
    }
    let new = temp_dir("template");
    build(&new);
    std::fs::create_dir_all(&shared).unwrap();
    // Another test may have been first. A rename cannot show a folder that is half built.
    match std::fs::rename(&new, &made) {
        Err(_) if !made.is_dir() => new,
        _ => made,
    }
}

/// Copy a folder of a [`template`] into the empty folder `to`.
pub fn copy_repo(from: &Path, to: &Path) {
    copy(from, to);
    if to.join(".git").is_dir() {
        // The index knows the files of the template: without this, git takes a copy as touched.
        let done = Command::new("git")
            .args(["update-index", "-q", "--refresh"])
            .current_dir(to)
            .status();
        assert!(done.unwrap().success());
    }
}

fn copy(from: &Path, to: &Path) {
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            std::fs::create_dir(&to).unwrap();
            copy(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}
