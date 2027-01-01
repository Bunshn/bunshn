//! Fake `codex app-server` for the integration tests.
//!
//! Replays the transcripts in `tests/fixtures/codex`, picking the scenario from a tag in the
//! prompt: `[allow]`, `[deny]`, `[edit_deny]`, `[question]`, `[ask]` (async questions), `[cancel]`, `[hang]` (ignores `turn/interrupt`;
//! the thread's next turn first gets late events of it, an approval request among them),
//! `[hang_approval]` (the same with an approval left open), `[fail]` or `[crash]`, any of them a second late with `[slow]`; anything else
//! is a plain text turn, after which `[after]` asks for an approval and an answer, and in which
//! `[left]` starts a command that goes on after the turn and
//! `[left_ends]` ends it. `[agent asks]` has an agent below ask for a command and one below that
//! for a file change, `[agent left]` ends the turn with the agent's request open, `[agent withdraws]` takes the
//! request back, `[agent hangs]` is `[hang]` with an agent, and `[stranger]` has a thread ask that
//! nobody named. `[helpers]` has two agents at work, one of which goes on after the turn until there
//! is a file `go-on`. `[agent done]` has an
//! agent that stays loaded, `[agent unloads]` one that Codex unloads, `[agent reused]` uses the first
//! one again, and `[agent late]` starts one once there is a file `go-on`. With a file `keep-agents`
//! agents cannot be ended. In a transcript, `< ` lines are sent to the client and `> ` lines are
//! points where the real exchange waited for the client (an approval answer or
//! `turn/interrupt`). One process serves every thread, like the real app-server, so what the
//! client sends is appended to `fake-codex.log` in the working directory of the thread it
//! concerns. A goal (`thread/goal/set`) begins a turn of its own for every round, as Codex 0.180
//! does (`Fake::rounds`); `[own goal]` has the model set one itself, `[unseen goal]` begins a round
//! after the turn, of a goal that was never told.
//! With a file `hang-start` there, that thread is never opened, with `slow-start` a new one late,
//! and with `hold-start` once that file is gone. `hold-resume` is the same for one that is resumed.

use std::{collections::HashMap, fs, path::PathBuf};

use serde_json::{Value, json};

#[allow(dead_code)]
#[path = "common.rs"]
mod common;
use common::{next_msg, send};

fn log(cwd: &str, line: &str) {
    common::append(PathBuf::from(cwd).join("fake-codex.log"), line);
}

/// An agent below a thread, as Codex 0.180 has it.
struct Agent {
    cwd: String,
    loaded: bool,
    /// It cannot be archived again, also when it was used since.
    archived: bool,
    /// The agent above it, if any: ended with that one.
    above: Option<String>,
}

