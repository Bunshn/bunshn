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
    let text = fs::read_to_string("usage.json").or_else(|_| {
        // A running Claude's account is known only while a reset is ahead, so the recorded
        // one moves with the clock.
        let ahead = (chrono::Utc::now() + chrono::Duration::days(4)).to_rfc3339();
        fs::read_to_string(recorded).map(|t| t.replace("2026-12-30T20:00:00+00:00", &ahead))
    });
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
        append(log, &format!("not ready {}", std::process::id()));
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

/// `[name VALUE]` in `text`.
#[allow(dead_code)]
pub fn tag(text: &str, name: &str) -> Option<f64> {
    let rest = text.split_once(&format!("[{name} "))?.1;
    rest.split_once(']')?.0.parse().ok()
}

/// `[run FOLDER|COMMAND]` in `text`: a command that asks first, in a folder below the agent's own.
#[allow(dead_code)]
pub fn run_in(text: &str) -> Option<(&str, &str)> {
    let rest = text.split_once("[run ")?.1;
    rest.split_once(']')?.0.split_once('|')
}

/// The goal in a prompt of Bunshn's own loop.
#[allow(dead_code)]
pub fn goal_in(prompt: &str) -> Option<&str> {
    let goal = prompt.split_once("until this is true: ")?.1;
    goal.lines().next()
}

/// A call without tools that is to judge a goal, from the agent's words "round N": the answer and
/// what it cost. `[met N]`, `[never N]`: the verdict from round N on; `[same]`: one reason, again
/// and again; `[mute]`: nothing that is a verdict; `[check USD]`: the cost; `[wait N]`: seconds it takes.
/// `None`: this is no such call.
#[allow(dead_code)]
pub fn judges(log: &str) -> Option<(String, f64)> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let file = args.iter().position(|a| a == "--prompt-file");
    let text = match (args.first().map(String::as_str), file) {
        (_, Some(at)) => fs::read_to_string(&args[at + 1]).unwrap(),
        (Some("run"), _) => std::io::read_to_string(std::io::stdin()).unwrap(),
        _ => return None,
    };
    append(log, &format!("judge: {}", args.join(" ")));
    let within = |tag: &str| {
        let rest = text.split_once(&format!("<{tag}>\n"))?.1;
        Some(rest.split_once(&format!("\n</{tag}>"))?.0)
    };
    let (goal, said) = (within("goal")?, within("last_message")?);
    if let Some(wait) = tag(goal, "wait") {
        std::thread::sleep(std::time::Duration::from_secs_f64(wait));
        append(log, "judge: late");
    }
    let n: f64 = said.rsplit_once("round ")?.1.trim().parse().unwrap();
    let from = |name| tag(goal, name).is_some_and(|at| n >= at);
    let answer = match () {
        _ if goal.contains("[mute]") => "I cannot say.".to_owned(),
        _ if from("met") => format!("MET: round {n} did it"),
        _ if from("never") => "IMPOSSIBLE: pigs cannot fly".to_owned(),
        _ if goal.contains("[same]") => "NOT YET: no luck".to_owned(),
        _ => format!("Well.\nNOT YET: {n} is not enough"),
    };
    Some((answer, tag(goal, "check").unwrap_or(0.0)))
}
