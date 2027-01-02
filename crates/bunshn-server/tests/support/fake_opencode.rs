//! Test double for `opencode serve` (the HTTP API, see docs/agents/providers/opencode-http.md). It
//! listens on the given port, checks Basic auth, answers the few endpoints Bunshn uses and plays a
//! scenario per prompt on `/api/event`, picked by a tag in the prompt text:
//!
//! - none: streams "hi" (one delta sent twice, as OpenCode sometimes does) and succeeds
//! - `[write]`: a `write` tool that asks for an `edit` permission; rejected ends interrupted
//! - `[child]`: a subagent session whose tool asks for permission
//! - `[hang]`: runs until `/interrupt`
//! - `[steer]`: runs until a message steers it, which comes just as the execution ends and starts
//!   the next one, as OpenCode does
//! - `[steer twice]`: takes one message, then a second one, and goes on for longer than the turn
//!   waits for a message that OpenCode does not take
//! - `[steer refused]`: the execution ends while a message is on its way, which is then refused
//! - `[fail]`: the step fails with "model exploded"
//! - `[asks]`: tools of a plugin, of a tool server and of OpenCode ask as Bunshn's check does, one
//!   of them from a script and one from a subagent
//! - `[asks big]`: an ask with an input of 2 MB
//! - `[asks settled]`: OpenCode settles an ask by itself; the turn goes on until a file `go-on`
//! - `[asks later]`: a subagent asks after the turn has ended
//! - `[asks stray]`: a session that nobody knows asks
//! - `[asks kept]`: the session and a subagent ask, and the turn ends
//! - `[asks die]`: a subagent asks, and it exits during the turn
//! - `[asks denied]`: a subagent asks, then the session does and waits for the reply
//! - `[asks after stop]`: a subagent asks once the turn is stopped
//! - `[asks shell]`: a subagent asks as OpenCode itself does, before the turn ends and after it
//! - `[asks orphan]`: a subagent asks, the turn ends, and with a file `die` it exits
//! - `[asks gone]`: a subagent asks, the turn ends, and with a file `go-settle` OpenCode settles it
//!
//! With a file `reply-gone` a permission reply finds nothing, with `reply-broken` it fails.
//! - `[asks lost]`: the check is no longer in force, `plugin.updated` says so, and it runs on
//! - `[crash]`: exits with "boom" on stderr
//! - `[die]`: starts a tool, streams "working", then exits silently
//!
//! `[late]` before a tag forgets a Stop that came before the prompt, and `[lost]` refuses the
//! prompt. With a file `hold-prompt` a prompt is answered, and with `hold-commands` the command
//! list, only once the file is gone. With `reply-fails` a held permission reply fails.
//!
//! A prompt of Bunshn's goal loop plays a round (`Fake::round`), and `run` as the first argument
//! judges one (`common::judges`).
//!
//! A start to record OpenCode's own tools writes the record; with a file `record-fails` in its
//! folder the plugin fails instead.
//!
//! Bunshn's check is listed as the config names it: with a file `asks-failed` it failed, with
//! `foreign-plugin` another one is listed, and with `no-tool-servers` the only tool server is
//! `bunshn`.
//!
//! Requests that matter are appended to `fake-opencode.log` in the working directory. With a file
//! `hang-start` there, it never gets ready.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::{Notify, broadcast},
};

#[allow(dead_code)]
#[path = "common.rs"]
mod common;

fn log(line: &str) {
    common::append("fake-opencode.log", line);
}

struct Fake {
    auth: String,
    events: broadcast::Sender<String>,
    next: AtomicU64,
    /// The permission reply being waited for.
    reply: Mutex<Option<tokio::sync::oneshot::Sender<String>>>,
    interrupt: Notify,
    /// The id of a message that steers `[steer]`.
    steer: Mutex<String>,
    steered: Notify,
    /// `[steer twice]` and `[steer refused]` said that the execution is over.
    ended: Notify,
    late_reply: AtomicBool,
    /// Rounds of the goal so far.
    rounds: AtomicU64,
}

impl Fake {
    fn emit(&self, ty: &str, data: Value) {
        let n = self.next.fetch_add(1, Ordering::SeqCst);
        let ev = json!({"id": format!("evt_{n:06}"), "type": ty, "data": data}).to_string();
        let _ = self.events.send(ev);
    }

    fn emit_twice(&self, ty: &str, data: Value) {
        let n = self.next.fetch_add(1, Ordering::SeqCst);
        let ev = json!({"id": format!("evt_{n:06}"), "type": ty, "data": data}).to_string();
        let _ = self.events.send(ev.clone());
        let _ = self.events.send(ev);
    }

    async fn ask(&self, sid: &str, call: &str) -> String {
        let (tx, rx) = tokio::sync::oneshot::channel();
        *self.reply.lock().unwrap() = Some(tx);
        self.emit(
            "permission.asked",
            json!({"id": "per_1", "sessionID": sid, "action": "edit", "resources": ["a.txt"],
                   "save": ["*"],
                   "metadata": {"files": [{"file": "a.txt", "patch": "@@ -0,0 +1 @@\n+x\n"}]},
                   "source": {"id": call}}),
        );
        rx.await.unwrap_or_default()
    }