struct Fake {
    stdin: std::sync::mpsc::Receiver<Value>,
    /// Codex thread id -> cwd.
    threads: HashMap<String, String>,
    next: u32,
    /// How often it was asked for its settings.
    reads: u32,
    /// Codex thread -> its `[hang]` turn, which still has late events to send.
    hung: HashMap<String, String>,
    /// Codex thread -> its goal.
    goals: HashMap<String, Value>,
    /// Codex thread id -> agent.
    agents: std::collections::BTreeMap<String, Agent>,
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
                let Ok(m) = self.stdin.recv() else {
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

    fn goal_news(&self, thread: &str) {
        let goal = &self.goals[thread];
        send(&json!({"method": "thread/goal/updated",
            "params": {"threadId": thread, "turnId": null, "goal": goal}}));
    }

    /// Answer what the client says of the goal; false when it said something else.
    fn goal_request(&mut self, m: &Value) -> bool {
        let (id, p) = (&m["id"], &m["params"]);
        let thread = p["threadId"].as_str().unwrap_or_default().to_owned();
        let cwd = self.threads.get(&thread).cloned().unwrap_or_default();
        match m["method"].as_str().unwrap_or_default() {
            "thread/goal/set" => {
                log(&cwd, &format!("goal set {p}"));
                let goal = self
                    .goals
                    .entry(thread.clone())
                    .or_insert(json!({"tokensUsed": 0}));
                for k in ["objective", "tokenBudget", "status"] {
                    if !p[k].is_null() {
                        goal[k] = p[k].clone();
                    }
                }
                let goal = goal.clone();
                self.reply(id, json!({"goal": goal}));
                self.goal_news(&thread);
            }
            "thread/goal/clear" => {
                log(&cwd, "goal clear");
                let had = self.goals.remove(&thread).is_some();
                self.reply(id, json!({"cleared": had}));
            }
            _ => return false,
        }
        true
    }

    /// The turn `turn` and, for as long as the goal is active, those Codex begins after it. Each
    /// uses 1,000 new tokens and 50,000 from the cache. `[met N]`, `[blocked N]`: how round N ends.
    /// `[hold N]` stays in round N until it is stopped.
    fn rounds(&mut self, thread: &str, first: &str, cwd: &str, text: &str) {
        let tag = |name: &str| -> Option<u32> {
            let rest = text.split_once(&format!("[{name} "))?.1;
            rest.split_once(']')?.0.parse().ok()
        };
        let say = |method: &str, mut p: Value| {
            p["threadId"] = json!(thread);
            send(&json!({"method": method, "params": p}));
        };
        let mut turn = first.to_owned();
        for round in 1.. {
            assert!(round < 60, "Bunshn is to stop it long before");
            log(cwd, &format!("round {round}"));
            say(
                "turn/started",
                json!({"turn": {"id": turn, "status": "inProgress"}}),
            );
            // The client gives the goal in the first round, and pauses it in the last.
            let mut stopped = false;
            // It may clear one that the model set, before the round ends.
            let mut given = false;
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
            while (round == 1 && !given)
                || tag("hold") == Some(round)
                || std::time::Instant::now() < deadline
            {
                given |= self.goals.contains_key(thread);
                let Some(m) = self.next_within(std::time::Duration::from_millis(50)) else {
                    continue;
                };
                if m["method"] == "turn/interrupt" && m["params"]["turnId"] != turn {
                    log(cwd, "another turn interrupted");
                    send(&json!({"id": m["id"], "error": {"code": -32600,
                        "message": "expected another active turn id"}}));
                    continue;
                }
                if m["method"] == "turn/interrupt" {
                    log(cwd, "goal interrupted");
                    self.reply(&m["id"], json!({}));
                    stopped = true;
                    break;
                }
                if !self.goal_request(&m) && !m["id"].is_null() {
                    self.reply(&m["id"], json!({}));
                }
            }
            let item = json!({"type": "commandExecution", "id": format!("exec_{round}"),
                "command": "ls", "cwd": ".", "status": "completed"});
            say("item/started", json!({"turnId": turn, "item": item}));
            say("item/completed", json!({"turnId": turn, "item": item}));
            say(
                "thread/tokenUsage/updated",
                json!({"turnId": turn, "tokenUsage": {"last":
                {"inputTokens": 50_900, "cachedInputTokens": 50_000, "outputTokens": 100,
                 "totalTokens": 51_000}, "modelContextWindow": 200_000}}),
            );
            if let Some(g) = self.goals.get_mut(thread) {
                let used = g["tokensUsed"].as_u64().unwrap() + 1000;
                g["tokensUsed"] = json!(used);
                if tag("met") == Some(round) {
                    g["status"] = json!("complete");
                } else if tag("blocked") == Some(round) {
                    g["status"] = json!("blocked");
                } else if g["status"] == "active"
                    && g["tokenBudget"].as_u64().is_some_and(|b| used >= b)
                {
                    g["status"] = json!("budgetLimited");
                }
                self.goal_news(thread);
            }
            let status = if stopped { "interrupted" } else { "completed" };
            say(
                "turn/completed",
                json!({"turn": {"id": turn, "status": status, "error": null}}),
            );
            if stopped
                || self
                    .goals
                    .get(thread)
                    .is_none_or(|g| g["status"] != "active")
            {
                return;
            }
            self.next += 1;
            turn = format!("turn_fake{}", self.next);
        }
    }

    /// Requests of agents below, as Codex 0.180 sends them: under the agent's own thread, which
    /// only `subAgentActivity` above it has named.
    fn agent_asks(&mut self, thread: &str, turn: &str, cwd: &str, text: &str) {
        let change = |thread: &str, path: &str| {
            json!({"threadId": thread, "turnId": turn, "item":
                {"type": "fileChange", "id": "below_edit", "status": "inProgress",
                "changes": [{"path": path, "kind": {"type": "add"}, "diff": "ok"}]}})
        };
        let started = |above: &str, below: &str| {
            send(
                &json!({"method": "item/started", "params": {"threadId": above, "turnId": turn,
                "item": {"type": "subAgentActivity", "id": format!("start_{below}"),
                    "kind": "started", "agentThreadId": below}}}),
            );
        };
        let (child, grandchild) = (format!("child_{turn}"), format!("grandchild_{turn}"));
        let done = || {
            send(
                &json!({"method": "turn/completed", "params": {"threadId": thread,
                "turn": {"id": turn, "status": "completed", "error": null}}}),
            );
        };
        if text.contains("[agent reused]") {
            let (id, a) = self.agents.iter_mut().next().expect("an agent");
            a.loaded = true;
            started(thread, id);
            return done();
        }
        while text.contains("[agent late]") && !PathBuf::from(cwd).join("go-on").exists() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let agent = |loaded| Agent {
            cwd: cwd.to_owned(),
            loaded,
            archived: false,
            above: None,
        };
        let unloads = text.contains("[agent unloads]");
        self.agents.insert(child.clone(), agent(!unloads));
        log(cwd, &format!("agent {child}"));
        started(thread, &child);
        if unloads || text.contains("[agent done]") || text.contains("[agent late]") {
            return done();
        }
        if text.contains("[agent hangs]") {
            self.hung.insert(thread.to_owned(), turn.to_owned());
            return;
        }
        let ask = format!("child_ask_{turn}");
        self.asked.insert(ask.clone(), cwd.to_owned());
        send(&approval(&ask, &child, "turn_child"));
        if text.contains("[agent withdraws]") {
            send(&json!({"method": "serverRequest/resolved",
                "params": {"threadId": child, "requestId": ask}}));
        }
        if text.contains("[agent asks]") {
            self.answered(&ask);
            started(&child, &grandchild);
            let mut below = agent(true);
            below.above = Some(child.clone());
            self.agents.insert(grandchild.clone(), below);
            // It writes to the thread above it.
            started(&child, thread);
            // Others have an item with the same id.
            for method in ["item/started", "item/completed"] {
                send(&json!({"method": method, "params": change(thread, "own.txt")}));
            }
            send(&json!({"method": "item/started", "params": change(&grandchild, "below.txt")}));
            send(&json!({"method": "item/started", "params": change(&child, "child.txt")}));
            let at = json!({"threadId": grandchild, "turnId": "turn_grandchild"});
            let ask = format!("grandchild_ask_{turn}");
            self.asked.insert(ask.clone(), cwd.to_owned());
            let mut p = at;
            p["itemId"] = json!("below_edit");
            send(&json!({"method": "item/fileChange/requestApproval", "id": ask, "params": p}));
            self.answered(&ask);
            // The end of an agent's turn is not that of the thread.
            send(
                &json!({"method": "turn/completed", "params": {"threadId": child,
                "turn": {"id": "turn_child", "status": "failed", "error": null}}}),
            );
        }
        done();
    }

    /// Wait for the client's answer to our request `ask`.
    fn answered(&mut self, ask: &str) {
        while self.asked.contains_key(ask) {
            let Ok(m) = self.stdin.recv() else {
                return;
            };
            if !self.log_answer(&m) {
                self.agent_request(&m);
            }
        }
    }

    /// `thread/archive`, `thread/delete` and `thread/loaded/list`, as Codex 0.180 answers them.
    fn agent_request(&mut self, m: &Value) -> bool {
        let id = m["params"]["threadId"].as_str().unwrap_or_default();
        let method = m["method"].as_str().unwrap_or_default();
        match method {
            // Its own thread ends with that, and stays to be resumed.
            "thread/archive" if self.threads.contains_key(id) => {
                let cwd = self.threads.remove(id).unwrap_or_default();
                log(&cwd, &format!("ended {id}"));
                self.reply(&m["id"], json!({}));
            }
            "thread/unarchive" => self.reply(&m["id"], json!({})),
            "thread/archive" | "thread/delete" => {
                let archive = method == "thread/archive";
                let found = self.agents.get(id).filter(|a| {
                    !(archive && a.archived || PathBuf::from(&a.cwd).join("keep-agents").exists())
                });
                if found.is_none() {
                    send(&json!({"id": m["id"], "error": {"code": -32600,
                        "message": format!("no rollout found for thread id {id}")}}));
                    return true;
                }
                let (word, news) = if archive {
                    ("archive", "thread/archived")
                } else {
                    ("delete", "thread/deleted")
                };
                let mut ended = Vec::new();
                for (k, a) in &mut self.agents {
                    if k == id || a.above.as_deref() == Some(id) && !a.archived {
                        log(&a.cwd, &format!("{word} {k}"));
                        (a.loaded, a.archived) = (false, true);
                        ended.push(k.clone());
                    }
                }
                // After the log, which a test reads once the client has the answer.
                self.reply(&m["id"], json!({}));
                for k in ended {
                    send(&json!({"method": news, "params": {"threadId": k}}));
                    if !archive {
                        self.agents.remove(&k);
                    }
                }
            }
            "thread/loaded/list" => {
                let agents = self.agents.iter().filter(|(_, a)| a.loaded);
                let all: Vec<_> = agents
                    .map(|(id, _)| id)
                    .chain(self.threads.keys())
                    .collect();
                self.reply(&m["id"], json!({"data": all, "nextCursor": null}));
            }
            _ => return false,
        }
        true
    }

    fn log_answer(&mut self, m: &Value) -> bool {
        let key = m["id"].as_str().unwrap_or_default();
        let Some(cwd) = self.asked.remove(key) else {
            return false;
        };
        if !m["error"].is_null() {
            log(&cwd, &format!("answer {key}: {}", m["error"]["code"]));
            return true;
        }
        let result = &m["result"];
        let said = if result["answers"].is_null() {
            &result["decision"]
        } else {
            &result["answers"]
        };
        log(&cwd, &format!("answer {key}: {said}"));
        true
    }

    /// The client's next message, if one comes in time.
    fn next_within(&mut self, wait: std::time::Duration) -> Option<Value> {
        self.stdin.recv_timeout(wait).ok()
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
        stdin: {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut stdin = std::io::stdin().lock();
                while let Some(m) = next_msg(&mut stdin) {
                    if tx.send(m).is_err() {
                        return;
                    }
                }
            });
            rx
        },
        threads: HashMap::new(),
        next: 0,
        reads: 0,
        hung: HashMap::new(),
        goals: HashMap::new(),
        asked: HashMap::new(),
        agents: std::collections::BTreeMap::new(),
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let pid = std::process::id();
    while let Ok(m) = fake.stdin.recv() {
        if fake.goal_request(&m) || fake.agent_request(&m) {
            continue;
        }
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
                if PathBuf::from(cwd).join("slow-start").exists() {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
                while PathBuf::from(cwd).join("hold-start").exists() {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                fake.open(&id, thread, p);
            }
            "skills/list" => {
                // The rows of the folder's own file.
                let cwd = PathBuf::from(p["cwds"][0].as_str().unwrap_or("."));
                log(&cwd.to_string_lossy(), "asked for skills");
                if cwd.join("no-list").exists() {
                    continue;
                }
                while cwd.join("hold-list").exists() {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                let rows = std::fs::read_to_string(cwd.join("fake-codex-skills.json"));
                let rows: serde_json::Value = rows
                    .ok()
                    .and_then(|r| serde_json::from_str(&r).ok())
                    .unwrap_or_else(|| json!([]));
                send(&json!({"id": id, "result": {"data": [{"skills": rows}]}}));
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
                let holds = fake.goals.contains_key(&thread);
                log(cwd, &format!("resume {thread} {p}{}", if holds { " LOOSE" } else { "" }));
                while PathBuf::from(cwd).join("hold-resume").exists() {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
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
                log(&cwd, &format!("config reads {}", fake.reads));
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
                let named = json!({"turn": {"id": turn, "items": [], "status": "inProgress", "error": null}});
                // The turn is over before its client has read which one it is.
                let early = text.contains("[early]");
                if !early {
                    fake.reply(&id, named.clone());
                }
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
                if text.contains("[own goal]") {
                    // The model's tool, while the turn runs; another turn follows it.
                    let own = json!({"objective": "mine", "status": "active", "tokensUsed": 0});
                    fake.goals.insert(thread.clone(), own);
                    fake.goal_news(&thread);
                    fake.rounds(&thread, &turn, &cwd, "");
                    continue;
                }
                if text.contains("[unseen goal]") {
                    // A round begins that the client knows nothing of: its turn is over.
                    fake.play("text_turn", &thread, &turn, &cwd);
                    let goal = json!({"objective": "unseen", "status": "active", "tokensUsed": 0});
                    fake.goals.insert(thread.clone(), goal);
                    fake.next += 1;
                    let turn = format!("turn_fake{}", fake.next);
                    fake.rounds(&thread, &turn, &cwd, "[hold 1]");
                    continue;
                }
                // Two agents; the second ends once there is a file `go-on`, after the turn.
                if text.contains("[helpers]") {
                    fake.play("helpers", &thread, &turn, &cwd);
                    while !PathBuf::from(&cwd).join("go-on").exists() {
                        if PathBuf::from(&cwd).join("die").exists() {
                            std::process::exit(1);
                        }
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    fake.play("helpers_late", &thread, &turn, &cwd);
                    continue;
                }
                if text.contains("[agent ") {
                    fake.agent_asks(&thread, &turn, &cwd, &text);
                    continue;
                }
                if text.contains("[stranger]") {
                    fake.asked.insert("stranger_ask".to_owned(), cwd.clone());
                    send(&approval("stranger_ask", "nobody", &turn));
                    fake.answered("stranger_ask");
                }
                if let Some((at, command)) = common::run_in(&text) {
                    let rid = format!("run_{turn}");
                    fake.asked.insert(rid.clone(), cwd.clone());
                    let mut ask = approval(&rid, &thread, &turn);
                    ask["params"]["command"] = json!(command);
                    ask["params"]["cwd"] = json!(PathBuf::from(&cwd).join(at));
                    ask["params"]["environmentId"] = json!("local");
                    ask["params"]["availableDecisions"] = json!(["accept", "cancel"]);
                    send(&ask);
                    fake.answered(&rid);
                }
                if text.contains("[rounds]") {
                    fake.rounds(&thread, &turn, &cwd, &text);
                    continue;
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
                // The model fails in the middle of a thought, and is asked again after a while.
                if text.contains("[breaks]") {
                    for (method, mut params) in [
                        ("item/started", json!({"item": {"type": "reasoning", "id": "rs_1"}})),
                        (
                            "error",
                            json!({"willRetry": true, "error": {"message": "overloaded"}}),
                        ),
                    ] {
                        params["threadId"] = json!(thread);
                        params["turnId"] = json!(turn);
                        send(&json!({"method": method, "params": params}));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2000));
                }
                if text.contains("[slow]") {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
                fake.play(name, &thread, &turn, &cwd);
                if early {
                    fake.reply(&id, named);
                    std::thread::sleep(std::time::Duration::from_millis(300));
                }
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
                fake.reads += 1;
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
            "thread/inject_items" => {
                let thread = p["threadId"].as_str().unwrap_or_default();
                let cwd = fake.threads.get(thread).cloned().unwrap_or_default();
                log(&cwd, &format!("inject {}", p["items"]));
                fake.reply(&id, json!({}));
            }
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
                fake.log_answer(&m);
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
