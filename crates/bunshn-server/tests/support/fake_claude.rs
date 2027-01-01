//! Fake `claude` CLI for the integration tests.
//!
//! Replays the transcripts in `tests/fixtures/claude` over the stream-json protocol, picking
//! the scenario from a tag in the user's prompt: `[text]`, `[tool]`, `[todo]`, `[allow]`, `[deny]`,
//! `[question]`, `[slow]`, `[steer]` (`[steer twice]`: reads one message and then takes a second
//! one, `[steer lost]`: reads none), `[hang]` (ignores the interrupt), `[resume]`, `[crash]`,
//! `[crash-after-approval]` (fails the turn once the approval is answered), `[timer]` (sets itself
//! one for in an hour), `[timer off]`, `[wakeup]` (`ScheduleWakeup`, in an hour), `[wakeup off]`,
//! `[command]` (leaves one running), `[command ends]`, `[command then]` (leaves one running and
//! replies again once there is `go-on`), `[commands]`
//! (three in a row, each ending with `go-on-N`), `[agent]`
//! (leaves one at work), `[agent asks]` (which asks something), `[agent late]` (whose result comes
//! late), `[plan]` (goes into plan mode by itself), `[long]` (a reply of over 17,000 characters)
//! `[below]` (an agent of its own reads a web page first), `[helpers]` (two sub-agents at once),
//! `[run FOLDER|COMMAND]` (a command that asks first),
//! `[nested]` (a sub-agent with one of its own)
//! or `[behind]` (the prompt waits behind a reply of its own). The agent ends and the timer
//! goes off once there is a `go-on` file; with `go-silent` the agent ends without a word.
//! `[fs write a.txt=hi; rm b; mv a b; bin c]` also changes files
//! in the working directory first. Everything it receives that matters (argv, control
//! messages) is appended to `fake-claude.log` in its working directory (or `$FAKE_CLAUDE_LOG`).
//! `/goal` works in rounds (`Fake::goal`) and leaves a file `fake-goal` for as long as the session
//! holds the goal: any other prompt then goes on with it (`LOOSE`), as the real one does.
//! Started with `--prompt-suggestions` it suggests a prompt after each reply.
//! With a `fake-claude-forget` file in the working directory, `--resume` fails as for a
//! session Claude no longer has (as an error result line instead when the file holds
//! `result`). Started without a session (a probe) it answers `initialize`
//! control requests from `initialize.ndjson`, `get_usage` and `get_settings` ones, and nothing else;
//! one with the project's settings not for as long as there is a `hold-open-list` file.

