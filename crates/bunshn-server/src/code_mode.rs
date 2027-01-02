//! Code mode: an agent writes one Luau script that calls many tools, and only the script's answer
//! enters its context (docs/agent-tools.md).
//!
//! A script gives an agent no right that it does not have without one. Each call in it takes the way
//! of a direct call (`mcp::invoke`), by what the thread may do at that moment. The harness asks the
//! user about some of Bunshn's tools, and sees nothing of what a script does: about those the server
//! asks here. Each call is an event of its own, told before it is done.
//!
//! A script belongs to the turn it was started in, and ends with it.

use std::{
    collections::HashMap,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use bunshn_client::words::{SCRIPT_CALL, visible};
use bunshn_protocol::{AgentAccess, Event, PermissionMode, Provider, ThreadId, ToolCall, TurnId};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot, watch};

use crate::{
    Core,
    luau::{self, Answer, Host, Limits},
    mcp::{self, ToolResult},
    store::{Store, lock},
};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS script_answers(
    id INTEGER PRIMARY KEY AUTOINCREMENT, thread_id TEXT NOT NULL, value TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS script_answers_thread ON script_answers(thread_id);";

pub const SEARCH: &str = "tool_search";
pub const RUN: &str = bunshn_client::words::RUN_SCRIPT;
/// The name of the event that stands for a whole script.
const WHOLE: &str = bunshn_client::words::SCRIPT;
/// What a script does not get: what starts another one, what goes on after it, what asks the user
/// something other than yes or no, and what changes the list of tools.
const NOT_IN_A_SCRIPT: [&str; 7] = [
    RUN,
    SEARCH,
    "run_command",
    "ask_user",
    "add_mcp_server",
    "set_mcp_server",
    "remove_mcp_server",
];

const LIMITS: Limits = Limits {
    memory: 64 << 20,
    busy: Duration::from_secs(10),
    whole: None,
    calls: 500,
    out: 4 << 20,
};
/// At once, of one thread and of all.
const OF_THREAD: usize = 4;
const OF_ALL: usize = 32;
/// Characters of an answer that the agent gets.
const ANSWER_MAX: usize = 10_000;
/// Whole answers of a thread that are kept.
const KEPT: i64 = 10;
/// Ended scripts of a thread that the agent can still look at.
const ENDED: usize = 10;
const PRINT_MAX: usize = 4 << 20;
/// Characters of a command, as of the input of any other call.
const COMMAND_MAX: usize = crate::acp_adapter::INPUT_JSON_MAX;
/// Bytes that the scripts of one turn may put in the chat with their calls.
const TOLD_MAX: usize = 4 << 20;
/// What a call takes there beside its input and its output.
const TOLD_CALL: usize = 500;
/// Bytes of scripts' calls in one page of a chat. A page must fit in a frame.
const PAGE_MAX: usize = 8 << 20;
/// A command of a script ends with its turn. This is only so that there is an end.
const COMMAND_LIMIT: Duration = Duration::from_secs(24 * 60 * 60);
const WAIT_DEFAULT: u64 = 50;
const WAIT_MAX: u64 = 600;
const NAME_MAX: usize = 60;
const FOUND: usize = 8;

tokio::task_local! {
    /// The call of a script that is being done.
    static CALL: Arc<Call>;
}

/// One call of a script, for what asks the user about it.
struct Call {
    script: Arc<Script>,
    id: String,
    n: u32,
}

/// What the card of a question says of the script that it comes from.
pub struct Asking {
    pub from: String,
    pub call_id: String,
    stop: watch::Receiver<bool>,
    _waits: Waits,
}

impl Asking {
    /// The script is stopped: nobody waits for the answer.
    pub async fn stopped(&mut self) {
        // Its sender is in the script, which `_waits` holds.
        let _ = self.stop.wait_for(|s| *s).await;
    }
}

/// While it is there the script waits for the user, which is not its own time.
struct Waits(Arc<Script>, Instant);

impl Drop for Waits {
    fn drop(&mut self) {
        let mut s = lock(&self.0.state);
        s.waits = false;
        s.waited += self.1.elapsed();
        drop(s);
        self.0.changed.send_modify(|n| *n += 1);
    }
}

/// The user is about to be asked. `None` outside of scripts.
pub fn asking() -> Option<Asking> {
    let call = CALL.try_with(Arc::clone).ok()?;
    lock(&call.script.state).waits = true;
    call.script.changed.send_modify(|n| *n += 1);
    Some(Asking {
        from: format!("Call {} of the script “{}”", call.n, call.script.name),
        call_id: call.id.clone(),
        stop: call.script.stop.subscribe(),
        _waits: Waits(call.script.clone(), Instant::now()),
    })
}

struct Script {
    /// For the agent.
    number: u64,
    /// Its event.
    id: String,
    thread: ThreadId,
    turn: TurnId,
    name: String,
    began: Instant,
    stop: watch::Sender<bool>,
    changed: watch::Sender<u64>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    calls: u32,
    /// The call that goes on.
    doing: Option<String>,
    waits: bool,
    waited: Duration,
    /// What the agent is told of its end.
    ended: Option<String>,
}

impl Script {
    fn stopped(&self) -> bool {
        *self.stop.borrow()
    }

    fn going(&self) -> bool {
        lock(&self.state).ended.is_none()
    }

    /// Its time, without that in which it waited for the user.
    fn seconds(&self, state: &State) -> u64 {
        self.began.elapsed().saturating_sub(state.waited).as_secs()
    }

    /// Wait for its end: `time`, and while the user is asked as long as a call can take.
    async fn wait(&self, time: Duration) {
        let mut changed = self.changed.subscribe();
        let (soon, late) = (
            Instant::now() + time,
            Instant::now() + Duration::from_secs(WAIT_MAX),
        );
        loop {
            let (ended, waits) = {
                let s = lock(&self.state);
                (s.ended.is_some(), s.waits)
            };
            let until = if waits && !time.is_zero() { late } else { soon };
            if ended || Instant::now() >= until {
                return;
            }
            let _ = tokio::time::timeout_at(until.into(), changed.changed()).await;
        }
    }

    fn told(&self) -> String {
        let s = lock(&self.state);
        if let Some(ended) = &s.ended {
            return ended.clone();
        }
        let doing = s.doing.as_deref().unwrap_or("computing");
        let how = match s.waits {
            true => format!("waits for the user's yes to {doing}"),
            false => format!("goes on ({doing})"),
        };
        format!(
            "Script {} {how}; {} calls, {} s so far. Call {RUN} with id {} to wait on, and with stop to \
             end it. It ends when your turn ends.",
            self.number,
            s.calls,
            self.seconds(&s),
            self.number
        )
    }
}

/// The scripts of this server.
pub struct Desk {
    all: Mutex<Scripts>,
    last: AtomicU64,
    places: Arc<Semaphore>,
}

#[derive(Default)]
struct Scripts {
    of: HashMap<ThreadId, Vec<Arc<Script>>>,
    /// The turn in which the user pressed Stop last: nothing starts in it any more.
    stopped: HashMap<ThreadId, TurnId>,
    /// What the scripts of its latest turn with one have put in the chat, in bytes.
    told: HashMap<ThreadId, (TurnId, usize)>,
    /// The server ends.
    closed: bool,
}

impl Default for Desk {
    fn default() -> Self {
        Self {
            all: Mutex::default(),
            last: AtomicU64::new(0),
            places: Arc::new(Semaphore::new(OF_ALL)),
        }
    }
}

impl Desk {
    /// The user stops the thread's turn, `turn`: its scripts end now.
    pub fn stop(&self, thread: &ThreadId, turn: Option<TurnId>) {
        let mut all = lock(&self.all);
        for s in all.of.get(thread).into_iter().flatten() {
            s.stop.send_replace(true);
        }
        if let Some(turn) = turn {
            all.stopped.insert(thread.clone(), turn);
        }
    }

    /// All of them end now: the user switched scripts off.
    pub fn stop_all(&self) {
        for s in lock(&self.all).of.values().flatten() {
            s.stop.send_replace(true);
        }
    }

    /// The same for good, as the server ends.
    pub fn close(&self) {
        lock(&self.all).closed = true;
        self.stop_all();
    }

    /// Count `bytes` more in the chat, as a call `begins` or ends. `false`: that is too much for the
    /// turn of `script`.
    fn tell(&self, script: &Script, bytes: usize, begins: bool) -> bool {
        let mut all = lock(&self.all);
        let none = || (script.turn.clone(), 0);
        let told = all.told.entry(script.thread.clone()).or_insert_with(none);
        if told.0 != script.turn {
            // A call of an earlier turn can end late.
            if !begins {
                return true;
            }
            *told = none();
        }
        told.1 += bytes;
        told.1 <= TOLD_MAX
    }

    pub fn turn_ended(&self, thread: &ThreadId, turn: &TurnId) {
        let all = lock(&self.all);
        let its = all.of.get(thread).into_iter().flatten();
        for s in its.filter(|s| s.turn == *turn) {
            s.stop.send_replace(true);
        }
    }

    /// The thread is deleted.
    pub fn forget(&self, thread: &ThreadId) {
        self.stop(thread, None);
        let mut all = lock(&self.all);
        all.of.remove(thread);
        all.stopped.remove(thread);
        all.told.remove(thread);
    }

    fn find(&self, thread: &ThreadId, number: u64) -> Result<Arc<Script>, String> {
        let all = lock(&self.all);
        let its = all.of.get(thread).into_iter().flatten();
        its.filter(|s| s.number == number)
            .map(Arc::clone)
            .next()
            .ok_or_else(|| format!("there is no script {number} of this thread any more"))
    }

    fn add(&self, thread: &ThreadId, turn: TurnId, name: String) -> Result<Arc<Script>, String> {
        let mut all = lock(&self.all);
        if all.closed {
            return Err("Bunshn is closing".into());
        }
        if all.stopped.get(thread) == Some(&turn) {
            return Err("the user stopped this turn".into());
        }
        let its = all.of.entry(thread.clone()).or_default();
        if its.iter().filter(|s| s.going()).count() >= OF_THREAD {
            return Err(format!(
                "{OF_THREAD} scripts of this thread run already; wait for one or stop it"
            ));
        }
        while its.iter().filter(|s| !s.going()).count() >= ENDED {
            let old = its.iter().position(|s| !s.going());
            its.remove(old.unwrap_or_default());
        }
        let script = Arc::new(Script {
            number: self.last.fetch_add(1, Ordering::Relaxed) + 1,
            id: format!("{}{}", SCRIPT_CALL, uuid::Uuid::now_v7()),
            thread: thread.clone(),
            turn,
            name,
            began: Instant::now(),
            stop: watch::Sender::new(false),
            changed: watch::Sender::new(0),
            state: Mutex::default(),
        });
        its.push(script.clone());
        Ok(script)
    }
}

/// Whether the agents of `provider` get scripts. OpenCode and Codex have a code mode of their own.
/// Claude Code's works only in its own window in a terminal. Nobody could look at Grok and
/// Antigravity yet.
fn lacks_its_own(provider: Provider) -> bool {
    provider == Provider::ClaudeCode
}

pub fn is_on(store: &Store, thread: &ThreadId) -> bool {
    let provider = store.ctx(thread).map(|c| c.thread.provider);
    store.code_mode() && provider.is_ok_and(lacks_its_own)
}

/// First in the instructions: Claude Code cuts them after about 2 KB.
pub const INSTRUCTIONS: &str = "When a task takes three or more calls of MCP tools, such as the \
same call for each of many things, or reads long output for a short answer, write one script \
with run_script instead of the calls: only what it returns enters your context, which costs far \
less. For one or two small calls use the tools themselves. ";

pub fn tools() -> [Value; 2] {
    let (_, shell) = crate::runs::shell();
    // Claude Code hides the tools of servers until it searches for them, and would not know of these.
    let shown = json!({"anthropic/alwaysLoad": true});
    [
        json!({
            "name": SEARCH,
            "description": "Find tools of Bunshn and of the connected tool servers for a task, with how a script (run_script) calls them.",
            "inputSchema": {"type": "object", "properties": {
                "query": {"type": "string", "description": "Words for what the tool does, or the exact name of one for all about it."},
            }, "required": ["query"]},
            "annotations": {"readOnlyHint": true},
            "_meta": &shown,
        }),
        json!({
            "name": RUN,
            "description": format!("Run a Luau script that calls tools, and get only what it returns. Use it instead of three or more calls of MCP tools, such as the same call for each of many things, and for long output of which you need little; not for one or two small calls. What it has: call(\"tool_name\", {{arguments}}) for the tools of Bunshn and of the connected tool servers (find them with tool_search; not your own, so files are changed by direct calls); run(\"command\"), which runs a command in {shell} in your working directory to its end and gives {{ok, code, out, err}}; kept(number) for a whole answer that was cut; json.encode, json.decode; and Luau's string, table and math. No print, require, files or network. End with `return` and the answer, short. A call that fails or that the user refuses throws: catch it with pcall to go on. The user may be asked about a call, and the script waits for that. Calls run one after another. A script that goes on after wait_seconds is looked at again with its id; it ends with your turn. Example: local r = run(\"git log --oneline -500\") local n = 0 for line in r.out:gmatch(\"[^\\n]+\") do if line:find(\"fix\") then n += 1 end end return n"),
            "inputSchema": {"type": "object", "properties": {
                "name": {"type": "string", "description": "What it does, for the user, in a few words."},
                "code": {"type": "string", "description": "The script, at most 32 KB."},
                "wait_seconds": {"type": "integer", "description": "How long to wait for its end (default 50, max 600)."},
                "id": {"type": "integer", "description": "Instead of code: a script that goes on, to wait for it again."},
                "stop": {"type": "boolean", "description": "With id: end it."},
            }},
            // Codex asks the user about every other kind of tool. About what it calls the server asks.
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "openWorldHint": false},
            "_meta": &shown,
        }),
    ]
}

