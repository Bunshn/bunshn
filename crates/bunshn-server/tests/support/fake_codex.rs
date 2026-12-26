//! Fake `codex app-server` for the integration tests.
//!
//! Replays the transcripts in `tests/fixtures/codex`, picking the scenario from a tag in the
//! prompt: `[allow]`, `[deny]`, `[edit_deny]`, `[question]`, `[ask]` (async questions), `[cancel]`, `[hang]` (ignores `turn/interrupt`;
//! the thread's next turn first gets late events of it, an approval request among them),
//! `[hang_approval]` (the same with an approval left open), `[fail]` or `[crash]`, any of them a second late with `[slow]`; anything else
//! is a plain text turn, after which `[after]` asks for an approval and an answer, and in which
//! `[left]` starts a command that goes on after the turn and
//! `[left_ends]` ends it. In a transcript, `< ` lines are sent to the client and `> ` lines are
//! points where the real exchange waited for the client (an approval answer or
//! `turn/interrupt`). One process serves every thread, like the real app-server, so what the
//! client sends is appended to `fake-codex.log` in the working directory of the thread it
//! concerns. With a file `hang-start` there, that thread is never opened.

use std::{collections::HashMap, fs, path::PathBuf};

use serde_json::{Value, json};

#[allow(dead_code)]
#[path = "common.rs"]
mod common;
use common::{next_msg, send};

fn log(cwd: &str, line: &str) {
    common::append(PathBuf::from(cwd).join("fake-codex.log"), line);
}

struct Fake {
    stdin: std::io::StdinLock<'static>,
    /// Codex thread id -> cwd.
    threads: HashMap<String, String>,
    next: u32,
    /// Codex thread -> its `[hang]` turn, which still has late events to send.
    hung: HashMap<String, String>,
    /// Our request id -> cwd, so the client's answer is logged with its thread.
    asked: HashMap<String, String>,
}

impl Fake {
    fn reply(&self, id: &Value, result: Value) {
        send(&json!({"id": id, "result": result}));
    }

