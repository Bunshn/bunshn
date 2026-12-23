//! Fake `claude` CLI for the integration tests.
//!
//! Replays the transcripts in `tests/fixtures/claude` over the stream-json protocol, picking
//! the scenario from a tag in the user's prompt: `[text]`, `[tool]`, `[todo]`, `[allow]`, `[deny]`,
//! `[question]`, `[slow]`, `[hang]` (ignores the interrupt), `[resume]`, `[crash]`,
//! `[crash-after-approval]` (fails the turn once the approval is answered), `[timer]` (sets itself
//! one for in an hour) or `[timer off]`. `[fs write a.txt=hi; rm b; mv a b; bin c]` also changes files
//! in the working directory first. Everything it receives that matters (argv, control
//! messages) is appended to `fake-claude.log` in its working directory (or `$FAKE_CLAUDE_LOG`).
//! With a `fake-claude-forget` file in the working directory, `--resume` fails as for a
//! session Claude no longer has (as an error result line instead when the file holds
//! `result`). Started without a session (a probe) it answers `initialize`
//! control requests from `initialize.ndjson` and nothing else.

use std::{
    fs,
    io::{BufRead, Write},
};

use serde_json::Value;

#[allow(dead_code)]
#[path = "common.rs"]
mod common;

fn fixture(name: &str) -> Vec<String> {
    common::fixture("claude", name)
}

fn log(line: &str) {
    common::append(
        std::env::var_os("FAKE_CLAUDE_LOG").unwrap_or_else(|| "fake-claude.log".into()),
        line,
    );
}

struct Fake {
    session_id: String,
    stdin: std::io::StdinLock<'static>,
}

impl Fake {
    fn emit(&self, lines: &[String]) {
        let recorded = lines.iter().find_map(|l| {
            serde_json::from_str::<Value>(l).ok()?["session_id"]
                .as_str()
                .map(str::to_owned)
        });
        let mut out = std::io::stdout().lock();
        for l in lines {
            let l = match &recorded {
                Some(r) => l.replace(r, &self.session_id),
                None => l.clone(),
            };
            writeln!(out, "{l}").unwrap();
        }
        out.flush().unwrap();
    }

    /// Read stdin until a message of `kind` arrives; `None` on EOF.
    fn wait_for(&mut self, kind: &str) -> Option<Value> {
        let mut line = String::new();
        loop {
            line.clear();
            if self.stdin.read_line(&mut line).ok()? == 0 {
                return None;
            }
            if let Ok(v) = serde_json::from_str::<Value>(&line)
                && v["type"] == kind
            {
                log(&format!("{kind}: {}", line.trim()));
                return Some(v);
            }
        }
    }

    fn approval(&mut self, name: &str) {
        let lines = fixture(name);
        let at = lines
            .iter()
            .position(|l| l.contains("\"control_request\""))
            .unwrap();
        self.emit(&lines[..=at]);
        if self.wait_for("control_response").is_none() {
            return;
        }
        self.emit(&lines[at + 1..]);
    }

    fn slow(&mut self) {
        let lines = fixture("interrupt");
        let at = lines
            .iter()
            .position(|l| l.contains("\"control_response\""))
            .unwrap();
        self.emit(&lines[..at]);
        let Some(req) = self.wait_for("control_request") else {
            return;
        };
        let id = req["request_id"].as_str().unwrap();
        let rest: Vec<String> = lines[at..].iter().map(|l| l.replace("int-1", id)).collect();
        self.emit(&rest);
    }

    fn timer(&mut self) {
        let lines = fixture("timer");
        let at = lines.iter().position(|l| l.contains("\"result\"")).unwrap();
        let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis();
        let later = (now + 3_600_000).to_string();
        let lines = lines[..=at]
            .iter()
            .map(|l| l.replace("1798016520000", &later));
        self.emit(&lines.collect::<Vec<_>>());
    }

    /// Stream like `[slow]`, then ignore the interrupt until killed.
    fn hang(&mut self) {
        let lines = fixture("interrupt");
        let at = lines
            .iter()
            .position(|l| l.contains("\"control_response\""))
            .unwrap();
        self.emit(&lines[..at]);
        while self.wait_for("control_request").is_some() {}
    }
}