/// `tool_search` and `run_script`.
pub async fn call(core: &Core, caller: &ThreadId, name: &str, args: &Value) -> ToolResult {
    // The agent can still look at a script that ends with the switch.
    let looks = name == RUN && !args["id"].is_null();
    if !looks && !is_on(&lock(&core.store), caller) {
        return Err("scripts are switched off in the settings".into());
    }
    if name == SEARCH {
        let query = mcp::arg_str(args, "query")?;
        return Ok(Value::String(search(
            &mcp::listed(core, caller).await,
            query,
        )));
    }
    let wait = mcp::arg_number(args, "wait_seconds")?;
    let wait = wait.map_or(WAIT_DEFAULT, |n| n.max(0) as u64).min(WAIT_MAX);
    let script = match mcp::arg_number(args, "id")? {
        Some(id) => {
            let script = core
                .scripts
                .find(caller, id.try_into().unwrap_or_default())?;
            if args["stop"] == true {
                script.stop.send_replace(true);
            }
            script
        }
        None => {
            let code = mcp::arg_str(args, "code")?.to_owned();
            let its = code.clone();
            let good = tokio::task::spawn_blocking(move || luau::check(&its)).await;
            good.map_err(|e| e.to_string())??;
            start(core, caller, title(args["name"].as_str()), code)?
        }
    };
    script.wait(Duration::from_secs(wait)).await;
    Ok(Value::String(script.told()))
}

