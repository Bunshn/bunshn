//! Fake `codex app-server` for the integration tests.
//!
//! Replays the transcripts in `tests/fixtures/codex`, picking the scenario from a tag in the
//! prompt: `[allow]`, `[deny]`, `[edit_deny]`, `[cancel]`, `[fail]` or `[crash]`; anything else
//! is a plain text turn. In a transcript, `< ` lines are sent to the client and `> ` lines are
//! points where the real exchange waited for the client (an approval answer or
//! `turn/interrupt`). One process serves every thread, like the real app-server, so what the
//! client sends is appended to `fake-codex.log` in the working directory of the thread it
//! concerns.

use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::{BufRead, Write},
    path::PathBuf,
};

use serde_json::{Value, json};

fn fixture(name: &str) -> Vec<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/codex")
        .join(format!("{name}.ndjson"));
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .lines()
        .map(str::to_owned)
        .collect()
}

fn log(cwd: &str, line: &str) {
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(PathBuf::from(cwd).join("fake-codex.log"))
        .unwrap();
    writeln!(f, "{line}").unwrap();
}

struct Fake {
    stdin: std::io::StdinLock<'static>,
    /// Codex thread id -> cwd.
    threads: HashMap<String, String>,
    next: u32,
}

impl Fake {
    fn send(&self, v: &Value) {
        let mut out = std::io::stdout().lock();
        writeln!(out, "{v}").unwrap();
        out.flush().unwrap();
    }

    fn reply(&self, id: &Value, result: Value) {
        self.send(&json!({"id": id, "result": result}));
    }

    fn next_msg(&mut self) -> Option<Value> {
        let mut line = String::new();
        loop {
            line.clear();
            if self.stdin.read_line(&mut line).ok()? == 0 {
                return None;
            }
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                return Some(v);
            }
        }
    }

    fn play(&mut self, name: &str, thread: &str, turn: &str, cwd: &str) {
        for line in fixture(name) {
            let (dir, body) = line.split_at(2);
            if dir == "> " {
                let Some(m) = self.next_msg() else { return };
                log(cwd, &format!("client: {m}"));
                if m["method"].is_string() && !m["id"].is_null() {
                    self.reply(&m["id"], json!({}));
                }
                continue;
            }
            let v: Value = serde_json::from_str(
                &body
                    .replace("THREAD_FIXTURE", thread)
                    .replace("TURN_FIXTURE", turn),
            )
            .unwrap();
            self.send(&v);
        }
    }

    fn open(&mut self, id: &Value, thread: String, p: &Value) {
        let cwd = p["cwd"].as_str().unwrap_or(".").to_owned();
        self.threads.insert(thread.clone(), cwd);
        self.reply(id, json!({"thread": {"id": thread}, "model": p["model"]}));
    }
}

fn main() {
    let handshake: Value = serde_json::from_str(
        &fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/codex/handshake.json"),
        )
        .expect("handshake.json"),
    )
    .unwrap();
    let mut fake = Fake {
        stdin: Box::leak(Box::new(std::io::stdin())).lock(),
        threads: HashMap::new(),
        next: 0,
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let pid = std::process::id();
    while let Some(m) = fake.next_msg() {
        let method = m["method"].as_str().unwrap_or_default().to_owned();
        let id = m["id"].clone();
        let p = &m["params"];
        match method.as_str() {
            "initialize" => fake.reply(&id, handshake["initialize"].clone()),
            "model/list" => fake.reply(&id, handshake["model_list"].clone()),
            "thread/start" => {
                fake.next += 1;
                let thread = format!("thr_fake{pid}_{}", fake.next);
                let cwd = p["cwd"].as_str().unwrap_or(".");
                log(cwd, &format!("args: {}", args.join(" ")));
                log(cwd, &format!("start {thread} {p}"));
                fake.open(&id, thread, p);
            }
            "thread/resume" => {
                let thread = p["threadId"].as_str().unwrap_or_default().to_owned();
                let cwd = p["cwd"].as_str().unwrap_or(".");
                log(cwd, &format!("args: {}", args.join(" ")));
                log(cwd, &format!("resume {thread} {p}"));
                fake.open(&id, thread, p);
            }
            "turn/start" => {
                let thread = p["threadId"].as_str().unwrap_or_default().to_owned();
                let cwd = fake.threads.get(&thread).cloned().unwrap_or_default();
                let text = p["input"][0]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                log(&cwd, &format!("turn {p}"));
                fake.next += 1;
                let turn = format!("turn_fake{}", fake.next);
                fake.reply(
                    &id,
                    json!({"turn": {"id": turn, "items": [], "status": "inProgress", "error": null}}),
                );
                let name = match text.as_str() {
                    t if t.contains("[crash]") => {
                        eprintln!("boom");
                        std::process::exit(1);
                    }
                    t if t.contains("[allow]") => "approval_allow",
                    t if t.contains("[edit_deny]") => "edit_deny",
                    t if t.contains("[deny]") => "approval_deny",
                    t if t.contains("[cancel]") => "interrupt",
                    t if t.contains("[fail]") => "model_error",
                    _ => "text_turn",
                };
                fake.play(name, &thread, &turn, &cwd);
            }
            "turn/interrupt" => {
                let thread = p["threadId"].as_str().unwrap_or_default();
                let cwd = fake.threads.get(thread).cloned().unwrap_or_default();
                log(&cwd, "interrupt (idle)");
                fake.reply(&id, json!({}));
            }
            "initialized" => {}
            _ if !id.is_null() => {
                fake.send(
                    &json!({"id": id, "error": {"code": -32601, "message": "Method not found"}}),
                );
            }
            _ => {}
        }
    }
}