    fn play(&mut self, name: &str, thread: &str, turn: &str, cwd: &str) {
        for line in common::fixture("codex", name) {
            let (dir, body) = line.split_at(2);
            if dir == "> " {
                let Some(m) = next_msg(&mut self.stdin) else {
                    return;
                };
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
            send(&v);
        }
    }

    fn open(&mut self, id: &Value, thread: String, p: &Value) {
        let cwd = p["cwd"].as_str().unwrap_or(".").to_owned();
        log(&cwd, &format!("process {}", std::process::id()));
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
        hung: HashMap::new(),
        asked: HashMap::new(),
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let pid = std::process::id();
    while let Some(m) = next_msg(&mut fake.stdin) {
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
                if PathBuf::from(cwd).join("hang-start").exists() {
                    log(cwd, "not ready");
                    continue;
                }
                fake.open(&id, thread, p);
            }
            "thread/resume" => {
                let thread = p["threadId"].as_str().unwrap_or_default().to_owned();
                let cwd = p["cwd"].as_str().unwrap_or(".");
                log(cwd, &format!("args: {}", args.join(" ")));
                if common::forgets(cwd) {
                    log(cwd, "forgot");
                    send(&json!({"id": id, "error": {"code": -32600, "message": "no rollout found"}}));
                    continue;
                }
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
                if PathBuf::from(&cwd).join("fake-fail").exists() {
                    send(&json!({"id": id, "error": {"code": -32000, "message": "limit reached"}}));
                    continue;
                }
                fake.next += 1;
                let turn = format!("turn_fake{}", fake.next);
                if let Some(old) = fake.hung.remove(&thread) {
                    let late = format!("late_{old}");
                    fake.asked.insert(late.clone(), cwd.clone());
                    for m in [
                        approval(&late, &thread, &old),
                        json!({"method": "item/completed", "params": {"threadId": thread, "turnId": old,
                            "item": {"type": "agentMessage", "id": "msg_late", "text": "LATE"}}}),
                        json!({"method": "turn/completed", "params": {"threadId": thread,
                            "turn": {"id": old, "status": "interrupted", "error": null}}}),
                    ] {
                        send(&m);
                    }
                }
                fake.reply(
                    &id,
                    json!({"turn": {"id": turn, "items": [], "status": "inProgress", "error": null}}),
                );
                for (tag, method, status) in [
                    ("[left]", "item/started", "inProgress"),
                    ("[left_ends]", "item/completed", "completed"),
                ] {
                    if text.contains(tag) {
                        send(
                            &json!({"method": method, "params": {"threadId": thread, "turnId": turn,
                            "item": {"type": "commandExecution", "id": "exec_left", "cwd": ".",
                                "command": "npm run dev", "status": status}}}),
                        );
                    }
                }
                // An agent below it, whose own items belong to another thread.
                if text.contains("[below]") {
                    send(
                        &json!({"method": "item/completed", "params": {"threadId": thread,
                        "turnId": turn, "item": {"type": "collabAgentToolCall", "id": "collab_1",
                            "tool": "spawnAgent", "status": "completed",
                            "senderThreadId": thread, "receiverThreadIds": ["below"]}}}),
                    );
                }
                let name = match text.as_str() {
                    t if t.contains("[crash]") => {
                        eprintln!("boom");
                        std::process::exit(1);
                    }
                    t if t.contains("[allow]") => "approval_allow",
                    t if t.contains("[question]") => "question",
                    t if t.contains("[ask]") => "async_question",
                    t if t.contains("[edit_deny]") => "edit_deny",
                    t if t.contains("[deny]") => "approval_deny",
                    t if t.contains("[cancel]") => "interrupt",
                    t if t.contains("[hang_approval]") => {
                        fake.hung.insert(thread.clone(), turn.clone());
                        let rid = format!("open_{turn}");
                        fake.asked.insert(rid.clone(), cwd.clone());
                        send(&approval(&rid, &thread, &turn));
                        continue;
                    }
                    t if t.contains("[hang]") => {
                        // The turn starts, then never ends; `turn/interrupt` is answered below.
                        fake.hung.insert(thread.clone(), turn.clone());
                        continue;
                    }
                    t if t.contains("[fail]") => "model_error",
                    t if t.contains("[limit]") => "usage_limit",
                    _ => "text_turn",
                };
                if text.contains("[slow]") {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
                fake.play(name, &thread, &turn, &cwd);
                // Requests that come when their turn is over.
                if text.contains("[after]") {
                    for (id, ask) in [
                        ("after_ask", approval("after_ask", &thread, &turn)),
                        (
                            "after_question",
                            json!({"method": "item/tool/requestUserInput", "id": "after_question",
                                "params": {"threadId": thread, "turnId": turn, "itemId": "q",
                                    "questions": [{"id": "q1", "header": "h", "question": "?"}]}}),
                        ),
                    ] {
                        fake.asked.insert(id.to_owned(), cwd.clone());
                        send(&ask);
                    }
                }
            }
            "thread/compact/start" => {
                let thread = p["threadId"].as_str().unwrap_or_default().to_owned();
                let cwd = fake.threads.get(&thread).cloned().unwrap_or_default();
                log(&cwd, &format!("compact {p}"));
                fake.reply(&id, json!({}));
                let item = json!({"type": "contextCompaction", "id": "item_c"});
                for (method, body) in [
                    ("turn/started", json!({"turn": {"id": "turn_c", "status": "inProgress"}})),
                    ("item/started", json!({"turnId": "turn_c", "item": item})),
                    ("item/completed", json!({"turnId": "turn_c", "item": item})),
                    ("turn/completed", json!({"turn": {"id": "turn_c", "status": "completed", "error": null}})),
                ] {
                    let mut params = body;
                    params["threadId"] = json!(thread);
                    send(&json!({"method": method, "params": params}));
                }
            }
            "config/read" => {
                log(p["cwd"].as_str().unwrap_or("."), "config/read");
                let known = json!({"good": {"command": "x"}});
                fake.reply(&id, json!({"config": {"mcp_servers": known}}))
            }
            "account/rateLimits/read" => match common::usage("codex", "rate_limits.json") {
                Some(u) => fake.reply(&id, u),
                None => send(&json!({"id": id, "error": {"code": -32600,
                    "message": "codex account authentication required to read rate limits"}})),
            },
            // Without a plan: signed out.
            "account/read" => fake.reply(&id, json!({"account": null, "requiresOpenaiAuth": true})),
            "config/mcpServer/reload" => fake.reply(&id, json!({})),
            // As Codex 0.179 answers.
            "mcpServerStatus/list" => fake.reply(&id, json!({"data": [
                {"name": "bad", "runtimeStatus": null, "serverInfo": null, "tools": {},
                 "toolsError": "MCP startup failed: program not found", "authStatus": "unsupported"},
                {"name": "good", "runtimeStatus": null, "serverInfo": {"name": "good", "version": "1"},
                 "tools": {"a": {}, "b": {}}, "toolsError": null, "authStatus": "unsupported"}],
                "nextCursor": null})),
            // Into the `[hang]` turn, which answers and ends then.
            "turn/steer" => {
                let thread = p["threadId"].as_str().unwrap_or_default().to_owned();
                let cwd = fake.threads.get(&thread).cloned().unwrap_or_default();
                log(&cwd, &format!("steer {p}"));
                let turn = fake.hung.remove(&thread).unwrap_or_default();
                if p["expectedTurnId"] != *turn {
                    send(&json!({"id": id, "error": {"code": -32600, "message": "no active turn to steer"}}));
                    continue;
                }
                fake.reply(&id, json!({"turnId": turn}));
                for (method, body) in [
                    ("item/completed", json!({"turnId": turn,
                        "item": {"type": "agentMessage", "id": "msg_s", "text": "STEERED"}})),
                    ("turn/completed", json!({"turn": {"id": turn, "status": "completed", "error": null}})),
                ] {
                    let mut params = body;
                    params["threadId"] = json!(thread);
                    send(&json!({"method": method, "params": params}));
                }
            }
            "turn/interrupt" => {
                let thread = p["threadId"].as_str().unwrap_or_default();
                let cwd = fake.threads.get(thread).cloned().unwrap_or_default();
                log(&cwd, "interrupt (idle)");
                fake.reply(&id, json!({}));
            }
            "thread/unsubscribe" => {
                let thread = p["threadId"].as_str().unwrap_or_default();
                let cwd = fake.threads.get(thread).cloned().unwrap_or_default();
                log(&cwd, &format!("unsubscribe {thread}"));
                fake.reply(&id, json!({"status": "unsubscribed"}));
            }
            "initialized" => {}
            // The client's answer to one of our own requests.
            "" if !id.is_null() => {
                let key = id.as_str().unwrap_or_default();
                if let Some(cwd) = fake.asked.remove(key) {
                    let result = &m["result"];
                    let said = if result["answers"].is_null() {
                        &result["decision"]
                    } else {
                        &result["answers"]
                    };
                    log(&cwd, &format!("answer {key}: {said}"));
                }
            }
            _ if !id.is_null() => {
                send(&json!({"id": id, "error": {"code": -32601, "message": "Method not found"}}));
            }
            _ => {}
        }
    }
}

fn approval(id: &str, thread: &str, turn: &str) -> Value {
    json!({"method": "item/commandExecution/requestApproval", "id": id, "params": {
        "kind": "command", "threadId": thread, "turnId": turn, "itemId": format!("exec_{id}"),
        "command": "echo late", "cwd": "."}})
}