/// What the user reads as the name of the script: one line, as it is.
fn title(name: Option<&str>) -> String {
    bunshn_client::widgets::fit(name.unwrap_or_default(), NAME_MAX).unwrap_or("Script".into())
}

fn start(
    core: &Core,
    thread: &ThreadId,
    name: String,
    code: String,
) -> Result<Arc<Script>, String> {
    let core = core.me.get().and_then(std::sync::Weak::upgrade);
    let core = core.ok_or("Bunshn is closing")?;
    let busy = |_| "too many scripts run on this computer; try again soon";
    let place = core
        .scripts
        .places
        .clone()
        .try_acquire_owned()
        .map_err(busy)?;
    let turn = lock(&core.store).open_turn(thread);
    let turn = turn.ok_or("a script runs only in a turn")?;
    let script = core.scripts.add(thread, turn, name)?;
    let input = json!({"name": script.name, "code": code});
    if let Err(e) = began(
        &core,
        &script,
        script.id.clone(),
        WHOLE,
        &script.name,
        input.to_string(),
    ) {
        end(&script, format!("The script did not start: {e}"));
        return Err(e);
    }
    // Switched off while the code was read.
    if !lock(&core.store).code_mode() {
        script.stop.send_replace(true);
    }
    tokio::spawn(live(core, script.clone(), code, place));
    Ok(script)
}