    /// Ask as Bunshn's check does about `tool`; `from` says where it is from.
    /// `call` is the call's id as OpenCode names it: inside its script tool, the script's.
    async fn asks(&self, sid: &str, call: &str, tool: &str, from: Value) -> String {
        let (tx, rx) = tokio::sync::oneshot::channel();
        *self.reply.lock().unwrap() = Some(tx);
        let n = self.next.fetch_add(1, Ordering::SeqCst);
        let mut metadata = from;
        metadata["tool"] = json!(tool);
        metadata["input"] = json!({"a": tool});
        self.emit(
            "permission.asked",
            json!({"id": format!("per_{n}"), "sessionID": sid, "action": "bunshn_asks",
                   "resources": [tool], "metadata": metadata,
                   "source": {"type": "tool", "id": call}}),
        );
        rx.await.unwrap_or_default()
    }

    /// Ask, and do not wait for the reply.
    fn asks_and_goes_on(&self, sid: &str, req: &str, input: Value) {
        self.emit(
            "permission.asked",
            json!({"id": req, "sessionID": sid, "action": "bunshn_asks", "resources": ["poke"],
                   "metadata": {"tool": "poke", "input": input}}),
        );
    }

    /// A permission question of OpenCode's own about the command of the call `call`.
    fn asks_shell(&self, sid: &str, req: &str, call: &str, command: &str) {
        self.emit(
            "session.tool.called",
            json!({"sessionID": sid, "id": call, "input": {"command": command}}),
        );
        self.emit(
            "permission.asked",
            json!({"id": req, "sessionID": sid, "action": "bash", "resources": [command],
                   "source": {"type": "tool", "id": call}}),
        );
    }

    fn tool(&self, sid: &str, call: &str) {
        self.emit(
            "session.tool.input.started",
            json!({"sessionID": sid, "id": call, "name": "write"}),
        );
        self.emit(
            "session.tool.called",
            json!({"sessionID": sid, "id": call, "input": {"filePath": "a.txt", "content": "x"}}),
        );
    }

    /// A round of the goal: a tool (not with `[idle]`), then "round N". Every step costs
    /// `[cost USD]`. `[hold N]` stays in round N until it is stopped, `[many N]` takes step after
    /// step in it, `[ask N]` asks for a permission, `[limit N]` runs into a usage limit, `[child]`
    /// has a subagent spend as much.
    async fn round(&self, s: &str, goal: &str, first: bool) {
        if first {
            self.rounds.store(0, Ordering::SeqCst);
        }
        let n = self.rounds.fetch_add(1, Ordering::SeqCst) + 1;
        let now = |name| common::tag(goal, name) == Some(n as f64);
        log(&format!("round {n}"));
        self.emit("session.execution.started", json!({"sessionID": s}));
        let start = || {
            self.emit(
                "session.step.started",
                json!({"sessionID": s, "agent": "build"}),
            )
        };
        let end = |s: &str, finish| {
            let cost = common::tag(goal, "cost").unwrap_or(0.0);
            self.emit(
                "session.step.ended",
                json!({"sessionID": s, "finish": finish, "cost": cost,
                    "tokens": {"input": 1000, "output": 10, "cache": {"read": 9000, "write": 0}}}),
            );
        };
        let stopped = |reason| {
            self.emit(
                "session.execution.interrupted",
                json!({"sessionID": s, "reason": reason}),
            );
        };
        start();
        if now("limit") {
            let error = json!({"type": "provider.go-limit", "message": "OpenCode Go usage limit"});
            let failed = json!({"sessionID": s, "error": error});
            return self.emit("session.execution.failed", failed);
        }
        if now("hold") {
            self.interrupt.notified().await;
            return stopped("user");
        }
        if goal.contains("[child]") {
            self.emit(
                "session.created",
                json!({"sessionID": "ses_child", "parentID": s}),
            );
            end("ses_child", "stop");
        }
        for step in 0..if now("many") { 100 } else { 1 } {
            if goal.contains("[idle]") {
                break;
            }
            let call = format!("call_{n}_{step}");
            self.tool(s, &call);
            if now("ask") && self.ask(s, &call).await == "reject" {
                return stopped("permission");
            }
            self.emit(
                "session.tool.success",
                json!({"sessionID": s, "id": call, "content": []}),
            );
            end(s, "tool-calls");
            let wait = std::time::Duration::from_millis(40);
            if tokio::time::timeout(wait, self.interrupt.notified())
                .await
                .is_ok()
            {
                log(&format!("stopped after step {}", step + 1));
                return stopped("user");
            }
            start();
        }
        let m = json!({"sessionID": s, "assistantMessageID": format!("msg_{n}"), "ordinal": 0,
            "text": format!("round {n}")});
        self.emit("session.text.ended", json!({"sessionID": s}));
        let mut d = m.clone();
        d["delta"] = m["text"].clone();
        self.emit("session.text.delta", d);
        self.emit("session.text.ended", m);
        end(s, "stop");
        self.emit("session.execution.succeeded", json!({"sessionID": s}));
    }

