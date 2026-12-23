//! Folders for the tests, which need not remove them: they go when the test process ends. A test
//! could not do it, because its server lets go of its files only after the test's own variables.

use std::path::PathBuf;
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