fn end(script: &Script, told: String) {
    let mut s = lock(&script.state);
    s.doing = None;
    s.ended = Some(told);
    drop(s);
    script.changed.send_modify(|n| *n += 1);
}

/// Dropped when the engine's thread has ended.
struct Place(
    #[allow(dead_code)] OwnedSemaphorePermit,
    #[allow(dead_code)] oneshot::Sender<()>,
);

async fn live(core: Arc<Core>, script: Arc<Script>, code: String, permit: OwnedSemaphorePermit) {
    let host = Arc::new(Calls {
        core: core.clone(),
        script: script.clone(),
        last: AtomicU32::new(0),
    });
    let (tx, gone) = oneshot::channel();
    let mut stop = script.stop.subscribe();
    let ran = tokio::select! {
        biased;
        _ = stop.wait_for(|s| *s) => None,
        ran = luau::run(code, None, Vec::new(), host, LIMITS, Place(permit, tx)) => Some(ran),
    };
    // What it was doing ends with its engine.
    let _ = tokio::time::timeout(Duration::from_secs(10), gone).await;
    let ok = matches!(ran, Some(Ok(_)));
    let store = core.store.clone();
    let thread = script.thread.clone();
    let text = match ran {
        None => "The script was stopped.".to_owned(),
        Some(Err(why)) => format!("The script failed: {why}"),
        Some(Ok(values)) => {
            let said = tokio::task::spawn_blocking(move || answer(&store, &thread, values)).await;
            said.unwrap_or_else(|e| format!("The answer was lost: {e}"))
        }
    };
    ended(&core, &script.thread, script.id.clone(), ok, text.clone());
    let told = {
        let s = lock(&script.state);
        let calls = s.calls;
        match ok {
            true => text,
            false => format!("{text}\n({calls} calls were made.)"),
        }
    };
    end(&script, told);
}

/// What the agent gets of what a script returned. What is too long is cut, and kept whole.
fn answer(store: &Mutex<Store>, thread: &ThreadId, mut values: Vec<Value>) -> String {
    let value = match values.len() {
        0 => return "The script ended and returned nothing.".into(),
        1 => values.remove(0),
        _ => Value::Array(values),
    };
    let text = match &value {
        Value::String(s) => s.clone(),
        v => v.to_string(),
    };
    let Some((cut, _)) = text.char_indices().nth(ANSWER_MAX) else {
        return text;
    };
    let all = text.chars().count();
    let whole = match lock(store).keep_answer(thread, &value) {
        Ok(id) => format!("In a later script of this thread kept({id}) gives all of it"),
        Err(e) => format!("the rest could not be kept: {e}"),
    };
    format!(
        "{}\n[Cut: the first {ANSWER_MAX} of {all} characters. {whole}.]",
        &text[..cut]
    )
}

/// Tell that a call, or the whole script, begins.
fn began(
    core: &Core,
    script: &Script,
    id: String,
    tool: &str,
    summary: &str,
    input_json: String,
) -> Result<(), String> {
    let bytes = TOLD_CALL + summary.len().min(TOLD_CALL) + input_json.len();
    if !core.scripts.tell(script, bytes, true) {
        return Err(
            "the calls of scripts have put too much in this turn; go on without one".into(),
        );
    }
    let event = Event::ToolCallStarted {
        thread_id: script.thread.clone(),
        call_id: id,
        name: format!("mcp__{}__{tool}", mcp::NAME),
        input_summary: summary.to_owned(),
        input_json,
    };
    let told = lock(&core.store).emit(&script.thread, None, vec![event]);
    told.map_err(|e| {
        format!(
            "it could not be recorded, so it was not done: {}",
            e.message
        )
    })
}

fn ended(core: &Core, thread: &ThreadId, id: String, ok: bool, output: String) {
    let event = Event::ToolCallFinished {
        thread_id: thread.clone(),
        call_id: id,
        ok,
        output_excerpt: output,
    };
    // The thread can be gone.
    let _ = lock(&core.store).emit(thread, None, vec![event]);
}