/// Apply `[fs op; op]` from the prompt to the working directory: `write P=TEXT`, `rm P`,
/// `mv A B` or `bin P`, so tests can have a turn change files.
fn apply_fs_ops(text: &str) {
    let Some(start) = text.find("[fs ") else {
        return;
    };
    let body = &text[start + 4..];
    let body = &body[..body.find(']').unwrap_or(body.len())];
    for op in body.split(';').map(str::trim) {
        let (cmd, arg) = op.split_once(' ').unwrap_or((op, ""));
        match cmd {
            "write" => {
                let (p, t) = arg.split_once('=').unwrap_or((arg, ""));
                if let Some(dir) = std::path::Path::new(p).parent() {
                    fs::create_dir_all(dir).unwrap();
                }
                fs::write(
                    p,
                    format!(
                        "{t}
"
                    ),
                )
                .unwrap();
            }
            "rm" => fs::remove_file(arg).unwrap(),
            "mv" => {
                let (a, b) = arg.split_once(' ').unwrap();
                fs::rename(a, b).unwrap();
            }
            "bin" => fs::write(arg, [0u8, 159, 146, 150, 0, 7]).unwrap(),
            other => panic!("unknown fs op {other}"),
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    log(&format!("args: {}", args.join(" ")));
    let session = args
        .windows(2)
        .find(|w| w[0] == "--resume" || w[0] == "--session-id")
        .map(|w| w[1].clone());
    let Some(session_id) = session else {
        let mut fake = Fake {
            session_id: String::new(),
            stdin: Box::leak(Box::new(std::io::stdin())).lock(),
        };
        while let Some(req) = fake.wait_for("control_request") {
            if req["request"]["subtype"] == "initialize" {
                let id = req["request_id"].as_str().unwrap_or_default();
                let lines: Vec<String> = fixture("initialize")
                    .iter()
                    .map(|l| {
                        l.replace(
                            "\"request_id\":\"init\"",
                            &format!("\"request_id\":\"{id}\""),
                        )
                    })
                    .collect();
                fake.emit(&lines);
            }
        }
        return;
    };
    let forget = args
        .iter()
        .any(|a| a == "--resume")
        .then(|| fs::read_to_string("fake-claude-forget").ok())
        .flatten();
    if forget.as_deref().is_some_and(|f| f != "result") {
        eprintln!("No conversation found with session ID: {session_id}");
        std::process::exit(1);
    }
    let mut fake = Fake {
        session_id,
        stdin: Box::leak(Box::new(std::io::stdin())).lock(),
    };
    if forget.is_some() {
        // The same, reported as an error result; the process then waits for more input.
        if fake.wait_for("user").is_some() {
            let id = &fake.session_id;
            println!(
                "{}",
                serde_json::json!({"type": "result", "subtype": "error_during_execution",
                    "is_error": true, "session_id": id,
                    "errors": [format!("No conversation found with session ID: {id}")]})
            );
        }
        while fake.wait_for("user").is_some() {}
        return;
    }
    while let Some(msg) = fake.wait_for("user") {
        let text = msg["message"]["content"].as_str().unwrap_or_default();
        apply_fs_ops(text);
        match text {
            t if t.contains("[crash]") => {
                eprintln!("boom");
                std::process::exit(1);
            }
            t if t.contains("[crash-after-approval]") => {
                let lines = fixture("approval_allow");
                let at = lines
                    .iter()
                    .position(|l| l.contains("\"control_request\""))
                    .unwrap();
                fake.emit(&lines[..=at]);
                fake.wait_for("control_response");
                eprintln!("boom");
                std::process::exit(1);
            }
            t if t.contains("[tool]") => fake.emit(&fixture("tool_turn")),
            t if t.contains("[todo]") => fake.emit(&fixture("todo_turn")),
            t if t.contains("[allow]") => fake.approval("approval_allow"),
            t if t.contains("[question]") => fake.approval("question"),
            t if t.contains("[deny]") => fake.approval("approval_deny"),
            t if t.contains("[slow]") => fake.slow(),
            t if t.contains("[hang]") => fake.hang(),
            t if t.contains("[resume]") => fake.emit(&fixture("resume_turn")),
            t if t.contains("[timer]") => fake.timer(),
            t if t.contains("[timer off]") => {
                let mut lines = fixture("text_turn");
                let off = r#"{"type":"user","message":{"role":"user","content":[]},"tool_use_result":{"id":"5d794c23"}}"#;
                lines.insert(1, off.into());
                fake.emit(&lines);
            }
            _ => fake.emit(&fixture("text_turn")),
        }
    }
}
