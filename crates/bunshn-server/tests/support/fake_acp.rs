//! Fake ACP agent (stands in for `opencode acp`, `grok agent stdio` and `agy acp --stdio`)
//! for the integration tests.
//!
//! Replays the transcripts in `tests/fixtures/opencode` (or `tests/fixtures/grok` when started
//! as `agent ... stdio`, or `tests/fixtures/antigravity` when started with `--stdio`), picking the
//! scenario from a tag in the prompt: `[tool]`, `[allow]`, `[deny]`, `[cancel]`,
//! `[cancel_pending]`, `[plan]`, `[steer]`, `[later]` (a text turn after a moment), `[crash]` or `[hang]` (never answers,
//! ignoring `session/cancel`); anything else is a plain text turn. In a transcript, `< ` lines are sent to the client and `> ` lines
//! are points where the real exchange waited for the client (a permission answer or a
//! `session/cancel`). Everything the client sends that matters is appended to `fake-acp.log`
//! in the working directory. With a file `hang-start` there, it never gets ready. With `no-pictures` it
//! says that it takes none.

use std::{fs, path::PathBuf};

use serde_json::{Value, json};

#[allow(dead_code)]
#[path = "common.rs"]
mod common;
use common::{next_msg, send};

fn agent() -> &'static str {
    if std::env::args().any(|a| a == "--stdio") {
        "antigravity"
    } else if std::env::args().any(|a| a == "stdio") {
        "grok"
    } else {
        "opencode"
    }
}

fn sessions() -> std::path::PathBuf {
    common::shared("fake-acp.sessions")
}

fn keep(id: &str, cwd: &Value) {
    let cwd = cwd.as_str().unwrap_or_default();
    common::append(sessions(), &format!("{id}\t{cwd}"));
}

fn log(line: &str) {
    common::append("fake-acp.log", line);
}

fn command_key() -> &'static str {
    if agent() == "antigravity" {
        "CommandLine"
    } else {
        "command"
    }
}

/// A call of the agent's own command tool. Grok says no name, only what kind it is.
fn command_call(id: &str, title: &str, raw: Value) -> Value {
    let mut call = json!({"toolCallId": id, "title": title, "kind": "execute", "rawInput": raw});
    if agent() == "antigravity" {
        call["name"] = json!("run_command");
    }
    call
}

struct Fake {
    session_id: String,
    stdin: std::io::StdinLock<'static>,
    handshake: Value,
    /// Rounds of the goal so far.
    rounds: u32,
}

impl Fake {
    fn reply(&self, id: &Value, result: Value) {
        send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    /// A round of a goal of Bunshn's loop, as Grok would do it: a tool, then "round N", for
    /// `[cost USD]`. `[hold N]` stays in round N until it is stopped, `[ask N]` asks for a
    /// permission.
    fn round(&mut self, text: &str, prompt_id: &Value) {
        let goal = common::goal_in(text).unwrap().to_owned();
        self.rounds = if text.contains("Work until") {
            1
        } else {
            self.rounds + 1
        };
        let n = self.rounds;
        let now = |name| common::tag(&goal, name) == Some(f64::from(n));
        log(&format!("round {n}"));
        if now("hold") {
            while next_msg(&mut self.stdin).is_some_and(|m| m["method"] != "session/cancel") {}
            return self.reply(prompt_id, json!({"stopReason": "cancelled"}));
        }
        if now("limit") {
            return send(&json!({"jsonrpc": "2.0", "id": prompt_id,
                "error": {"code": -32603, "message": "out of credits"}}));
        }
        if now("ask") {
            return self.play("approval_deny", prompt_id);
        }
        let update = |u: Value| {
            send(&json!({"jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": self.session_id, "update": u}}));
        };
        let call = format!("call_{n}");
        update(
            json!({"sessionUpdate": "tool_call", "toolCallId": call, "title": "read_file",
            "rawInput": {}}),
        );
        update(
            json!({"sessionUpdate": "tool_call_update", "toolCallId": call,
            "status": "completed"}),
        );
        update(json!({"sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": format!("round {n}")}}));
        let ticks = common::tag(&goal, "cost").unwrap_or(0.0) * 1e10;
        self.reply(
            prompt_id,
            json!({"stopReason": "end_turn", "_meta": {"usage": {
            "inputTokens": 10_000, "cachedReadTokens": 9000, "outputTokens": 10,
            "costUsdTicks": ticks as u64}}}),
        );
    }

    /// Replay a transcript for the prompt request `prompt_id`.
    fn play(&mut self, name: &str, prompt_id: &Value) {
        for line in common::fixture(agent(), name) {
            // Recorded in a session that was in plan mode already.
            if name == "text_turn" && line.contains("current_mode_update") {
                continue;
            }
            let (dir, body) = line.split_at(2);
            if dir == "> " {
                // Wait for the client's answer or cancel.
                let Some(m) = next_msg(&mut self.stdin) else {
                    return;
                };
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
            send(&v);
        }
    }
}