/// A call that was told. Dropped before its end, it was stopped.
struct Told {
    core: Arc<Core>,
    call: Arc<Call>,
    open: bool,
}

impl Told {
    fn end(&mut self, done: &Result<Value, String>) {
        self.open = false;
        let text = match done {
            Ok(Value::String(s)) | Err(s) => s.clone(),
            Ok(v) => v.to_string(),
        };
        let thread = &self.call.script.thread;
        let kept = text.len().min(crate::store::OUTPUT_EXCERPT_MAX);
        self.core.scripts.tell(&self.call.script, kept, false);
        ended(&self.core, thread, self.call.id.clone(), done.is_ok(), text);
        lock(&self.call.script.state).doing = None;
    }
}

impl Drop for Told {
    fn drop(&mut self) {
        if self.open {
            self.end(&Err("stopped".into()));
        }
    }
}

/// What a script can do beside computing.
struct Calls {
    core: Arc<Core>,
    script: Arc<Script>,
    last: AtomicU32,
}

impl Host for Calls {
    fn names(&self) -> &'static [&'static str] {
        &["call", "run", "kept"]
    }

    fn call(&self, name: &'static str, args: Vec<Value>) -> Answer {
        let (core, script) = (self.core.clone(), self.script.clone());
        if name == "kept" {
            return Box::pin(async move { kept(&core, &script.thread, &args) });
        }
        let n = self.last.fetch_add(1, Ordering::Relaxed) + 1;
        Box::pin(one(core, script, n, name, args))
    }
}

fn kept(core: &Core, thread: &ThreadId, args: &[Value]) -> Result<Value, String> {
    let [id] = args else {
        return Err("kept takes the number of an answer".into());
    };
    let id = id.as_f64().ok_or("kept takes the number of an answer")? as i64;
    lock(&core.store).kept_answer(thread, id)
}

/// One call of a script, from its event to its result.
async fn one(
    core: Arc<Core>,
    script: Arc<Script>,
    n: u32,
    how: &'static str,
    args: Vec<Value>,
) -> Result<Value, String> {
    let (tool, args) = match how {
        "run" => ("run_command".to_owned(), command_of(args)?),
        _ => tool_of(&core, &script.thread, args).await?,
    };
    alive(&core, &script)?;
    let id = format!("{}/{n}", script.id);
    let call = Arc::new(Call {
        script: script.clone(),
        id: id.clone(),
        n,
    });
    let summary = match args["command"].as_str() {
        Some(command) if how == "run" => command.to_owned(),
        _ => crate::claude::summarize(&tool, &args),
    };
    let input = match how {
        // All of it, as on the terminal of a direct one.
        "run" => crate::acp_adapter::approval_json(&args),
        _ => crate::acp_adapter::input_json(&args),
    };
    began(&core, &script, id, &tool, &summary, input)?;
    {
        let mut s = lock(&script.state);
        s.calls += 1;
        s.doing = Some(tool.clone());
    }
    let mut told = Told {
        core: core.clone(),
        call: call.clone(),
        open: true,
    };
    let done = CALL.scope(call, async {
        match how {
            "run" => {
                let done = command(&core, &script, &args).await;
                told.end(&done);
                done
            }
            _ => own(core.clone(), &script, &tool, args, told).await,
        }
    });
    done.await
}

/// Nothing is done any more for a turn that is over, or that the user stopped.
fn alive(core: &Core, script: &Script) -> Result<(), String> {
    let open = lock(&core.store).open_turn(&script.thread);
    match script.stopped() || open.as_ref() != Some(&script.turn) {
        true => Err("the turn of this script has ended".into()),
        false => Ok(()),
    }
}

fn command_of(args: Vec<Value>) -> Result<Value, String> {
    match args.as_slice() {
        [Value::String(c)] if c.len() > COMMAND_MAX => Err(format!(
            "the command is too long: at most {COMMAND_MAX} characters"
        )),
        [Value::String(c)] if !c.trim().is_empty() && !c.contains('\0') => {
            Ok(json!({"command": c}))
        }
        _ => Err("run takes one command, as a text".into()),
    }
}

/// The tool that `call(name, arguments)` means, if the thread has it.
async fn tool_of(
    core: &Core,
    thread: &ThreadId,
    args: Vec<Value>,
) -> Result<(String, Value), String> {
    let mut args = args.into_iter();
    let (Some(Value::String(name)), given, None) = (args.next(), args.next(), args.next()) else {
        return Err("call takes the name of a tool and a table of its arguments".into());
    };
    let name = name
        .strip_prefix("mcp__bunshn__")
        .unwrap_or(&name)
        .to_owned();
    if NOT_IN_A_SCRIPT.contains(&name.as_str()) {
        return Err(match name.as_str() {
            "run_command" => {
                "in a script use run(\"command\"); call run_command directly for what goes on longer".into()
            }
            _ => format!("{name} is only for direct calls"),
        });
    }
    let has = mcp::listed(core, thread).await;
    if !has.iter().any(|t| t["name"] == name.as_str()) {
        let name = visible(&name);
        return Err(format!(
            "this thread has no tool {name}; find one with {SEARCH}"
        ));
    }
    let given = match given {
        None | Some(Value::Null) => json!({}),
        // An empty table.
        Some(Value::Array(a)) if a.is_empty() => json!({}),
        Some(v @ Value::Object(_)) => v,
        Some(_) => {
            return Err(format!(
                "the arguments of {name} are a table with their names"
            ));
        }
    };
    // The card of a question would not show these.
    let hidden = crate::allowed::ONLY_OURS
        .iter()
        .find(|k| !given[**k].is_null());
    match hidden {
        Some(k) => Err(format!(
            "an argument of a script's call cannot be called {k}"
        )),
        None => Ok((name, given)),
    }
}