    async fn run(&self, sid: String, text: String) {
        let s = sid.as_str();
        if let Some(goal) = common::goal_in(&text) {
            return self.round(s, goal, text.contains("Work until")).await;
        }
        self.emit("session.execution.started", json!({"sessionID": s}));
        self.emit(
            "session.step.started",
            json!({"sessionID": s, "agent": "orchestrator",
                   "model": {"providerID": "opencode-go", "id": "glm-5.3-flash"},
                   "assistantMessageID": "msg_1"}),
        );
        let stream = |t: &str| {
            let m = json!({"sessionID": s, "assistantMessageID": "msg_2", "ordinal": 0});
            self.emit("session.text.started", m.clone());
            let mut d = m.clone();
            d["delta"] = json!(t);
            self.emit_twice("session.text.delta", d);
            m
        };
        let say = |t: &str| {
            let mut e = stream(t);
            e["text"] = json!(t);
            self.emit("session.text.ended", e);
        };
        let reasons = || {
            let d = json!({"sessionID": s, "assistantMessageID": "msg_2", "delta": "Hm."});
            self.emit("session.reasoning.delta", d);
        };
        if text.contains("[reasons]") {
            reasons();
        }
        // The model fails in the middle of a thought, and is asked again after a while.
        if text.contains("[breaks]") {
            reasons();
            let error = json!({"type": "api", "message": "overloaded"});
            self.emit(
                "session.retry.scheduled",
                json!({"sessionID": s, "attempt": 1, "error": error}),
            );
            tokio::time::sleep(std::time::Duration::from_millis(2000)).await;
            self.emit(
                "session.step.started",
                json!({"sessionID": s, "agent": "build", "assistantMessageID": "msg_2"}),
            );
            reasons();
        }
        // A subagent is at work before the model says anything.
        if text.contains("[child first]") {
            self.emit(
                "session.created",
                json!({"sessionID": "ses_child", "parentID": s}),
            );
            self.tool("ses_child", "call_child");
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        if text.contains("[crash]") {
            eprintln!("boom");
            std::process::exit(1);
        }
        if text.contains("[die]") {
            self.tool(s, "call_die");
            stream("working");
            // Let the event stream send it, so the process dies mid-turn.
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            std::process::exit(3);
        }
        if text.contains("[asks lost]") {
            std::fs::write("asks-failed", "").unwrap();
            self.emit("plugin.updated", json!({}));
            say("working");
            self.interrupt.notified().await;
            return;
        }
        if text.contains("[asks big]") {
            self.asks_and_goes_on(s, "per_big", json!({"a": "x".repeat(2 << 20)}));
            self.interrupt.notified().await;
            return;
        }
        if text.contains("[asks settled]") {
            self.asks_and_goes_on(s, "per_settled", json!({}));
            held_until("go-settle").await;
            let about = json!({"sessionID": s, "requestID": "per_settled", "reply": "reject"});
            self.emit("permission.replied", about);
            held_until("go-on").await;
        }
        if text.contains("[asks stray]") {
            self.asks_and_goes_on("ses_stray", "per_stray", json!({}));
        }
        if text.contains("[asks kept]") || text.contains("[asks gone]") {
            self.emit(
                "session.created",
                json!({"sessionID": "ses_bg", "parentID": s}),
            );
            self.asks_and_goes_on("ses_bg", "per_bg", json!({"of": "subagent"}));
            if text.contains("[asks kept]") {
                self.asks_and_goes_on(s, "per_root", json!({"of": "root"}));
            }
            say("hi");
            self.emit("session.execution.succeeded", json!({"sessionID": s}));
            if text.contains("[asks gone]") {
                held_until("go-settle").await;
                std::fs::remove_file("go-settle").unwrap();
                let about =
                    json!({"sessionID": "ses_bg", "requestID": "per_bg", "reply": "reject"});
                self.emit("permission.replied", about);
            }
            return;
        }
        if text.contains("[asks die]") {
            self.emit(
                "session.created",
                json!({"sessionID": "ses_bg", "parentID": s}),
            );
            self.asks_and_goes_on("ses_bg", "per_bg", json!({}));
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            std::process::exit(3);
        }
        let child = |sid: &str| {
            self.emit("session.created", json!({"sessionID": sid, "parentID": s}));
        };
        if text.contains("[asks denied]") {
            child("ses_bg");
            self.asks_and_goes_on("ses_bg", "per_bg", json!({"of": "subagent"}));
            self.asks(s, "call_1", "poke", json!({})).await;
            let why = json!({"sessionID": s, "reason": "permission"});
            return self.emit("session.execution.interrupted", why);
        }
        if text.contains("[asks after stop]") {
            child("ses_bg");
            say("working");
            self.interrupt.notified().await;
            self.asks_and_goes_on("ses_bg", "per_after", json!({}));
            let why = json!({"sessionID": s, "reason": "user"});
            return self.emit("session.execution.interrupted", why);
        }
        if text.contains("[asks shell]") {
            child("ses_bg");
            self.asks_shell("ses_bg", "per_before", "call_before", "rm before");
            say("hi");
            self.emit("session.execution.succeeded", json!({"sessionID": s}));
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            self.asks_shell("ses_bg", "per_reads", "call_reads", "ls src");
            self.asks_shell("ses_bg", "per_writes", "call_writes", "rm after");
            return;
        }
        if text.contains("[asks orphan]") {
            child("ses_bg");
            self.asks_and_goes_on("ses_bg", "per_bg", json!({"of": "subagent"}));
            say("hi");
            self.emit("session.execution.succeeded", json!({"sessionID": s}));
            held_until("die").await;
            std::fs::remove_file("die").unwrap();
            std::process::exit(3);
        }
        if text.contains("[asks later]") {
            self.emit(
                "session.created",
                json!({"sessionID": "ses_later", "parentID": s}),
            );
            say("hi");
            self.emit("session.execution.succeeded", json!({"sessionID": s}));
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            self.asks_and_goes_on("ses_later", "per_later", json!({}));
            return;
        }
        if text.contains("[asks]") {
            self.emit(
                "session.created",
                json!({"sessionID": "ses_child", "parentID": s}),
            );
            self.tool(s, "call_script");
            for (sid, call, tool, from) in [
                (s, "call_1", "poke", json!({})),
                (s, "call_script", "poke", json!({})),
                ("ses_child", "call_child", "poke", json!({})),
                (s, "call_2", "mine_poke", json!({"server": "mine"})),
                (s, "call_3", "apply", json!({"own": true})),
            ] {
                if self.asks(sid, call, tool, from).await == "reject" {
                    break;
                }
            }
        }
        if text.contains("[hang]") {
            say("working");
            self.interrupt.notified().await;
            self.emit(
                "session.step.failed",
                json!({"sessionID": s, "error": {"type": "aborted", "message": "Step interrupted"}}),
            );
            self.emit(
                "session.execution.interrupted",
                json!({"sessionID": s, "reason": "user"}),
            );
            return;
        }
        if text.contains("[steer refused]") {
            say("working");
            self.steered.notified().await;
            self.emit("session.execution.succeeded", json!({"sessionID": s}));
            self.ended.notify_one();
            return;
        }
        if text.contains("[steer twice]") {
            say("working");
            let started = || {
                self.emit("session.execution.started", json!({"sessionID": s}));
                self.emit(
                    "session.step.started",
                    json!({"sessionID": s, "agent": "orchestrator"}),
                );
            };
            let takes = |id: String| {
                self.emit(
                    "session.inbox.delivered",
                    json!({"sessionID": s, "inboxID": id}),
                );
            };
            // The first message comes as the execution ends, and starts the next one.
            self.steered.notified().await;
            let id = self.steer.lock().unwrap().clone();
            self.emit("session.execution.succeeded", json!({"sessionID": s}));
            started();
            takes(id);
            say("ONE");
            // The second one waits, unread, for longer than the tests' `stop_grace`.
            self.steered.notified().await;
            let id = self.steer.lock().unwrap().clone();
            tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
            self.emit("session.execution.succeeded", json!({"sessionID": s}));
            started();
            takes(id);
            say("DONE");
            self.emit("session.execution.succeeded", json!({"sessionID": s}));
            return;
        }
        if text.contains("[steer]") {
            say("working");
            self.steered.notified().await;
            let id = self.steer.lock().unwrap().clone();
            self.emit("session.execution.succeeded", json!({"sessionID": s}));
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            self.emit("session.execution.started", json!({"sessionID": s}));
            self.emit(
                "session.inbox.delivered",
                json!({"sessionID": s, "inboxID": id}),
            );
            say("STEERED");
            self.emit("session.execution.succeeded", json!({"sessionID": s}));
            return;
        }
        if text.contains("[limit]") || text.contains("[waits]") {
            let error = json!({"type": "provider.go-limit", "message": "OpenCode Go usage limit"});
            self.emit(
                "session.step.failed",
                json!({"sessionID": s, "error": error}),
            );
            if text.contains("[limit]") {
                self.emit(
                    "session.execution.failed",
                    json!({"sessionID": s, "error": error}),
                );
                return;
            }
            let at = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() as u64 + 3_600_000;
            self.emit(
                "session.retry.scheduled",
                json!({"sessionID": s, "assistantMessageID": "msg_1", "attempt": 1, "at": at,
                    "error": error}),
            );
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            self.emit(
                "session.step.started",
                json!({"sessionID": s, "agent": "build", "assistantMessageID": "msg_1"}),
            );
        }
        if text.contains("[fail]") {
            self.emit(
                "session.step.failed",
                json!({"sessionID": s, "error": {"type": "api", "message": "model exploded"}}),
            );
            self.emit("session.execution.failed", json!({"sessionID": s}));
            return;
        }
        // The turn ends before the permission reply is answered: the answer waits for `go-on`.
        if text.contains("[write late]") {
            self.late_reply.store(true, Ordering::Relaxed);
        }
        if text.contains("[write]") || text.contains("[write late]") || text.contains("[child]") {
            let (tool_sid, call) = if text.contains("[child]") {
                self.emit(
                    "session.created",
                    json!({"sessionID": "ses_child", "parentID": s}),
                );
                ("ses_child".to_owned(), "call_child")
            } else {
                (sid.clone(), "call_1")
            };
            self.tool(&tool_sid, call);
            let decision = self.ask(&tool_sid, call).await;
            if decision == "reject" {
                self.emit(
                    "session.tool.failed",
                    json!({"sessionID": tool_sid, "id": call, "error": {"message": "rejected"}}),
                );
                self.emit(
                    "session.execution.interrupted",
                    json!({"sessionID": s, "reason": "permission"}),
                );
                return;
            }
            self.emit(
                "session.tool.success",
                json!({"sessionID": tool_sid, "id": call,
                       "content": [{"type": "text", "text": "wrote a.txt"}]}),
            );
            if text.contains("[reasons]") {
                reasons();
            }
        }
        if let Some((at, command)) = common::run_in(&text) {
            let (tx, rx) = tokio::sync::oneshot::channel();
            *self.reply.lock().unwrap() = Some(tx);
            let n = self.next.fetch_add(1, Ordering::SeqCst);
            let (call, req) = (format!("call_run_{n}"), format!("per_run_{n}"));
            self.emit(
                "session.tool.input.started",
                json!({"sessionID": s, "id": call, "name": "shell"}),
            );
            let mut input = json!({"command": command, "workdir": at});
            // A script of the agent's, which runs another command.
            if text.contains("[script]") {
                input["code"] = json!("run next.txt");
            }
            self.emit(
                "session.tool.called",
                json!({"sessionID": s, "id": call, "input": input}),
            );
            self.emit(
                "permission.asked",
                json!({"id": req, "sessionID": s, "action": "bash", "resources": [command],
                       "source": {"type": "tool", "id": call}}),
            );
            let _ = rx.await;
            // A subagent counts its calls as the session does.
            if text.contains("[twin]") {
                self.emit(
                    "session.created",
                    json!({"sessionID": "ses_twin", "parentID": s}),
                );
                let (tx, rx) = tokio::sync::oneshot::channel();
                *self.reply.lock().unwrap() = Some(tx);
                self.asks_shell("ses_twin", "per_twin", &call, "rm twin");
                let _ = rx.await;
            }
        }
        // OpenCode's agent changes to the plan one by itself.
        if text.contains("[to plan]") {
            self.emit(
                "session.step.started",
                json!({"sessionID": s, "agent": "plan"}),
            );
        }
        // By a session that nobody was told of.
        if text.contains("[stray]") {
            self.tool("ses_stray", "call_stray");
        }
        say("hi");
        self.emit(
            "session.step.ended",
            json!({"sessionID": s, "finish": "stop", "cost": 0.01,
                   "tokens": {"input": 200, "output": 3, "reasoning": 0,
                              "cache": {"read": 19000, "write": 48}}}),
        );
        self.emit("session.execution.succeeded", json!({"sessionID": s}));
        if text.contains("[goes on]") {
            self.tool(s, "call_after");
        }
    }
}

/// Wait until the file `name` is there.
async fn held_until(name: &str) {
    while !std::path::Path::new(name).exists() {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// Wait for as long as the file `name` is there.
async fn held(name: &str) {
    while std::path::Path::new(name).exists() {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

async fn respond(s: &mut TcpStream, status: u16, body: &Value) {
    let b = body.to_string();
    let head = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        b.len()
    );
    let _ = s.write_all(head.as_bytes()).await;
    let _ = s.write_all(b.as_bytes()).await;
}

/// Bunshn's plugin as the config names it: its folder and options.
fn check_plugin() -> Option<(String, Value)> {
    let config = std::env::var("OPENCODE_CONFIG_CONTENT").unwrap_or_default();
    let config: Value = serde_json::from_str(&config).unwrap_or_default();
    let last = config["plugins"].as_array()?.last()?;
    let package = last["package"].as_str()?.to_owned();
    Some((package, last["options"].clone()))
}

async fn serve(fake: Arc<Fake>, stream: TcpStream) {
    let mut r = BufReader::new(stream);
    let mut line = String::new();
    if r.read_line(&mut line).await.unwrap_or(0) == 0 {
        return;
    }
    let mut parts = line.split_whitespace();
    let (method, path) = (
        parts.next().unwrap_or("").to_owned(),
        parts.next().unwrap_or("").to_owned(),
    );
    let (mut len, mut auth) = (0usize, String::new());
    loop {
        let mut h = String::new();
        if r.read_line(&mut h).await.unwrap_or(0) == 0 || h.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = h.trim().split_once(':') {
            match k.to_ascii_lowercase().as_str() {
                "content-length" => len = v.trim().parse().unwrap_or(0),
                "authorization" => auth = v.trim().to_owned(),
                _ => {}
            }
        }
    }
    let mut body = vec![0; len];
    let _ = r.read_exact(&mut body).await;
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let mut s = r.into_inner();
    if auth != fake.auth {
        respond(&mut s, 401, &json!({"error": "unauthorized"})).await;
        return;
    }
    let seg: Vec<&str> = path
        .split('?')
        .next()
        .unwrap_or("")
        .trim_start_matches("/api/")
        .split('/')
        .collect();
    match (method.as_str(), seg.as_slice()) {
        ("GET", ["event"]) => {
            let mut rx = fake.events.subscribe();
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
            if s.write_all(head.as_bytes()).await.is_err() {
                return;
            }
            let chunk = |data: String| {
                let d = format!("data: {data}\n\n");
                format!("{:x}\r\n{d}\r\n", d.len())
            };
            let hello = chunk(
                json!({"id": "evt_hello", "type": "server.connected", "data": {}}).to_string(),
            );
            let _ = s.write_all(hello.as_bytes()).await;
            while let Ok(ev) = rx.recv().await {
                if s.write_all(chunk(ev).as_bytes()).await.is_err() {
                    return;
                }
            }
        }
        ("GET", ["plugin"]) => {
            let has = |f: &str| std::path::Path::new(f).exists();
            let active = json!({"status": "active"});
            let mut list =
                vec![json!({"id": "opencode.p", "source": {"type": "builtin"}, "state": active})];
            if has("foreign-plugin") {
                list.push(json!({"id": "far", "state": active,
                    "source": {"type": "package", "target": "far-tools@1.0.0"}}));
            }
            if let Some((package, options)) = check_plugin() {
                let failed = if options["record"].is_string() {
                    has("record-fails")
                } else {
                    has("asks-failed")
                };
                let status = if failed { "failed" } else { "active" };
                list.push(json!({"id": "bunshn.asks", "state": {"status": status},
                    "source": {"type": "local", "path": package}}));
            }
            respond(&mut s, 200, &json!({"data": list})).await
        }
        ("GET", ["agent"]) => {
            let agents = json!({"data": [
                {"id": "orchestrator", "name": "orchestrator", "mode": "primary", "hidden": false,
                 "description": "Leads the work"},
                {"id": "plan", "name": "plan", "mode": "primary", "hidden": false},
                {"id": "title", "name": "title", "mode": "primary", "hidden": true},
                {"id": "explorer", "name": "explorer", "mode": "subagent", "hidden": false}]});
            let mut agents = agents;
            // The user's own settings deny the web to it.
            if std::path::Path::new("agent-denies-web").exists() {
                agents["data"][0]["permissions"] = json!([
                    {"action": "*", "resource": "*", "effect": "allow"},
                    {"action": "web?etch", "resource": "*", "effect": "deny"},
                    {"action": "webfetch", "resource": "https://yes.example/*", "effect": "allow"},
                    {"action": "websearch", "resource": "https://no.example/*", "effect": "deny"}]);
            }
            // And what is outside the project, in part or for all.
            for (file, resource) in [("agent-denies-part", "D:/no/*"), ("agent-denies-all", "*")] {
                if std::path::Path::new(file).exists() {
                    agents["data"][0]["permissions"] = json!([
                        {"action": "*", "resource": "*", "effect": "allow"},
                        {"action": "external_directory", "resource": resource, "effect": "deny"}]);
                }
            }
            respond(&mut s, 200, &agents).await
        }
        ("PATCH", ["session", id]) => {
            log(&format!("patch {id} {}", body["permissions"]));
            if std::path::Path::new("patch-fails").exists() {
                return respond(&mut s, 500, &json!({"error": "no"})).await;
            }
            respond(&mut s, 200, &json!({"data": {}})).await
        }
        // A subagent's session of an earlier turn, and one of somebody else.
        ("GET", ["session"]) => {
            let parent = path.split("parentID=").nth(1).unwrap_or_default();
            let parent = parent.split('&').next().unwrap_or_default();
            let list = json!({"data": [{"id": "ses_child", "parentID": parent},
                {"id": "ses_other"}]});
            respond(&mut s, 200, &list).await
        }
        ("GET", ["experimental", "usage", "limits"]) => {
            match common::usage("opencode", "usage_limits.json") {
                Some(u) => respond(&mut s, 200, &u).await,
                None => respond(&mut s, 500, &json!({"error": "no usage for a@b.example"})).await,
            }
        }
        ("GET", ["mcp"]) if std::path::Path::new("no-tool-servers").exists() => {
            let list = json!({"data": [{"name": "bunshn", "status": {"status": "connected"}}]});
            respond(&mut s, 200, &list).await
        }
        ("GET", ["mcp"]) => {
            let list = json!({"data": [
                {"name": "bad", "status": {"status": "failed", "error": "Connection closed"}},
                {"name": "good", "status": {"status": "connected"}}]});
            respond(&mut s, 200, &list).await
        }
        ("POST", ["session", id, "compact"]) => {
            log(&format!("compact {id} {body}"));
            respond(&mut s, 200, &json!({"data": {"id": "msg_c"}})).await;
            let about = json!({"sessionID": id, "reason": "manual", "text": "Summary"});
            fake.emit("session.compaction.started", about.clone());
            fake.emit("session.compaction.ended", about);
        }
        ("GET", ["model"]) => {
            let models = json!({"data": [{"id": "glm-5.3-flash", "providerID": "opencode-go",
                "name": "GLM-5.3 Flash", "limit": {"context": 1048576},
                "variants": [{"id": "low"}, {"id": "high"}]},
                {"id": "astra", "providerID": "opencode-go", "name": "Astra",
                "variants": [{"id": "high"}, {"id": "max"}, {"id": "persistent"}]},
                {"id": "nano", "providerID": "opencode-go", "name": "Nano", "variants": []}]});
            respond(&mut s, 200, &models).await
        }
        ("POST", ["session"]) => {
            log(&format!("create {body}"));
            let sessions = common::shared("fake-opencode.sessions");
            let known = std::fs::read_to_string(&sessions).unwrap_or_default();
            let id = format!("ses_fake{}", known.lines().count() + 1);
            let dir = body["location"]["directory"].as_str().unwrap_or_default();
            common::append(&sessions, &format!("{id}\t{dir}"));
            let agent = body["agent"].as_str().unwrap_or("orchestrator");
            let model = if body["model"].is_object() {
                body["model"].clone()
            } else {
                json!({"providerID": "opencode-go", "id": "glm-5.3-flash"})
            };
            respond(
                &mut s,
                200,
                &json!({"data": {"id": id, "agent": agent, "model": model}}),
            )
            .await
        }
        ("GET", ["session", id]) => {
            let sessions = common::shared("fake-opencode.sessions");
            let dir = common::session_dir(&sessions, id);
            if let Some(dir) = dir.filter(|_| !common::forgets(".")) {
                log(&format!("resume {id}"));
                let model = json!({"providerID": "opencode-go", "id": "glm-5.3-flash"});
                respond(
                    &mut s,
                    200,
                    &json!({"data": {"id": id, "agent": "orchestrator", "model": model,
                        "location": {"directory": dir}}}),
                )
                .await
            } else {
                respond(&mut s, 404, &json!({"error": "not found"})).await
            }
        }
        ("POST", ["session", id, "move"]) => {
            log(&format!("move {id} {body}"));
            // With this file it says yes and stays where it is.
            if !std::path::Path::new("fake-stays").exists() {
                let dir = body["directory"].as_str().unwrap_or_default();
                let sessions = common::shared("fake-opencode.sessions");
                common::append(&sessions, &format!("{id}\t{dir}"));
            }
            respond(&mut s, 200, &json!({"data": {}})).await
        }
        ("POST", ["session", id, what @ ("agent" | "model")]) => {
            log(&format!("{what} {id} {body}"));
            respond(&mut s, 200, &json!({"data": {}})).await
        }
        ("POST", ["session", id, "prompt"]) => {
            log(&format!("prompt {id} {body}"));
            let text = body["text"].as_str().unwrap_or_default();
            if body["delivery"] != "steer" {
                held("hold-prompt").await;
                if text.contains("[lost]") {
                    return respond(&mut s, 500, &json!({"error": "lost"})).await;
                }
                if text.contains("[late]") {
                    // A Stop that found nothing to stop.
                    let stop = fake.interrupt.notified();
                    let _ = tokio::time::timeout(std::time::Duration::ZERO, stop).await;
                }
            } else if text.contains("[refuse]") {
                fake.steered.notify_one();
                fake.ended.notified().await;
                // The end of the execution is on another connection: let it arrive first.
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                return respond(&mut s, 500, &json!({"error": "refused"})).await;
            }
            respond(&mut s, 200, &json!({"data": {"id": "msg_u"}})).await;
            if body["delivery"] == "steer" {
                *fake.steer.lock().unwrap() = body["id"].as_str().unwrap_or_default().to_owned();
                fake.steered.notify_one();
                return;
            }
            let text = body["text"].as_str().unwrap_or_default().to_owned();
            let (f, id) = (fake.clone(), (*id).to_owned());
            tokio::spawn(async move { f.run(id, text).await });
        }
        ("DELETE", ["session", _, "inbox", item]) => {
            log(&format!("cancel {item}"));
            respond(&mut s, 200, &json!({"data": true})).await
        }
        ("POST", ["session", id, "interrupt"]) => {
            log(&format!("interrupt {id}"));
            fake.interrupt.notify_one();
            respond(&mut s, 200, &json!({"interrupted": true})).await
        }
        ("POST", ["session", sid, "permission", req, "reply"]) => {
            log(&format!("reply {sid} {req} {}", body["decision"]));
            if std::path::Path::new("reply-gone").exists() {
                return respond(&mut s, 404, &json!({"_tag": "PermissionNotFoundError"})).await;
            }
            if std::path::Path::new("reply-broken").exists() {
                return respond(&mut s, 500, &json!({"error": "busy"})).await;
            }
            let about = json!({"sessionID": sid, "requestID": req, "reply": body["decision"]});
            fake.emit("permission.replied", about);
            if let Some(tx) = fake.reply.lock().unwrap().take() {
                let _ = tx.send(body["decision"].as_str().unwrap_or_default().to_owned());
            }
            if fake.late_reply.swap(false, Ordering::Relaxed) {
                while !std::path::Path::new("go-on").exists() {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                if std::path::Path::new("reply-fails").exists() {
                    return respond(&mut s, 500, &json!({"error": "gone"})).await;
                }
            }
            respond(&mut s, 200, &json!({"data": true})).await
        }
        ("GET", ["skill"]) if std::path::Path::new("no-list").exists() => {
            // It does not answer.
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        }
        ("GET", ["command"]) if std::path::Path::new("hold-commands").exists() => {
            log("commands");
            held("hold-commands").await;
            respond(&mut s, 200, &json!({"data": []})).await
        }
        ("GET", ["skill"] | ["command"]) => respond(&mut s, 200, &json!({"data": []})).await,
        _ => {
            respond(
                &mut s,
                404,
                &json!({"error": format!("no route {method} {path}")}),
            )
            .await
        }
    }
}

fn base64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in input.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            out.push(if i <= c.len() {
                T[(n >> (18 - 6 * i)) as usize & 63] as char
            } else {
                '='
            });
        }
    }
    out
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Some((text, usd)) = common::judges("fake-opencode.log") {
        println!("{}", json!({"type": "step_start", "part": {}}));
        println!(
            "{}",
            json!({"type": "text", "part": {"type": "text", "text": text}})
        );
        let tokens = json!({"input": 100, "output": 5, "cache": {"read": 10, "write": 0}});
        let part = json!({"type": "step-finish", "cost": usd, "tokens": tokens});
        println!("{}", json!({"type": "step_finish", "part": part}));
        return;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    log(&format!("args: {}", args.join(" ")));
    log(&format!(
        "config: {}",
        std::env::var("OPENCODE_CONFIG_CONTENT").unwrap_or_default()
    ));
    let closed = |name: &str| std::env::var(name).is_ok_and(|v| v == "1");
    let closed =
        closed("OPENCODE_CONFIG_PROJECT_DISABLE") && closed("OPENCODE_DISABLE_PROJECT_CONFIG");
    log(&format!(
        "project: {}",
        if closed { "closed" } else { "open" }
    ));
    let watch = [
        "OPENCODE_FILEWATCHER_DISABLE",
        "OPENCODE_DISABLE_FILEWATCHER",
    ];
    let watch = watch.map(|name| std::env::var(name).unwrap_or_default());
    log(&format!("watch off: {}", watch.join(",")));
    if args.first().map(String::as_str) == Some("--version") {
        println!("0.0.0-fake");
        return;
    }
    let port = args
        .iter()
        .position(|a| a == "--port")
        .and_then(|i| args.get(i + 1))
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(4096);
    let password = std::env::var("OPENCODE_SERVER_PASSWORD").unwrap_or_default();
    if common::hangs() {
        common::hang("fake-opencode.log");
    }
    // A start to record its tools: what it got, then the record.
    let record = check_plugin().and_then(|(_, o)| o["record"].as_str().map(str::to_owned));
    if let Some(record) = record {
        let set = std::env::var("OPENCODE_CONFIG_DIR").unwrap_or_default();
        let empty = std::fs::read_dir(&set).is_ok_and(|mut d| d.next().is_none());
        let own = std::env::var_os("OPENCODE_CONFIG").is_some();
        log(&format!(
            "record: empty config folder {empty}, own config {own}"
        ));
        if !std::path::Path::new("record-fails").exists() {
            std::fs::write(record, r#"{"read":"h1","shell":"h2"}"#).unwrap();
        }
    }
    let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    println!("opencode server listening on http://127.0.0.1:{port}");
    let fake = Arc::new(Fake {
        auth: format!(
            "Basic {}",
            base64(format!("opencode:{password}").as_bytes())
        ),
        events: broadcast::channel(256).0,
        next: AtomicU64::new(1),
        reply: Mutex::new(None),
        late_reply: AtomicBool::new(false),
        rounds: AtomicU64::new(0),
        interrupt: Notify::new(),
        steer: Mutex::default(),
        steered: Notify::new(),
        ended: Notify::new(),
    });
    while let Ok((stream, _)) = listener.accept().await {
        tokio::spawn(serve(fake.clone(), stream));
    }
}
