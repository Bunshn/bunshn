//! Helpers shared by the fake harness binaries, each of which includes this file with
//! `#[path = "common.rs"] mod common;`.

use std::{
    fs::{self, OpenOptions},
    io::{BufRead, Write},
    path::{Path, PathBuf},
};

use serde_json::Value;

/// The lines of `tests/fixtures/<agent>/<name>.ndjson`.
pub fn fixture(agent: &str, name: &str) -> Vec<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(agent)
        .join(format!("{name}.ndjson"));
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Append `line` to the log file at `path`.
pub fn append(path: impl AsRef<Path>, line: &str) {
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    writeln!(f, "{line}").unwrap();
}

/// What a fake says of its plan's limits: `usage.json` where it runs, else the recorded answer.
/// `None`: the test wants it to refuse.
#[allow(dead_code)]
pub fn usage(agent: &str, name: &str) -> Option<Value> {
    append("fake-usage.log", "asked");
    let recorded = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(agent)
        .join(name);
    let text = fs::read_to_string("usage.json").or_else(|_| fs::read_to_string(recorded));
    serde_json::from_str(&text.unwrap()).ok()
}

/// Whether the test wants an agent that never gets ready.
pub fn hangs() -> bool {
    Path::new("hang-start").exists()
}

/// Whether the test wants an agent that no longer has any session, in the folder `cwd`.
#[allow(dead_code)]
pub fn forgets(cwd: &str) -> bool {
    Path::new(cwd).join("fake-forget").exists()
}

/// A file that a fake keeps for all worktrees of the repository it runs in, as the real ones do in
/// the user's home.
#[allow(dead_code)]
pub fn shared(name: &str) -> PathBuf {
    let main = fs::read_to_string(".git").ok().and_then(|link| {
        let dir = PathBuf::from(link.strip_prefix("gitdir: ")?.trim());
        Some(dir.ancestors().nth(3)?.to_owned())
    });
    main.unwrap_or_default().join(name)
}

/// The folder of session `id` in the `shared` file at `path`: the latest `id<tab>folder` line.
#[allow(dead_code)]
pub fn session_dir(path: &Path, id: &str) -> Option<String> {
    let known = fs::read_to_string(path).unwrap_or_default();
    let of = |l: &str| l.split_once('\t').filter(|l| l.0 == id).map(|l| l.1.into());
    known.lines().rev().find_map(of)
}

/// Stay for ever, and say so in the log for as long as this process lives.
pub fn hang(log: &str) -> ! {
    loop {
        append(log, "not ready");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Write one JSON line to stdout.
pub fn send(v: &Value) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{v}").unwrap();
    out.flush().unwrap();
}

/// The next JSON line from `stdin`, skipping lines that do not parse; `None` on EOF.
pub fn next_msg(stdin: &mut impl BufRead) -> Option<Value> {
    let mut line = String::new();
    loop {
        line.clear();
        if stdin.read_line(&mut line).ok()? == 0 {
            return None;
        }
        if let Ok(v) = serde_json::from_str::<Value>(&line) {
            return Some(v);
        }
    }
}