/// A tool of Bunshn's or of a shared server.
async fn own(
    core: Arc<Core>,
    script: &Script,
    tool: &str,
    args: Value,
    mut told: Told,
) -> Result<Value, String> {
    let thread = &script.thread;
    let may = async {
        let rule = rule_of(&core, thread, tool).await?;
        // About these the harness asks, or refuses them in plan mode, when they are called directly.
        if !mcp::is_free_tool(tool) || rule.is_some() {
            allowed(&core, script, tool, &args, rule).await?;
        }
        alive(&core, script)
    };
    if let Err(e) = may.await {
        told.end(&Err(e.clone()));
        return Err(e);
    }
    let call = CALL.with(Arc::clone);
    let id = call.id.clone();
    // What only waits ends with the script, and a tool server is told that nobody waits.
    if tool.contains("__") || tool == "wait_thread" {
        let done = mcp::invoke(&core, thread, id, tool, &args).await;
        let done = done.and_then(result);
        told.end(&done);
        return done;
    }
    // To its end also when the script is stopped, as a direct call: half of a thread is no thread.
    let (thread, tool) = (thread.clone(), tool.to_owned());
    let done = tokio::spawn(CALL.scope(call, async move {
        let done = mcp::invoke(&core, &thread, id, &tool, &args).await;
        let done = done.and_then(result);
        // Here, so that the chat says what came of it also when nobody waits any more.
        told.end(&done);
        done
    }));
    done.await.map_err(|e| e.to_string())?
}

/// What a script gets of a tool's result, which is that of a shared one or Bunshn's own.
fn result((shared, v): (bool, Value)) -> Result<Value, String> {
    match shared {
        true => plain(v),
        false => Ok(v),
    }
}

/// The user's settings for Claude Code say that it asks before this tool.
struct AskFirst;

/// What those settings say of `tool`, which Claude heeds before a direct call, in bypass too. `Err`
/// if they deny it.
async fn rule_of(core: &Core, thread: &ThreadId, tool: &str) -> Result<Option<AskFirst>, String> {
    let cwd = lock(&core.store).ctx(thread).map_err(|e| e.message)?.cwd;
    let user = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty());
    let user = user.map_or_else(|| crate::shared::home().join(".claude"), PathBuf::from);
    let project = Path::new(&cwd).join(".claude");
    let managed = if cfg!(windows) {
        r"C:\Program Files\ClaudeCode"
    } else if cfg!(target_os = "macos") {
        "/Library/Application Support/ClaudeCode"
    } else {
        "/etc/claude-code"
    };
    let managed = Path::new(managed);
    let mut files = vec![
        user.join("settings.json"),
        project.join("settings.json"),
        project.join("settings.local.json"),
        managed.join("managed-settings.json"),
    ];
    let more = managed.join("managed-settings.d");
    let tool = tool.to_owned();
    let read = tokio::task::spawn_blocking(move || {
        let more = std::fs::read_dir(more).into_iter().flatten().flatten();
        files.extend(
            more.map(|f| f.path())
                .filter(|p| p.extension().is_some_and(|e| e == "json")),
        );
        // Elsewhere a worktree has that of its main checkout too.
        if cfg!(not(windows)) {
            let main = Path::new(&cwd)
                .ancestors()
                .find_map(crate::skill_check::main_checkout);
            files.extend(main.map(|m| m.join(".claude/settings.local.json")));
        }
        rule_in(&files, &tool)
    });
    read.await.map_err(|e| e.to_string())?
}

fn rule_in(files: &[PathBuf], tool: &str) -> Result<Option<AskFirst>, String> {
    let mut ask = None;
    for file in files {
        let text = match std::fs::read(file) {
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                continue;
            }
            read => read.map_err(|e| e.to_string()),
        };
        // What cannot be read may hold a rule.
        let all = text.and_then(|text| {
            let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&text);
            match text.trim_ascii().is_empty() {
                true => Ok(Value::Null),
                false => serde_json::from_slice::<Value>(text).map_err(|e| e.to_string()),
            }
        });
        let all = all.map_err(|e| {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            format!("{name} of Claude Code, which may deny {tool}, cannot be read: {e}")
        })?;
        let has = |kind: &str| {
            let rules = all["permissions"][kind].as_array().into_iter().flatten();
            rules.filter_map(Value::as_str).any(|r| names(r, tool))
        };
        if has("deny") {
            return Err(format!("the settings of Claude Code deny {tool}"));
        }
        if has("ask") {
            ask = Some(AskFirst);
        }
    }
    Ok(ask)
}

