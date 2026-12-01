//! Fake ACP agent (stands in for `opencode acp` and `grok agent stdio`) for the integration
//! tests.
//!
//! Replays the transcripts in `tests/fixtures/opencode` (or `tests/fixtures/grok` when started
//! as `agent ... stdio`), picking the scenario from a tag in the prompt: `[tool]`, `[allow]`,
//! `[deny]`, `[cancel]`, `[cancel_pending]`, `[plan]`, `[crash]` or `[hang]` (never answers,
//! ignoring `session/cancel`); anything else is a plain text turn. In a transcript, `< ` lines are sent to the client and `> ` lines
//! are points where the real exchange waited for the client (a permission answer or a
//! `session/cancel`). Everything the client sends that matters is appended to `fake-acp.log`
//! in the working directory.

use std::{
    fs::{self, OpenOptions},
    io::{BufRead, Write},
    path::PathBuf,
};

use serde_json::{Value, json};

fn agent() -> &'static str {
    if std::env::args().any(|a| a == "stdio") {
        "grok"
    } else {
        "opencode"
    }
}

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(agent())
        .join(name)
}

fn fixture(name: &str) -> Vec<String> {
    let path = fixture_path(&format!("{name}.ndjson"));
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .lines()
        .map(str::to_owned)
        .collect()
}

fn log(line: &str) {
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open("fake-acp.log")
        .unwrap();
    writeln!(f, "{line}").unwrap();
}

struct Fake {
    session_id: String,
    stdin: std::io::StdinLock<'static>,
    handshake: Value,
}

impl Fake {
    fn send(&self, v: &Value) {
        let mut out = std::io::stdout().lock();
        writeln!(out, "{v}").unwrap();
        out.flush().unwrap();
    }

    fn reply(&self, id: &Value, result: Value) {
        self.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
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

    /// Replay a transcript for the prompt request `prompt_id`.
    fn play(&mut self, name: &str, prompt_id: &Value) {
        for line in fixture(name) {
            let (dir, body) = line.split_at(2);
            if dir == "> " {
                // Wait for the client's answer or cancel.
                let Some(m) = self.next_msg() else { return };
                log(&format!("client: {m}"));
                continue;
            }
            let mut v: Value =
                serde_json::from_str(&body.replace("ses_FIXTURE", &self.session_id)).unwrap();
            if v.get("result")
                .is_some_and(|r| r.get("stopReason").is_some())
            {
                v["id"] = prompt_id.clone();
            }
            self.send(&v);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    log(&format!("args: {}", args.join(" ")));
    log(&format!(
        "env: {}",
        std::env::var("OPENCODE_CONFIG_CONTENT").unwrap_or_default()
    ));
    let handshake: Value = serde_json::from_str(
        &fs::read_to_string(fixture_path("handshake.json")).expect("handshake.json"),
    )
    .unwrap();
    let mut fake = Fake {
        session_id: String::new(),
        stdin: Box::leak(Box::new(std::io::stdin())).lock(),
        handshake,
    };
    while let Some(m) = fake.next_msg() {
        let method = m["method"].as_str().unwrap_or_default().to_owned();
        let id = m["id"].clone();
        let p = &m["params"];
        match method.as_str() {
            "initialize" => fake.reply(&id, fake.handshake["initialize"].clone()),
            "session/new" => {
                fake.session_id = format!("ses_fake{}", std::process::id());
                log(&format!(
                    "new cwd={}",
                    p["cwd"].as_str().unwrap_or_default()
                ));
                let mut r = fake.handshake["session_new"].clone();
                r["sessionId"] = json!(fake.session_id);
                fake.reply(&id, r);
            }
            "session/load" => {
                fake.session_id = p["sessionId"].as_str().unwrap_or_default().to_owned();
                log(&format!("load {}", fake.session_id));
                // History comes back as updates before the response.
                for line in fixture("load_replay") {
                    let v: Value =
                        serde_json::from_str(&line[2..].replace("ses_FIXTURE", &fake.session_id))
                            .unwrap();
                    fake.send(&v);
                }
                fake.reply(&id, fake.handshake["session_load"].clone());
            }
            // Grok has no `mode` config option; its modes go through `session/set_mode`.
            "session/set_config_option" if agent() == "grok" && p["configId"] == "mode" => {
                fake.send(&json!({"jsonrpc": "2.0", "id": id,
                                  "error": {"code": -32602, "message": "Invalid params"}}));
            }
            "session/set_config_option" => {
                log(&format!("set {}={}", p["configId"], p["value"]));
                fake.reply(&id, json!({"configOptions": []}));
            }
            "session/set_mode" => {
                log(&format!("mode {}", p["modeId"]));
                fake.reply(&id, json!({}));
            }
            "_x.ai/yolo_mode_changed" => log(&format!("notify yolo {p}")),
            "session/prompt" => {
                let text = p["prompt"][0]["text"].as_str().unwrap_or_default();
                log(&format!("prompt: {text}"));
                match text {
                    t if t.contains("[crash]") => {
                        eprintln!("boom");
                        std::process::exit(1);
                    }
                    t if t.contains("[tool]") => fake.play("tool_turn", &id),
                    t if t.contains("[allow]") => fake.play("approval_allow", &id),
                    t if t.contains("[deny]") => fake.play("approval_deny", &id),
                    t if t.contains("[cancel_pending]") => fake.play("cancel_pending", &id),
                    t if t.contains("[cancel]") => fake.play("cancel", &id),
                    t if t.contains("[plan]") => fake.play("plan_exit", &id),
                    t if t.contains("[hang]") => {
                        while let Some(m) = fake.next_msg() {
                            log(&format!("ignored: {m}"));
                        }
                    }
                    _ => fake.play("text_turn", &id),
                }
            }
            "session/cancel" => log("cancel (idle)"),
            _ if !id.is_null() => {
                fake.send(&json!({"jsonrpc": "2.0", "id": id,
                                  "error": {"code": -32601, "message": "Method not found"}}));
            }
            _ => {}
        }
    }
}