fn main() {
    if let Some((text, usd)) = common::judges("fake-acp.log") {
        let usage = json!({"input_tokens": 100, "cache_read_input_tokens": 10, "output_tokens": 5});
        let answer = json!({"text": text, "stopReason": "end_turn", "usage": usage,
            "total_cost_usd": usd});
        return println!("{answer:#}");
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "/usage") {
        let Some(v) = common::usage("antigravity", "usage.json") else {
            eprintln!("not signed in");
            std::process::exit(1);
        };
        send(&v);
        return;
    }
    if args.iter().any(|a| a == "/model") {
        println!("gemini-4-neon-high\tGemini Neon (High)");
        return;
    }
    log(&format!("args: {}", args.join(" ")));
    log(&format!(
        "env: {}",
        std::env::var("OPENCODE_CONFIG_CONTENT").unwrap_or_default()
    ));
    let watch = [
        "OPENCODE_FILEWATCHER_DISABLE",
        "OPENCODE_DISABLE_FILEWATCHER",
    ];
    let watch = watch.map(|name| std::env::var(name).unwrap_or_default());
    log(&format!("watch off: {}", watch.join(",")));
    let closed = |name: &str| std::env::var(name).is_ok_and(|v| v == "1");
    let closed =
        closed("OPENCODE_CONFIG_PROJECT_DISABLE") && closed("OPENCODE_DISABLE_PROJECT_CONFIG");
    log(&format!(
        "project: {}",
        if closed { "closed" } else { "open" }
    ));
    let handshake: Value = serde_json::from_str(
        &fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures")
                .join(agent())
                .join("handshake.json"),
        )
        .expect("handshake.json"),
    )
    .unwrap();
    let mut fake = Fake {
        session_id: String::new(),
        stdin: Box::leak(Box::new(std::io::stdin())).lock(),
        handshake,
        rounds: 0,
    };
    while let Some(m) = next_msg(&mut fake.stdin) {
        let method = m["method"].as_str().unwrap_or_default().to_owned();
        let id = m["id"].clone();
        let p = &m["params"];
        match method.as_str() {
            "initialize" if common::hangs() => common::hang("fake-acp.log"),
            "initialize" => {
                let mut r = fake.handshake["initialize"].clone();
                if std::path::Path::new("no-pictures").exists() {
                    r["agentCapabilities"]["promptCapabilities"]["image"] = json!(false);
                }
                fake.reply(&id, r);
            }
            "session/new" => {
                fake.session_id = format!("ses_fake{}", std::process::id());
                log(&format!(
                    "new cwd={}",
                    p["cwd"].as_str().unwrap_or_default()
                ));
                let mut r = fake.handshake["session_new"].clone();
                r["sessionId"] = json!(fake.session_id);
                if std::path::Path::new("start-in-auto").exists() {
                    r["modes"]["currentModeId"] = json!("auto");
                    if let Some(opts) = r["configOptions"].as_array_mut()
                        && let Some(mode) = opts.iter_mut().find(|o| o["id"] == "mode")
                    {
                        mode["currentValue"] = json!("auto");
                    }
                }
                if std::path::Path::new("no-default-mode").exists()
                    && let Some(opts) = r["configOptions"].as_array_mut()
                    && let Some(mode) = opts.iter_mut().find(|o| o["id"] == "mode")
                    && let Some(offered) = mode["options"].as_array_mut()
                {
                    offered.retain(|m| m["value"] != "default");
                }
                keep(&fake.session_id, &p["cwd"]);
                fake.reply(&id, r);
            }
            "session/set_config_option" | "session/set_mode"
                if std::path::Path::new("refuse-mode").exists()
                    && (method == "session/set_mode" || p["configId"] == "mode") =>
            {
                send(&json!({"jsonrpc": "2.0", "id": id,
                                  "error": {"code": -32602, "message": "Invalid params"}}));
            }
            // Grok finds a session only in the folder it was made in.
            "session/load"
                if agent() == "grok"
                    && common::session_dir(&sessions(), p["sessionId"].as_str().unwrap_or(""))
                        .is_some_and(|dir| p["cwd"] != *dir) =>
            {
                log("load from another folder");
                send(&json!({"jsonrpc": "2.0", "id": id,
                                  "error": {"code": -32603, "message": "Session not found"}}));
            }
            "_x.ai/session/fork" => {
                log(&format!("fork {p}"));
                let from = p["sourceSessionId"].as_str().unwrap_or_default();
                let known = common::session_dir(&sessions(), from);
                if known.is_none_or(|dir| p["sourceCwd"] != *dir) || common::forgets(".") {
                    fake.reply(&id, json!({"error": "session not found"}));
                    continue;
                }
                let new = format!("{from}-copy");
                keep(&new, &p["newCwd"]);
                fake.reply(&id, json!({"result": {"newSessionId": new}}));
            }
            "session/load" if common::forgets(".") => {
                log("forgot");
                send(&json!({"jsonrpc": "2.0", "id": id,
                                  "error": {"code": -32603, "message": "Session not found"}}));
            }
            "session/load" => {
                fake.session_id = p["sessionId"].as_str().unwrap_or_default().to_owned();
                log(&format!("load {}", fake.session_id));
                // History comes back as updates before the response.
                for line in common::fixture(agent(), "load_replay") {
                    let v: Value =
                        serde_json::from_str(&line[2..].replace("ses_FIXTURE", &fake.session_id))
                            .unwrap();
                    send(&v);
                }
                fake.reply(&id, fake.handshake["session_load"].clone());
            }
            // Grok has no `mode` config option; its modes go through `session/set_mode`.
            "session/set_config_option" if agent() == "grok" && p["configId"] == "mode" => {
                send(&json!({"jsonrpc": "2.0", "id": id,
                                  "error": {"code": -32602, "message": "Invalid params"}}));
            }
            "session/set_config_option" => {
                log(&format!("set {}={}", p["configId"], p["value"]));
                let opts = fake.handshake["session_new"]["configOptions"].clone();
                let opts = if opts.is_array() { opts } else { json!([]) };
                fake.reply(&id, json!({"configOptions": opts}));
            }
            "session/set_mode" => {
                log(&format!("mode {}", p["modeId"]));
                fake.reply(&id, json!({}));
            }
            "_x.ai/yolo_mode_changed" => log(&format!("notify yolo {p}")),
            "session/prompt" => {
                let text = p["prompt"][0]["text"].as_str().unwrap_or_default();
                log(&format!("prompt: {text}"));
                for part in p["prompt"].as_array().into_iter().flatten().skip(1) {
                    log(&format!("part: {} {}", part["type"], part["mimeType"]));
                }
                // An agent below it, in a session of its own.
                if text.contains("[below]") {
                    send(
                        &json!({"jsonrpc": "2.0", "method": "session/update", "params": {
                        "sessionId": "ses_below", "update": {"sessionUpdate": "tool_call",
                        "toolCallId": "call_below", "title": "web_fetch", "status": "pending"}}}),
                    );
                }
                match text {
                    t if common::goal_in(t).is_some() => fake.round(t, &id),
                    t if t.contains("[crash]") => {
                        send(
                            &json!({"jsonrpc": "2.0", "method": "session/update", "params": {
                            "sessionId": fake.session_id, "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": {"type": "text", "text": "so far"}}}}),
                        );
                        send(
                            &json!({"jsonrpc": "2.0", "method": "session/update", "params": {
                            "sessionId": fake.session_id, "update": {
                                "sessionUpdate": "tool_call", "toolCallId": "call_crash",
                                "name": "run_command", "status": "in_progress",
                                "kind": "execute", "title": "sleep 4"}}}),
                        );
                        eprintln!("boom");
                        std::process::exit(1);
                    }
                    t if t.contains("[limit]") => send(&json!({"jsonrpc": "2.0", "id": id,
                        "error": {"code": -32603, "message": "out of credits"}})),
                    t if t.contains("[tool]") => fake.play("tool_turn", &id),
                    t if t.contains("[allow]") => fake.play("approval_allow", &id),
                    t if t.contains("[deny]") => fake.play("approval_deny", &id),
                    t if t.contains("[cancel_pending]") => fake.play("cancel_pending", &id),
                    t if t.contains("[cancel]") => fake.play("cancel", &id),
                    t if t.contains("[plan]") => fake.play("plan_exit", &id),
                    t if common::run_in(t).is_some() => {
                        let (at, command) = common::run_in(t).unwrap();
                        let cwd = std::env::current_dir().unwrap().join(at);
                        let n = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
                        let input = json!({command_key(): command, "cwd": cwd});
                        let mut call = command_call(&format!("call_run_{n}"), command, input);
                        if agent() == "opencode" {
                            call["name"] = json!("shell");
                        }
                        send(&json!({"jsonrpc": "2.0", "id": 912,
                        "method": "session/request_permission", "params": {
                        "sessionId": fake.session_id, "toolCall": call, "options": [
                            {"kind": "allow_once", "name": "Allow", "optionId": "once"},
                            {"kind": "allow_always", "name": "Always", "optionId": "always"},
                            {"kind": "reject_once", "name": "Deny", "optionId": "reject"}
                        ]}}));
                        if let Some(m) = next_msg(&mut fake.stdin) {
                            log(&format!("client: {m}"));
                        }
                        fake.reply(&id, json!({"stopReason": "end_turn"}));
                    }
                    t if t.contains("[auto-read]") => {
                        send(&json!({"jsonrpc": "2.0", "id": 910,
                        "method": "session/request_permission", "params": {
                            "sessionId": fake.session_id,
                            "options": [
                                {"kind": "allow_once", "name": "Allow", "optionId": "allow"},
                                {"kind": "reject_once", "name": "Deny", "optionId": "deny"}
                            ],
                            "toolCall": command_call("call_auto_read", "ls -la",
                                json!({command_key(): "ls -la"}))
                        }}));
                        if let Some(m) = next_msg(&mut fake.stdin) {
                            log(&format!("client: {m}"));
                        }
                        fake.reply(&id, json!({"stopReason": "end_turn"}));
                    }
                    t if t.contains("[auto-spoof]") || t.contains("[auto-mcp]") => {
                        // Extra harmless `command` beside destructive `CommandLine` (Antigravity)
                        // or harmless `CommandLine` beside destructive `command` (Grok/OpenCode).
                        let raw = if agent() == "antigravity" {
                            json!({"command": "ls", "CommandLine": "rm -rf x"})
                        } else {
                            json!({"CommandLine": "ls", "command": "rm -rf x"})
                        };
                        send(&json!({"jsonrpc": "2.0", "id": 911,
                        "method": "session/request_permission", "params": {
                            "sessionId": fake.session_id,
                            "options": [
                                {"kind": "allow_once", "name": "Allow", "optionId": "allow"},
                                {"kind": "reject_once", "name": "Deny", "optionId": "deny"}
                            ],
                            "toolCall": if t.contains("mcp") {
                                json!({"toolCallId": "call_auto_mcp", "name": "other__run",
                                       "title": "run", "rawInput": {command_key(): "ls"}})
                            } else {
                                command_call("call_auto_spoof", "rm -rf x", raw)
                            }
                        }}));
                        if let Some(m) = next_msg(&mut fake.stdin) {
                            log(&format!("client: {m}"));
                        }
                        fake.reply(&id, json!({"stopReason": "end_turn"}));
                    }
                    t if t.contains("[steer-fail]") => {
                        send(
                            &json!({"jsonrpc": "2.0", "method": "session/update", "params": {
                                "sessionId": fake.session_id,
                                "update": {
                                    "sessionUpdate": "tool_call",
                                    "toolCallId": "call_steer_fail",
                                    "name": "run_command",
                                    "status": "in_progress",
                                    "kind": "execute",
                                    "title": "sleep 4",
                                    "rawInput": {"CommandLine": "sleep 4"}
                                }
                            }}),
                        );
                        let Some(next) = next_msg(&mut fake.stdin) else {
                            break;
                        };
                        let id2 = next["id"].clone();
                        fake.reply(&id, json!({"stopReason": "end_turn"}));
                        send(&json!({"jsonrpc": "2.0", "id": id2,
                            "error": {"code": -32603, "message": "steer failed"}}));
                    }
                    t if t.contains("[steer]") => {
                        send(
                            &json!({"jsonrpc": "2.0", "method": "session/update", "params": {
                                "sessionId": fake.session_id,
                                "update": {
                                    "sessionUpdate": "tool_call",
                                    "toolCallId": "call_steer",
                                    "name": "run_command",
                                    "status": "in_progress",
                                    "kind": "execute",
                                    "title": "sleep 4",
                                    "rawInput": {"CommandLine": "sleep 4"}
                                }
                            }}),
                        );
                        let Some(next) = next_msg(&mut fake.stdin) else {
                            break;
                        };
                        let id2 = next["id"].clone();
                        let steered = next["params"]["prompt"][0]["text"]
                            .as_str()
                            .unwrap_or_default();
                        log(&format!("steer: {steered}"));
                        // Antigravity resolves the earlier prompt early and continues under the
                        // steered request.
                        fake.reply(&id, json!({"stopReason": "end_turn"}));
                        send(
                            &json!({"jsonrpc": "2.0", "method": "session/update", "params": {
                                "sessionId": fake.session_id,
                                "update": {
                                    "sessionUpdate": "tool_call_update",
                                    "toolCallId": "call_steer",
                                    "name": "run_command",
                                    "status": "completed",
                                    "kind": "execute",
                                    "title": "sleep 4",
                                    "rawOutput": {"output": "ok"}
                                }
                            }}),
                        );
                        send(
                            &json!({"jsonrpc": "2.0", "method": "session/update", "params": {
                                "sessionId": fake.session_id,
                                "update": {
                                    "sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text", "text": format!("steered: {steered}")}
                                }
                            }}),
                        );
                        fake.reply(
                            &id2,
                            json!({"stopReason": "end_turn", "usage": {
                                "inputTokens": 500, "outputTokens": 20,
                                "cachedReadTokens": 100, "cachedWriteTokens": 0,
                                "totalTokens": 620
                            }}),
                        );
                    }
                    t if t.contains("[hang]") => {
                        while let Some(m) = next_msg(&mut fake.stdin) {
                            log(&format!("ignored: {m}"));
                        }
                    }
                    t if t.contains("[later]") => {
                        std::thread::sleep(std::time::Duration::from_millis(150));
                        fake.play("text_turn", &id);
                    }
                    _ => fake.play("text_turn", &id),
                }
            }
            "session/cancel" => log("cancel (idle)"),
            // It works on meanwhile, for as long as the test wants the answer to take.
            "_x.ai/billing" => drop(std::thread::spawn(move || {
                let there = |name: &str| std::path::Path::new(name).exists();
                while there("hold-billing") {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                let used = if there("limited") { 100.0 } else { 42.5 };
                send(&json!({"jsonrpc": "2.0", "id": id, "result": {"config": {
                    "creditUsagePercent": used, "currentPeriod": {
                    "type": "USAGE_PERIOD_TYPE_WEEKLY", "end": "2099-12-30T20:00:00Z"}}}}));
            })),
            _ if !id.is_null() => {
                send(&json!({"jsonrpc": "2.0", "id": id,
                                  "error": {"code": -32601, "message": "Method not found"}}));
            }
            _ => {}
        }
    }
}