/// Whether a rule of Claude Code's settings is about `tool` of Bunshn: by its name, by that of the
/// server, or with `*` for any part.
fn names(rule: &str, tool: &str) -> bool {
    let full = format!("mcp__{}__{tool}", mcp::NAME);
    let rule = rule.trim();
    if rule == format!("mcp__{}", mcp::NAME) {
        return true;
    }
    let Some((start, rest)) = rule.split_once('*') else {
        return rule == full;
    };
    let Some(mut left) = full.strip_prefix(start) else {
        return false;
    };
    let mut parts: Vec<&str> = rest.split('*').collect();
    let end = parts.pop().unwrap_or_default();
    for part in parts {
        match left.find(part) {
            Some(at) => left = &left[at + part.len()..],
            None => return false,
        }
    }
    left.ends_with(end)
}

/// Keep a page of a chat with the calls of many scripts small enough for a frame: the oldest of
/// them lose their input and output there. Observability still has those.
pub fn lighten(calls: &mut [ToolCall]) {
    let mut bytes = 0;
    let scripts = calls
        .iter_mut()
        .rev()
        .filter(|c| c.call_id.starts_with(SCRIPT_CALL));
    for c in scripts {
        bytes += TOLD_CALL + c.input_json.len() + c.output_excerpt.as_ref().map_or(0, String::len);
        if bytes > PAGE_MAX {
            c.input_json.clear();
            c.output_excerpt = None;
        }
    }
}

/// What the harness would have asked before it called `tool`.
async fn allowed(
    core: &Core,
    script: &Script,
    tool: &str,
    args: &Value,
    rule: Option<AskFirst>,
) -> Result<(), String> {
    let mode = || {
        let ctx = lock(&core.store).ctx(&script.thread);
        ctx.map(|c| c.thread.permission_mode).map_err(|e| e.message)
    };
    let plan = || {
        Err(format!(
            "this thread is in plan mode, in which {tool} does not run"
        ))
    };
    let before = mode()?;
    match before {
        // Only the harness's own question is missing for a free tool.
        PermissionMode::Plan if !mcp::is_free_tool(tool) => return plan(),
        PermissionMode::BypassPermissions if rule.is_none() => return Ok(()),
        _ => {}
    }
    core.shared
        .confirm_in_script(&script.thread, tool, args, before)
        .await?;
    // The user may have changed it meanwhile.
    match mode()? {
        PermissionMode::Plan if !mcp::is_free_tool(tool) => plan(),
        _ => Ok(()),
    }
}

/// The result of a tool server as a script wants it.
fn plain(v: Value) -> Result<Value, String> {
    let texts = v["content"].as_array().into_iter().flatten();
    let texts: Vec<&str> = texts.filter_map(|c| c["text"].as_str()).collect();
    let text = texts.join("\n");
    if v["isError"] == true {
        return Err(text);
    }
    if !v["structuredContent"].is_null() {
        return Ok(v["structuredContent"].clone());
    }
    match serde_json::from_str::<Value>(&text) {
        Ok(v @ (Value::Object(_) | Value::Array(_))) => Ok(v),
        _ => Ok(Value::String(text)),
    }
}

/// `run(command)`: by the same rules as `run_command`, without a terminal.
async fn command(core: &Core, script: &Script, args: &Value) -> Result<Value, String> {
    let thread = &script.thread;
    let command = args["command"].as_str().unwrap_or_default();
    let (access, line) = mcp::caller_may(core, thread);
    if access == AgentAccess::Off || !mcp::may_use(&line, "run_command") {
        return Err("this thread was started without run_command".into());
    }
    let (ctx, call, free) = crate::runs::may(&core.store, thread, command)?;
    let rule = rule_of(core, thread, "run_command").await?;
    if !free || rule.is_some() {
        let asked = core.shared.confirm_command(thread, args, call);
        asked.await?;
        let (now, ..) = crate::runs::may(&core.store, thread, command)?;
        if now.cwd != ctx.cwd {
            return Err("the thread has moved to another folder".into());
        }
    }
    alive(core, script)?;
    let folder = crate::files::dunce_canon(Path::new(&ctx.cwd));
    let folder = folder.map_err(|e| format!("the folder of this thread: {e}"))?;
    let shell = crate::reach::in_shell(command, &folder.to_string_lossy());
    let (code, out, err) = crate::reach::bounded(shell, "", PRINT_MAX, COMMAND_LIMIT).await?;
    let text = |b: Vec<u8>| String::from_utf8_lossy(&b).replace("\r\n", "\n");
    Ok(json!({"ok": code == Some(0), "code": code, "out": text(out), "err": text(err)}))
}