use std::{
    fs,
    io::{BufRead, Write},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serde_json::{Value, json};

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

/// What Claude says when its permission mode is another one.
fn status_line() -> String {
    let mode = MODE.lock().unwrap().clone();
    json!({"type": "system", "subtype": "status", "status": null, "permissionMode": mode})
        .to_string()
}

/// The text turn, with `line` in it.
fn text_turn_with(line: &str) -> Vec<String> {
    let mut lines = fixture("text_turn");
    lines.insert(1, line.to_owned());
    lines
}

fn emit(session_id: &str, lines: &[String]) {
    let recorded = lines.iter().find_map(|l| {
        serde_json::from_str::<Value>(l).ok()?["session_id"]
            .as_str()
            .map(str::to_owned)
    });
    let mode = format!("\"permissionMode\":\"{}\"", MODE.lock().unwrap());
    let mut out = std::io::stdout().lock();
    for l in lines {
        let l = &l
            .replace("\"permissionMode\":\"default\"", &mode)
            .replace("\"permissionMode\":\"acceptEdits\"", &mode);
        let l = match &recorded {
            Some(r) => l.replace(r, session_id),
            None => l.clone(),
        };
        writeln!(out, "{l}").unwrap();
    }
    out.flush().unwrap();
}

/// The permission mode, from the arguments or set since.
static MODE: Mutex<String> = Mutex::new(String::new());

struct Fake {
    session_id: String,
    stdin: std::io::StdinLock<'static>,
    /// The agent at work in the background, and whether it was stopped.
    agent: Option<Arc<AtomicBool>>,
    /// What `initialize` asked to be told of before a command.
    hook: Option<Value>,
}

impl Fake {
    fn emit(&self, lines: &[String]) {
        emit(&self.session_id, lines);
    }

    /// Read stdin until a message of `kind` arrives; `None` on EOF.
    fn wait_for(&mut self, kind: &str) -> Option<Value> {
        let mut line = String::new();
        loop {
            line.clear();
            if self.stdin.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if v["request"]["subtype"] == "set_permission_mode" {
                log(&format!("control_request: {}", line.trim()));
                *MODE.lock().unwrap() = v["request"]["mode"].as_str().unwrap().to_owned();
                let done = json!({"type": "control_response", "response": {"subtype": "success",
                    "request_id": v["request_id"], "response": {"mode": v["request"]["mode"]}}});
                self.emit(&[done.to_string(), status_line()]);
                continue;
            }
            if v["request"]["subtype"] == "initialize" && !v["request"]["hooks"].is_null() {
                let hooks = &v["request"]["hooks"]["PreToolUse"][0];
                assert_eq!(hooks["matcher"], "Bash|PowerShell");
                self.hook = Some(hooks["hookCallbackIds"][0].clone());
                let done = json!({"type": "control_response", "response": {"subtype": "success",
                    "request_id": v["request_id"], "response": {}}});
                self.emit(&[done.to_string()]);
                continue;
            }
            if v["request"]["subtype"] == "get_usage" {
                let id = &v["request_id"];
                let r = match common::usage("claude", "usage.json") {
                    Some(u) => json!({"subtype": "success", "request_id": id, "response": u}),
                    None => {
                        json!({"subtype": "error", "request_id": id, "error": "no usage for a@b.example"})
                    }
                };
                self.emit(&[json!({"type": "control_response", "response": r}).to_string()]);
                continue;
            }
            if v["request"]["subtype"] == "get_settings" {
                // `fake-settings.json` has what it applies.
                let applied = fs::read_to_string("fake-settings.json").unwrap_or("{}".into());
                let applied: Value = serde_json::from_str(&applied).unwrap();
                let done = json!({"type": "control_response", "response": {"subtype": "success",
                    "request_id": v["request_id"], "response": applied}});
                self.emit(&[done.to_string()]);
                continue;
            }
            if v["type"] == kind {
                log(&format!("{kind}: {}", line.trim()));
                return Some(v);
            }
            if v["type"] == "control_response" {
                log(&format!("control_response: {}", line.trim()));
            }
            if v["type"] == "user" {
                log(&format!("meanwhile: {}", line.trim()));
            }
            if v["request"]["subtype"] == "mcp_status" {
                log("mcp_status");
                // As Claude 2.1.355 answers.
                let done = json!({"type": "control_response", "response": {"subtype": "success",
                    "request_id": v["request_id"], "response": {"mcpServers": [
                        {"name": "good", "status": "connected", "tools": [{"name": "a"}, {"name": "b"}]},
                        {"name": "bad", "status": "failed", "error": "Connection closed"}]}}});
                self.emit(&[done.to_string()]);
            }
            if v["request"]["subtype"] == "reload_skills" {
                log("reload_skills");
                // As Claude 2.1.358 answers; `fake-skills.json` has its rows.
                let rows = fs::read_to_string("fake-skills.json").unwrap_or("[]".into());
                let rows: Value = serde_json::from_str(&rows).unwrap();
                let done = json!({"type": "control_response", "response": {"subtype": "success",
                    "request_id": v["request_id"], "response": {"skills": rows}}});
                self.emit(&[done.to_string()]);
            }
            if v["request"]["subtype"] == "interrupt"
                && let Some(stopped) = self.agent.take()
            {
                stopped.store(true, Ordering::Relaxed);
                self.agent_stopped(&v["request_id"]);
            }
        }
    }

    /// `lines` up to their first result. The rest is what Claude does by itself after that.
    fn goes_on(&mut self, lines: &[String], late: bool) {
        let at = lines.iter().position(|l| l.contains("\"result\"")).unwrap();
        self.emit(&lines[..at]);
        if late {
            std::thread::sleep(Duration::from_millis(500));
        }
        self.emit(&lines[at..=at]);
        let (session, mut rest) = (self.session_id.clone(), lines[at + 1..].to_vec());
        let stopped = Arc::new(AtomicBool::new(false));
        self.agent = Some(stopped.clone());
        std::thread::spawn(move || {
            while !Path::new("go-on").exists() {
                if Path::new("go-silent").exists() {
                    let gone = rest.iter().position(|l| l.contains("\"tasks\":[]"));
                    rest.truncate(gone.unwrap() + 1);
                    break;
                }
                agent_writes(&session);
                std::thread::sleep(Duration::from_millis(20));
            }
            if !stopped.load(Ordering::Relaxed) {
                emit(&session, &rest);
            }
        });
    }

    /// A reply that leaves a command running; once there is `go-on`, another one about it.
    fn command_then(&mut self) {
        let mut lines = text_turn_with(
            r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_type":"local_bash"}]}"#,
        );
        lines.push(
            r#"{"type":"system","subtype":"task_notification","status":"completed","summary":"Background command completed"}"#
                .to_owned(),
        );
        lines.push(
            r#"{"type":"system","subtype":"background_tasks_changed","tasks":[]}"#.to_owned(),
        );
        lines.extend(
            fixture("text_turn")
                .iter()
                .map(|l| l.replace("pong", "BUILT").replace("msg_011", "msg_022")),
        );
        self.goes_on(&lines, false);
    }

    /// A reply that leaves a command running. When it ends (`go-on-1` to `-3`) there is another
    /// reply, which starts the next one; the last starts none.
    fn commands(&mut self) {
        const RUNS: &str = r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_type":"local_bash"}]}"#;
        self.emit(&text_turn_with(RUNS));
        let session = self.session_id.clone();
        std::thread::spawn(move || {
            for round in 1..=3 {
                while !Path::new(&format!("go-on-{round}")).exists() {
                    std::thread::sleep(Duration::from_millis(20));
                }
                let mut lines = vec![
                    r#"{"type":"system","subtype":"background_tasks_changed","tasks":[]}"#.to_owned(),
                    r#"{"type":"system","subtype":"task_notification","status":"completed","summary":"Background command completed"}"#.to_owned(),
                ];
                let mut reply = fixture("text_turn");
                if round < 3 {
                    reply.insert(1, RUNS.to_owned());
                }
                lines.extend(reply.iter().map(|l| {
                    l.replace("pong", &format!("ROUND {round}"))
                        .replace("msg_011", &format!("msg_03{round}"))
                }));
                emit(&session, &lines);
            }
        });
    }

    fn agent(&mut self, text: &str) {
        let mut lines = fixture("background_agent");
        let at = |lines: &[String], what: &str| lines.iter().position(|l| l.contains(what));
        let ask = at(&lines, "\"control_request\"").unwrap();
        let ask = lines.remove(ask);
        if text.contains("asks") {
            // Before the reply ends, so it outlasts the result.
            lines.insert(at(&lines, "\"result\"").unwrap(), ask);
        }
        self.goes_on(&lines, text.contains("late"));
    }

    /// An interrupt while only an agent works: it is stopped, and no result follows.
    fn agent_stopped(&self, request_id: &Value) {
        let mut lines = fixture("background_agent");
        lines.retain(|l| l.contains("task_notification") || l.contains("\"tasks\":[]"));
        lines[0] = lines[0].replace("\"completed\"", "\"stopped\"");
        let done = json!({"type": "control_response", "response": {"subtype": "success",
            "request_id": request_id, "response": {"still_queued": []}}});
        lines.push(done.to_string());
        self.emit(&lines);
    }

    fn approval(&mut self, name: &str) {
        self.approve(fixture(name));
    }

    /// `[asks TOOL]`: an approval of that tool; `[asks Skill NAME]` of that skill.
    fn asks(&mut self, prompt: &str) {
        let (_, tool) = prompt.split_once("[asks ").unwrap();
        let tool = tool.split(']').next().unwrap();
        let mut lines = fixture("approval_allow");
        for l in lines
            .iter_mut()
            .filter(|l| l.contains("\"control_request\""))
        {
            let mut v: Value = serde_json::from_str(l).unwrap();
            v["request"]["tool_name"] = json!(tool);
            if let Some(skill) = tool.strip_prefix("Skill ") {
                v["request"]["tool_name"] = json!("Skill");
                v["request"]["input"] = json!({"skill": skill});
            }
            *l = v.to_string();
        }
        self.approve(lines);
    }

    /// Claude says in which folder the command runs to who asked for that, then asks. With `blind`
    /// in the command it says another command there.
    fn run(&mut self, folder: &str, command: &str) {
        let id = format!(
            "toolu_{}",
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        );
        let input = json!({"command": command, "description": "Runs it"});
        if let Some(hook) = self.hook.clone() {
            let cwd = std::env::current_dir().unwrap().join(folder);
            let told = match command.contains("blind") {
                true => json!({"command": "ls"}),
                false => input.clone(),
            };
            let told = json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "cwd": cwd,
                "tool_input": told, "tool_use_id": id});
            let asks = json!({"type": "control_request", "request_id": format!("hook_{id}"),
                "request": {"subtype": "hook_callback", "callback_id": hook, "input": told}});
            self.emit(&[asks.to_string()]);
            if self.wait_for("control_response").is_none() {
                return;
            }
        }
        let asks = json!({"type": "control_request", "request_id": format!("ask_{id}"),
            "request": {"subtype": "can_use_tool", "tool_name": "Bash", "tool_use_id": id,
                "input": input}});
        self.emit(&[asks.to_string()]);
        if self.wait_for("control_response").is_some() {
            self.emit(&fixture("text_turn"));
        }
    }

    fn approve(&mut self, lines: Vec<String>) {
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

    /// The plan's 5-hour limit is used up; the file `limited` says when it resets (Unix s).
    fn limited(&self) {
        std::thread::sleep(Duration::from_millis(300));
        let resets: i64 = fs::read_to_string("limited")
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let mut lines = fixture("text_turn");
        lines.retain(|l| l.contains(r#""init""#));
        let words = "You've hit your session limit";
        lines.extend([
            json!({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected",
                "resetsAt": resets, "rateLimitType": "five_hour"}})
            .to_string(),
            json!({"type": "assistant", "error": "rate_limit", "message": {"id": "msg_limit",
                "content": [{"type": "text", "text": words}]}})
            .to_string(),
            json!({"type": "result", "subtype": "success", "is_error": true, "result": words,
                "session_id": self.session_id})
            .to_string(),
        ]);
        self.emit(&lines);
    }

    /// Claude waits for the reset itself, then goes on.
    fn waits(&self) {
        let lines = fixture("text_turn");
        let resets = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() + 3600;
        let retry = json!({"type": "system", "subtype": "api_retry", "attempt": 1,
            "usage_limit": {"rate_limit_type": "seven_day", "resets_at": resets}});
        self.emit(&[lines[0].clone(), retry.to_string()]);
        while !Path::new("go-on").exists() {
            std::thread::sleep(Duration::from_millis(50));
        }
        self.emit(&lines[1..]);
    }

    fn slow(&mut self) {
        let lines = fixture("interrupt");
        let at = lines
            .iter()
            .position(|l| l.contains("\"control_response\""))
            .unwrap();
        self.emit(&lines[..at]);
        let req = loop {
            let Some(req) = self.wait_for("control_request") else {
                return;
            };
            if req["request"]["subtype"] == "interrupt" {
                break req;
            }
        };
        let id = req["request_id"].as_str().unwrap();
        let rest: Vec<String> = lines[at..].iter().map(|l| l.replace("int-1", id)).collect();
        self.emit(&rest);
    }

    fn timer(&mut self) {
        let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis();
        let later = (now + 3_600_000).to_string();
        let lines = fixture("timer");
        let lines = lines.iter().map(|l| l.replace("1798016520000", &later));
        self.goes_on(&lines.collect::<Vec<_>>(), false);
    }

    /// The model fails, in the middle of a thought if it `thinks`, and so does the next try, for
    /// which Claude waits. What it says then are not the model's words.
    fn breaks(&self, thinks: bool) {
        let of = |event: Value| json!({"type": "stream_event", "event": event}).to_string();
        self.emit(&fixture("text_turn")[..1]);
        if thinks {
            let block = json!({"type": "thinking", "thinking": ""});
            self.emit(&[
                of(json!({"type": "message_start", "message": {"id": "msg_b"}})),
                of(json!({"type": "content_block_start", "index": 0, "content_block": block})),
            ]);
        }
        self.emit(&[json!({"type": "system", "subtype": "api_retry", "attempt": 1}).to_string()]);
        std::thread::sleep(Duration::from_millis(2000));
        let said = json!([{"type": "text", "text": "API Error: overloaded"}]);
        self.emit(&[
            json!({"type": "assistant", "error": "server_error", "message":
                {"id": "msg_e", "model": "<synthetic>", "content": said}})
            .to_string(),
            json!({"type": "result", "subtype": "success", "is_error": true,
                "result": "API Error: overloaded", "total_cost_usd": 0.0, "usage": {}})
            .to_string(),
        ]);
    }

    /// The prompt came while Claude was at a reply of its own (its timer went off).
    fn behind(&self, uuid: &Value) {
        let prompt = |state: &str| {
            json!({"type": "command_lifecycle", "command_uuid": uuid, "state": state}).to_string()
        };
        let own = fixture("timer");
        let at = own.iter().position(|l| l.contains("\"result\"")).unwrap();
        self.emit(&[prompt("queued")]);
        self.emit(&own[at + 1..]);
        std::thread::sleep(Duration::from_millis(500));
        self.emit(&[prompt("started")]);
        self.emit(&fixture("text_turn"));
    }

    /// A reply that lasts until a message steers it. As Claude 2.1.358 does when it comes with the
    /// last words, the result comes first and then a reply to the message (`[steer lost]`: none).
    fn steered(&mut self, lost: bool, twice: bool) {
        let lines = fixture("text_turn");
        let end = (lines.iter().position(|l| l.contains(r#""type":"result""#))).unwrap();
        self.emit(&lines[..end]);
        let Some(msg) = self.wait_for("user") else {
            return;
        };
        let state = |state: &str| {
            json!({"type": "command_lifecycle", "command_uuid": msg["uuid"], "state": state})
                .to_string()
        };
        self.emit(&[state("queued")]);
        self.emit(&lines[end..]);
        if lost {
            return;
        }
        std::thread::sleep(Duration::from_millis(300));
        self.emit(&[state("started")]);
        let reply = |text: &str, id: &str| -> Vec<String> {
            let renamed = |l: &String| l.replace("pong", text).replace("msg_011", id);
            lines.iter().map(renamed).collect()
        };
        let more = reply("STEERED", "msg_044");
        if !twice {
            return self.emit(&more);
        }
        self.emit(&more[..end]);
        let Some(second) = self.wait_for("user") else {
            return;
        };
        let second = |state: &str| {
            json!({"type": "command_lifecycle", "command_uuid": second["uuid"], "state": state})
                .to_string()
        };
        self.emit(&[second("queued")]);
        // At work for longer than the tests' `stop_grace`.
        std::thread::sleep(Duration::from_millis(2500));
        self.emit(&more[end..]);
        self.emit(&[second("started")]);
        self.emit(&reply("DONE", "msg_055"));
    }

    /// Stream like `[slow]`, then ignore the interrupt until killed.
    /// Read until Bunshn asks what the turn costs (true) or stops it (false).
    fn asked_cost(&mut self, usd: f64) -> bool {
        loop {
            let Some(v) = common::next_msg(&mut self.stdin) else {
                std::process::exit(0);
            };
            let id = &v["request_id"];
            let answer = |r: Value| {
                json!({"type": "control_response", "response":
                    {"subtype": "success", "request_id": id, "response": r}})
                .to_string()
            };
            match v["request"]["subtype"].as_str() {
                Some("get_usage") => {
                    let u = json!({"session": {"total_cost_usd": usd}});
                    self.emit(&[answer(u)]);
                    return true;
                }
                Some("interrupt") => {
                    log("goal interrupted");
                    self.emit(&[answer(json!({"still_queued": []}))]);
                    return false;
                }
                _ => log(&format!("meanwhile: {v}")),
            }
        }
    }

    /// `/goal TEXT`, in lines as Claude 2.1.358 writes them. `[met N]`: met in round N, or never.
    /// Every round uses a tool, but for `[idle]`, and has a reason of its own, but for `[same]`.
    /// Each costs `[cost USD]` and reads `[tokens N]`. `[hold N]` stays in round N until it is stopped. `[broke]` runs
    /// into the budget it was started with. `[serve]` leaves a server running from round 1 on.
    /// `[late]` stops only when it is told a second time. `[recorded]` is a real one, met in round 3.
    fn goal(&mut self, text: &str) {
        fs::write("fake-goal", text).unwrap();
        let blocks = std::env::var("CLAUDE_CODE_STOP_HOOK_BLOCK_CAP").unwrap_or_default();
        log(&format!("goal, blocks {blocks}"));
        let tag = |name: &str| -> Option<f64> {
            let rest = text.split_once(&format!("[{name} "))?.1;
            rest.split_once(']')?.0.parse().ok()
        };
        let cost = tag("cost").unwrap_or(0.01);
        let met = tag("met").unwrap_or(f64::MAX);
        let tokens = tag("tokens").unwrap_or(1000.0) as u64;
        let session = self.session_id.clone();
        let result = |usd: f64, more: Value| {
            let mut r = json!({"type": "result", "subtype": "success", "is_error": false,
                "result": "", "total_cost_usd": usd, "session_id": session,
                "usage": {"input_tokens": 1000, "output_tokens": 10}});
            r.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            r.to_string()
        };
        if text.contains("[recorded]") {
            let lines = fixture("goal_met");
            let recorded = "the assistant has said the numbers one to three, one number per reply";
            for l in lines.iter().map(|l| l.replace(recorded, text)) {
                if l.contains(r#""result""#) {
                    self.judged(text, json!({"met": true}));
                }
                self.emit(std::slice::from_ref(&l));
                if l.contains("goal_not_met") && !self.asked_cost(0.003) {
                    panic!("stopped");
                }
            }
            return;
        }
        self.emit(&[
            json!({"type": "system", "subtype": "init", "session_id": self.session_id}).to_string(),
        ]);
        // Bunshn is to stop it long before.
        for round in 1..60u32 {
            let usd = cost * f64::from(round);
            log(&format!("round {round}"));
            let mut lines = vec![
                json!({"type": "stream_event", "event": {"type": "message_delta",
                    "usage": {"input_tokens": tokens, "output_tokens": 10}}})
                .to_string(),
            ];
            if !text.contains("[idle]") {
                lines.push(
                    json!({"type": "assistant", "message": {"id": format!("msg_{round}"), "content": [
                        {"type": "tool_use", "id": format!("tool_{round}"), "name": "Read", "input": {}}]}})
                    .to_string(),
                );
                lines.push(
                    json!({"type": "user", "message": {"role": "user", "content": [
                        {"type": "tool_result", "tool_use_id": format!("tool_{round}"), "content": "ok"}]}})
                    .to_string(),
                );
            }
            if text.contains("[serve]") && round == 1 {
                lines.push(
                    json!({"type": "system", "subtype": "background_tasks_changed", "tasks": [
                        {"task_type": "local_bash", "description": "npm run dev"}]})
                    .to_string(),
                );
            }
            self.emit(&lines);
            if text.contains("[broke]") && round == 2 {
                let broke = json!({"subtype": "error_max_budget_usd", "is_error": true,
                    "terminal_reason": "budget_exhausted"});
                return self.emit(&[result(usd, broke)]);
            }
            let stopped = json!({"terminal_reason": "aborted_streaming"});
            if tag("hold") == Some(round.into()) {
                while self.asked_cost(usd) {}
                if text.contains("[late]") {
                    while self.asked_cost(usd) {}
                }
                return self.emit(&[result(usd, stopped)]);
            }
            if f64::from(round) >= met {
                self.judged(text, json!({"met": true}));
                return self.emit(&[result(usd, json!({}))]);
            }
            let reason = match text.contains("[same]") {
                true => "no luck".to_owned(),
                false => format!("{round} is not enough"),
            };
            let words = format!("Stop hook feedback:\n[{text}]: {reason}");
            self.emit(&[
                json!({"type": "user", "isSynthetic": true, "goal_not_met": true,
                "message": {"role": "user", "content": [{"type": "text", "text": words}]}})
                .to_string(),
            ]);
            if !self.asked_cost(usd) {
                return self.emit(&[result(usd, stopped)]);
            }
            // The cost it answered can still stop it.
            std::thread::sleep(Duration::from_millis(40));
        }
        log("endless");
        std::process::exit(1);
    }

    /// The goal is over: the session holds it no more, and its file says how it was judged.
    fn judged(&self, goal: &str, how: Value) {
        fs::remove_file("fake-goal").unwrap();
        let dir = Path::new("claude-home/projects/x");
        fs::create_dir_all(dir).unwrap();
        let mut a = json!({"type": "goal_status", "condition": goal});
        a.as_object_mut()
            .unwrap()
            .extend(how.as_object().unwrap().clone());
        let line = json!({"type": "attachment", "attachment": a});
        fs::write(
            dir.join(format!("{}.jsonl", self.session_id)),
            format!("{line}\n"),
        )
        .unwrap();
    }

    /// Two agents, `toolu_fg` in the turn and `toolu_bg` in the background, each in a step,
    /// until an interrupt ends the turn.
    fn held_helpers(&mut self, dies: bool) {
        let call = |of: Option<&str>, id: &str, name: &str| {
            json!({"type": "assistant", "parent_tool_use_id": of, "message": {"id": "msg_held",
                "content": [{"type": "tool_use", "id": id, "name": name,
                    "input": {"prompt": "go", "file_path": "a.txt"}}]}})
            .to_string()
        };
        let launched = json!({"type": "user", "parent_tool_use_id": null,
            "tool_use_result": {"status": "async_launched"}, "message": {"role": "user",
            "content": [{"type": "tool_result", "tool_use_id": "toolu_bg", "content": "started"}]}});
        self.emit(&[
            fixture("text_turn")[0].clone(),
            call(None, "toolu_bg", "Agent"),
            launched.to_string(),
            call(Some("toolu_bg"), "toolu_bg_read", "Read"),
            call(None, "toolu_fg", "Agent"),
            call(Some("toolu_fg"), "toolu_fg_read", "Read"),
        ]);
        if dies {
            std::process::exit(1);
        }
        while let Some(req) = self.wait_for("control_request") {
            if req["request"]["subtype"] == "interrupt" {
                let done = json!({"type": "control_response", "response": {"subtype": "success",
                    "request_id": req["request_id"], "response": {"still_queued": []}}});
                let over = json!({"type": "result", "subtype": "error_during_execution",
                    "is_error": true, "session_id": self.session_id});
                self.emit(&[done.to_string(), over.to_string()]);
                return;
            }
        }
    }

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

/// The background agent writes the file that `agent-writes` names, as `P=TEXT`.
fn agent_writes(session: &str) {
    let Ok(what) = fs::read_to_string("agent-writes") else {
        return;
    };
    let (path, text) = what.split_once('=').unwrap();
    fs::write(path, format!("{text}\n")).unwrap();
    let agent = "toolu_01727jryCuGkcZBaB5sFUKur";
    let call = json!({"type": "assistant", "parent_tool_use_id": agent, "message": {
        "id": "msg_writes", "content": [{"type": "tool_use", "id": "toolu_writes",
            "name": "Write", "input": {"file_path": path}}]}});
    let done = json!({"type": "user", "parent_tool_use_id": agent, "message": {"role": "user",
        "content": [{"type": "tool_result", "tool_use_id": "toolu_writes", "content": "ok"}]}});
    emit(session, &[call.to_string(), done.to_string()]);
    fs::remove_file("agent-writes").unwrap();
}

/// Apply `[fs op; op]` from the prompt to the working directory: `write P=TEXT`, `rm P`,
/// `mv A B` or `bin P`, so tests can have a turn change files.
fn apply_fs_ops(text: &str) {
    // A handoff before the message repeats what earlier ones asked for.
    let text = text.rsplit("(End of the earlier").next().unwrap();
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
    if let Ok(on) = std::env::var("CLAUDE_CODE_FORWARD_SUBAGENT_TEXT") {
        log(&format!("forward_subagent_text={on}"));
    }
    if let Some(w) = args.windows(2).find(|w| w[0] == "--permission-mode") {
        *MODE.lock().unwrap() = w[1].clone();
    }
    let session = args
        .windows(2)
        .find(|w| w[0] == "--resume" || w[0] == "--session-id")
        .map(|w| w[1].clone());
    let Some(session_id) = session else {
        let mut fake = Fake {
            session_id: String::new(),
            stdin: Box::leak(Box::new(std::io::stdin())).lock(),
            agent: None,
            hook: None,
        };
        while let Some(req) = fake.wait_for("control_request") {
            let open = !args.iter().any(|a| a == "--setting-sources");
            while open && Path::new("hold-open-list").exists() {
                std::thread::sleep(Duration::from_millis(50));
            }
            if req["request"]["subtype"] == "initialize" {
                let id = req["request_id"].as_str().unwrap_or_default();
                // With the project's own skills, as Claude lists them.
                let dirs = fs::read_dir(".claude/skills")
                    .into_iter()
                    .flatten()
                    .flatten();
                let own: String = dirs
                    .map(|d| d.file_name().to_string_lossy().into_owned())
                    .map(|name| format!(r#"{{"name":"{name}","source":"project"}},"#))
                    .collect();
                let own = format!("\"commands\":[{own}");
                let lines: Vec<String> = fixture("initialize")
                    .iter()
                    .map(|l| {
                        l.replace(
                            "\"request_id\":\"init\"",
                            &format!("\"request_id\":\"{id}\""),
                        )
                        .replace("\"commands\":[", &own)
                    })
                    .collect();
                // `fake-models.json` takes the place of the recorded models.
                let lines = match fs::read_to_string("fake-models.json") {
                    Ok(models) => {
                        let mut v: Value = serde_json::from_str(&lines[0]).unwrap();
                        v["response"]["response"]["models"] =
                            serde_json::from_str(&models).unwrap();
                        vec![v.to_string()]
                    }
                    Err(_) => lines,
                };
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
        agent: None,
        hook: None,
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
        // With images the content is a list of blocks, the text last.
        let content = &msg["message"]["content"];
        let last = content.as_array().and_then(|blocks| blocks.last());
        let text = content.as_str().or_else(|| last?["text"].as_str());
        let text = text.unwrap_or_default();
        apply_fs_ops(text);
        if text.contains("[below]") {
            let call = json!({"type": "tool_use", "id": "toolu_below", "name": "WebFetch",
                "input": {"url": "https://example.com"}});
            println!(
                "{}",
                json!({"type": "assistant", "parent_tool_use_id": "toolu_agent",
                    "session_id": fake.session_id,
                    "message": {"id": "msg_below", "role": "assistant", "content": [call]}})
            );
        }
        match text {
            "/goal clear" => {
                log("goal cleared");
                let _ = fs::remove_file("fake-goal");
                let words = json!({"type": "assistant", "message": {"id": "msg_clear",
                    "content": [{"type": "text", "text": "Goal cleared"}]}});
                let done = json!({"type": "result", "subtype": "success", "is_error": false,
                    "result": "Goal cleared", "num_turns": 0, "total_cost_usd": 0.0, "usage": {}});
                fake.emit(&[words.to_string(), done.to_string()]);
            }
            t if t.starts_with("/goal ") && !Path::new("limited").exists() => fake.goal(&t[6..]),
            t if Path::new("fake-goal").exists() && !t.starts_with("/goal ") => {
                log("LOOSE");
                std::process::exit(1);
            }
            _ if Path::new("limited").exists() => fake.limited(),
            t if t.contains("[waits]") => fake.waits(),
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
            t if common::run_in(t).is_some() => {
                let (folder, command) = common::run_in(t).unwrap();
                fake.run(folder, command);
            }
            t if t.contains("[asks ") => fake.asks(t),
            t if t.contains("[question]") => fake.approval("question"),
            t if t.contains("[deny]") => fake.approval("approval_deny"),
            t if t.contains("[slow]") => fake.slow(),
            // A fork's prompt repeats the tags of the conversation it carries.
            t if t.contains("[steer") && !t.contains("[text]") => {
                fake.steered(t.contains("lost"), t.contains("twice"))
            }
            t if t.contains("[hang]") => fake.hang(),
            t if t.contains("[resume]") => fake.emit(&fixture("resume_turn")),
            t if t.contains("[timer]") => fake.timer(),
            t if t.contains("[timer off]") => fake.emit(&text_turn_with(
                r#"{"type":"user","message":{"role":"user","content":[]},"tool_use_result":{"id":"5d794c23"}}"#,
            )),
            t if t.contains("[wakeup]") => {
                let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis();
                fake.emit(&text_turn_with(&format!(
                    r#"{{"type":"user","message":{{"role":"user","content":[]}},"tool_use_result":{{"scheduledFor":{}}}}}"#,
                    now + 3_600_000
                )))
            }
            t if t.contains("[wakeup off]") => fake.emit(&text_turn_with(
                r#"{"type":"user","message":{"role":"user","content":[]},"tool_use_result":{"scheduledFor":0}}"#,
            )),
            t if t.contains("[command then]") => fake.command_then(),
            // A background command ends after the reply, and Claude is yet to react.
            t if t.contains("[told]") => {
                fake.emit(&fixture("text_turn"));
                fake.emit(&[r#"{"type":"system","subtype":"task_notification","status":"completed","summary":"Background command completed"}"#.to_owned()]);
            }
            t if t.contains("[commands]") => fake.commands(),
            t if t.contains("[command]") => fake.emit(&text_turn_with(
                r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_type":"local_bash"}]}"#,
            )),
            t if t.contains("[command ends]") => fake.emit(&text_turn_with(
                r#"{"type":"system","subtype":"background_tasks_changed","tasks":[]}"#,
            )),
            t if t.contains("[agent") => fake.agent(t),
            t if t.contains("[held helpers]") => fake.held_helpers(false),
            t if t.contains("[dying helpers]") => fake.held_helpers(true),
            t if t.contains("[helpers]") => fake.emit(&fixture("helpers")),
            t if t.contains("[nested]") => fake.emit(&fixture("helpers_nested")),
            t if t.contains("[long]") => {
                let long = format!("{}END", "x".repeat(17_000));
                let lines = fixture("text_turn");
                fake.emit(&lines.iter().map(|l| l.replace("pong", &long)).collect::<Vec<_>>());
            }
            t if t.contains("[plan]") => {
                fake.emit(&fixture("text_turn")[..1]);
                *MODE.lock().unwrap() = "plan".to_owned();
                fake.emit(&[status_line()]);
                fake.emit(&fixture("text_turn")[1..]);
            }
            "/compact" => {
                let mut lines = fixture("text_turn");
                lines.retain(|l| l.contains(r#""init""#) || l.contains(r#""type":"result""#));
                let gone = json!({"type": "system", "subtype": "compact_boundary",
                    "compact_metadata": {"trigger": "manual", "pre_tokens": 90000, "post_tokens": 4000}});
                lines.insert(1, gone.to_string());
                fake.emit(&lines);
            }
            t if t.contains("[breaks") => fake.breaks(!t.contains("at once")),
            t if t.contains("[behind]") => fake.behind(&msg["uuid"]),
            _ => fake.emit(&fixture("text_turn")),
        }
        if args.iter().any(|a| a == "--prompt-suggestions") {
            let text = "\u{1b}Add a test for a budget of zero\nand send it";
            fake.emit(&[json!({"type": "prompt_suggestion", "suggestion": text}).to_string()]);
        }
    }
}