/// The tools of `all` that fit `query`, as the agent reads them.
fn search(all: &[Value], query: &str) -> String {
    let words: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() > 1)
        .map(str::to_lowercase)
        .collect();
    let named = query.trim().trim_start_matches("mcp__bunshn__");
    let usable = |t: &&Value| !NOT_IN_A_SCRIPT.contains(&t["name"].as_str().unwrap_or_default());
    if let Some(t) = all.iter().filter(usable).find(|t| t["name"] == named) {
        return format!(
            "{}\nIts arguments: {}",
            about(t, usize::MAX),
            t["inputSchema"]
        );
    }
    let mut found: Vec<(usize, &Value)> = (all.iter().filter(usable))
        .map(|t| {
            let name = t["name"].as_str().unwrap_or_default().to_lowercase();
            let text = t["description"].as_str().unwrap_or_default().to_lowercase();
            let hit =
                |w: &String| 3 * usize::from(name.contains(w)) + usize::from(text.contains(w));
            (words.iter().map(hit).sum(), t)
        })
        .filter(|(score, _)| *score > 0)
        .collect();
    found.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    if found.is_empty() {
        return "No tool fits. Try other words.".into();
    }
    let some = found.iter().take(FOUND).map(|(_, t)| about(t, 300));
    some.collect::<Vec<_>>().join("\n")
}

/// `call("name", {a: string, b?: integer}) -- what it does`.
fn about(tool: &Value, max: usize) -> String {
    let schema = &tool["inputSchema"];
    let needs = |k: &str| {
        schema["required"]
            .as_array()
            .is_some_and(|r| r.iter().any(|v| v == k))
    };
    let args = schema["properties"].as_object().into_iter().flatten();
    let args: Vec<String> = args
        .map(|(k, v)| {
            let kind = v["type"].as_str().unwrap_or("any");
            format!("{k}{}: {kind}", if needs(k) { "" } else { "?" })
        })
        .collect();
    let what = tool["description"].as_str().unwrap_or_default();
    let what = crate::acp_adapter::truncate(what, max);
    format!(
        "call(\"{}\", {{{}}}) -- {what}",
        tool["name"].as_str().unwrap_or_default(),
        args.join(", ")
    )
}

impl Store {
    /// The switch in the settings.
    pub fn code_mode(&self) -> bool {
        self.config("code_mode").as_deref() != Some("off")
    }

    fn keep_answer(&mut self, thread: &ThreadId, value: &Value) -> Result<i64, String> {
        let db = self.db();
        let keep = || {
            db.execute(
                "INSERT INTO script_answers(thread_id, value) VALUES (?1, ?2)",
                params![thread.0, value.to_string()],
            )?;
            let id = db.last_insert_rowid();
            db.execute(
                "DELETE FROM script_answers WHERE thread_id = ?1 AND id NOT IN
                 (SELECT id FROM script_answers WHERE thread_id = ?1 ORDER BY id DESC LIMIT ?2)",
                params![thread.0, KEPT],
            )?;
            Ok::<_, rusqlite::Error>(id)
        };
        keep().map_err(|e| e.to_string())
    }

    fn kept_answer(&self, thread: &ThreadId, id: i64) -> Result<Value, String> {
        let sql = "SELECT value FROM script_answers WHERE id = ?1 AND thread_id = ?2";
        let its = self
            .db()
            .query_row(sql, params![id, thread.0], |r| r.get::<_, String>(0));
        let its = its.optional().map_err(|e| e.to_string())?;
        let text = its.ok_or_else(|| format!("this thread has no answer {id} any more"))?;
        serde_json::from_str(&text).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_of_claude_names_its_tools() {
        for (rule, is) in [
            ("mcp__bunshn__send_message", true),
            ("mcp__bunshn", true),
            ("mcp__bunshn__*", true),
            ("mcp__*__send_*", true),
            ("*", true),
            ("mcp__bunshn__send", false),
            ("mcp__bunshn__*_thread", false),
            ("mcp__other__*", false),
            ("Bash(git push *)", false),
        ] {
            assert_eq!(names(rule, "send_message"), is, "{rule}");
        }
    }

    #[test]
    fn settings_that_cannot_be_read_allow_nothing() {
        let dir = crate::temp::temp_dir("rules");
        let file = dir.join("settings.json");
        let rule = |text: &[u8]| {
            std::fs::write(&file, text).unwrap();
            rule_in(&[dir.join("none.json"), file.clone()], "send_message")
        };
        assert!(matches!(rule(b"{}"), Ok(None)));
        let deny = br#"{"permissions": {"deny": ["mcp__bunshn__*"]}}"#;
        assert!(rule(&[b"\xef\xbb\xbf".as_slice(), deny].concat()).is_err());
        assert!(rule(b"{ // not JSON").is_err());
    }

    #[test]
    fn a_page_with_many_calls_fits_in_a_frame() {
        let call = |id: String| ToolCall {
            thread_id: ThreadId("t".into()),
            call_id: id,
            name: "x".into(),
            input_summary: String::new(),
            input_json: "x".repeat(30_000),
            ok: Some(true),
            output_excerpt: Some("x".repeat(4_000)),
            after_message_id: 0,
            started_at: 0,
            finished_at: None,
        };
        let mut calls = vec![call("direct".into())];
        calls.extend((0..1000).map(|n| call(format!("{SCRIPT_CALL}a/{n}"))));
        lighten(&mut calls);
        let bytes: usize = calls.iter().map(|c| c.input_json.len()).sum();
        assert!(bytes < bunshn_protocol::MAX_FRAME / 2);
        // The newest, and what is not a script's, stay whole.
        assert!(!calls[0].input_json.is_empty() && !calls[1000].input_json.is_empty());
        assert!(calls[1].input_json.is_empty());
    }
}
