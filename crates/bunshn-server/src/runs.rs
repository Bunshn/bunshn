//! Commands that a thread's agent runs on a terminal of their own (the `run_command` tool): the
//! user can watch them, type in them and stop them. They outlive the turn that started them.
//!
//! The server asks the user itself before it runs one, and no harness does. A harness's own
//! question may leave out the command, and its "always allow" may cover every other command too.
//!
//! The user's own actions (`actions.rs`) run here as well, without a question: they wrote the
//! command and pressed its button. The agent sees them and can stop them, but not start them.

use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex, mpsc::Sender},
    time::Duration,
};

use alacritty_terminal::{
    event::{Event as TermEvent, EventListener},
    grid::Dimensions as _,
    index::{Column, Point},
    term::{Config, Term, test::TermSize},
    vte::ansi::Processor,
};
use anyhow::Result;
use bunshn_protocol::{
    ApprovalDecision, ApprovalId, EphemeralEvent, Event, PermissionMode, ProjectAction, ProtoError,
    Response, Run, RunAddress, RunOp, SCRIPT_MAX, ScriptShell, ThreadId, ThreadStatus,
};
use portable_pty::CommandBuilder;
use serde_json::{Value, json};
use tokio::{
    sync::{Notify, watch},
    time::timeout,
};

use crate::{
    acp_adapter::{APPROVAL_JSON_MAX, truncate},
    actions, addresses,
    allowed::Call,
    job::{self, Ending, Tree},
    repo_actions,
    scripts::{self, Script},
    store::{Store, ThreadCtx, bad, internal, lock, now_ms},
    terminal::{self, Pty, Scroll},
};

/// How many commands one thread runs at once, and how many that have ended stay on its list.
const RUNNING_MAX: usize = 8;
const ENDED_MAX: usize = 5;
/// The size of the terminal until a client opens it.
const COLS: u16 = 120;
const ROWS: u16 = 30;
/// The lines above the screen that the agent can still read.
const HISTORY: usize = 1000;
/// How long a command may take to end after Ctrl+C.
const STOP_GRACE: Duration = Duration::from_secs(3);
/// How long `stop_command` waits for a command to be gone before it answers that it is still
/// being stopped.
const STOP_WAIT: Duration = Duration::from_secs(30);
/// The shortest time between two tellings of a new last line.
const TELL_GAP: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// The user is asked whether it may run.
    Asks,
    /// The user has answered, or nobody waits for it any more, and what follows is on its way.
    Answered,
    Runs,
    Ended,
    /// It never ran.
    Refused,
}

/// Answers the terminal owes the program, such as where the cursor is. On Windows no output comes
/// before the first one, so a client that has the terminal open cannot be the one to give them.
struct Answers(Sender<Vec<u8>>);

impl EventListener for Answers {
    fn send_event(&self, e: TermEvent) {
        if let TermEvent::PtyWrite(s) = e {
            let _ = self.0.send(s.into_bytes());
        }
    }
}

enum Screen {
    Live(Box<(Term<Answers>, Processor)>),
    /// What was on it at the end.
    Text(String),
}

impl Screen {
    fn new(answers: Answers) -> Self {
        let config = Config {
            scrolling_history: HISTORY,
            ..Config::default()
        };
        let size = TermSize::new(COLS.into(), ROWS.into());
        let term = Term::new(config, &size, answers);
        Self::Live(Box::new((term, Processor::new())))
    }

    fn text(&self) -> String {
        match self {
            Self::Text(t) => t.clone(),
            Self::Live(s) => {
                let from = Point::new(s.0.topmost_line(), Column(0));
                let to = Point::new(s.0.bottommost_line(), s.0.last_column());
                s.0.bounds_to_string(from, to).trim_end().to_owned()
            }
        }
    }

    fn last_line(&self) -> String {
        let text = self.text();
        let line = text.lines().rev().find(|l| !l.trim().is_empty());
        truncate(line.unwrap_or_default().trim(), LAST_LINE_MAX)
    }
}

/// Of the last line of a command, for the list of commands.
const LAST_LINE_MAX: usize = 160;

struct Live {
    run: Run,
    pty: Option<Pty>,
    /// While it runs: afterwards its process number may be another program's.
    tree: Option<Tree>,
    /// Its processes, taken before they were killed.
    ending: Vec<Ending>,
    out: Scroll,
    /// Its columns and rows.
    size: (u16, u16),
    screen: Screen,
    /// Somebody has opened it: from then on every client gets what it writes, until it ends, but
    /// for those that `Request::Follow` other things.
    watched: bool,
    /// It is off the list; clients hear no more of it.
    removed: bool,
    /// Nothing it started may outlive it.
    stopped: bool,
    /// Why it did not run, or who stopped it.
    note: Option<String>,
}

/// A command and its terminal.
pub struct Entry {
    thread: ThreadId,
    cwd: String,
    /// More variables for it.
    env: Vec<(&'static str, String)>,
    /// It is a script that the user ran from the chat.
    script: Option<Script>,
    approval: ApprovalId,
    phase: watch::Sender<Phase>,
    live: Mutex<Live>,
    /// It has written something, or has ended.
    news: Notify,
    /// Stands in for processes that are slow to exit.
    #[cfg(test)]
    exit_delay: Mutex<Duration>,
}

impl Entry {
    fn new(
        ctx: ThreadCtx,
        id: u64,
        command: &str,
        action: Option<String>,
        setup: bool,
        script: Option<Script>,
        phase: Phase,
    ) -> Arc<Self> {
        let env = match action.as_ref().filter(|_| script.is_none()) {
            Some(_) => vec![
                ("BUNSHN_PROJECT_DIR", ctx.project_path),
                ("BUNSHN_WORKSPACE_DIR", ctx.cwd.clone()),
            ],
            None => Vec::new(),
        };
        Arc::new(Self {
            thread: ctx.thread.id,
            cwd: ctx.cwd,
            env,
            script,
            approval: ApprovalId(uuid::Uuid::now_v7().to_string()),
            phase: watch::channel(phase).0,
            live: Mutex::new(Live {
                run: Run {
                    id,
                    command: command.to_owned(),
                    started_at: now_ms(),
                    ended_at: None,
                    code: None,
                    last_line: String::new(),
                    action,
                    setup,
                },
                pty: None,
                tree: None,
                ending: Vec::new(),
                out: Scroll::default(),
                size: (COLS, ROWS),
                screen: Screen::Text(String::new()),
                watched: false,
                removed: false,
                stopped: false,
                note: None,
            }),
            news: Notify::new(),
            #[cfg(test)]
            exit_delay: Mutex::default(),
        })
    }

    pub fn phase(&self) -> Phase {
        *self.phase.borrow()
    }

    pub fn run(&self) -> Run {
        lock(&self.live).run.clone()
    }

    fn going(&self) -> bool {
        matches!(self.phase(), Phase::Asks | Phase::Answered | Phase::Runs)
    }

    /// Whether clients have it on their list.
    fn listed(&self) -> bool {
        matches!(self.phase(), Phase::Runs | Phase::Ended)
    }

    /// The question is answered or withdrawn: only the first who says so gets `true`.
    fn claim(&self) -> bool {
        self.phase.send_if_modified(|p| {
            let asks = *p == Phase::Asks;
            if asks {
                *p = Phase::Answered;
            }
            asks
        })
    }

    fn kill(&self) {
        let mut l = lock(&self.live);
        let l = &mut *l;
        // Without one it has not started, or is ending already.
        if let Some(tree) = &l.tree {
            l.stopped = true;
            l.ending.push(tree.ending());
            tree.kill();
        }
    }

    fn refuse(&self, why: String) {
        lock(&self.live).note = Some(why);
        self.phase.send_replace(Phase::Refused);
    }

    /// Wait at most `answer` for the user to allow it, then at most `end` for it to end.
    pub async fn wait(&self, answer: Duration, end: Duration) {
        let mut phase = self.phase.subscribe();
        let asks = |p: &Phase| matches!(p, Phase::Asks | Phase::Answered);
        let _ = timeout(answer, phase.wait_for(|p| !asks(p))).await;
        let over = |p: &Phase| matches!(p, Phase::Ended | Phase::Refused);
        let _ = timeout(end, phase.wait_for(over)).await;
    }

    /// How it is, in one line for the agent.
    pub fn state(&self) -> String {
        let l = lock(&self.live);
        let note = l.note.as_deref();
        let secs = (l.run.ended_at.unwrap_or_else(now_ms) - l.run.started_at) / 1000;
        let state = match (self.phase(), l.run.code) {
            (Phase::Asks | Phase::Answered, _) => "waits until the user allows it".to_owned(),
            (Phase::Refused, _) => format!("did not run: {}", note.unwrap_or("the user said no")),
            (Phase::Runs, _) if l.stopped => format!("is being stopped, after {secs} s"),
            (Phase::Runs, _) => format!("runs, since {secs} s"),
            (Phase::Ended, code) => {
                let code = code.map(|c| match start_failure(c) {
                    Some(why) => format!(" with exit code {c}: {why}"),
                    None => format!(" with exit code {c}"),
                });
                let by = note.map(|n| format!("; {n}"));
                let [code, by] = [code, by].map(Option::unwrap_or_default);
                format!("ended after {secs} s{code}{by}")
            }
        };
        let what = match &l.run.action {
            _ if self.script.is_some() => " (a script the user ran)".to_owned(),
            Some(name) => format!(" (the user's action {name})"),
            None => String::new(),
        };
        format!("Command {}{what} {state}: {}", l.run.id, l.run.command)
    }

    /// The last `lines` lines on its terminal.
    pub fn tail(&self, lines: usize) -> String {
        let text = lock(&self.live).screen.text();
        let from = text.lines().count().saturating_sub(lines);
        text.lines().skip(from).collect::<Vec<_>>().join("\n")
    }

    fn printed(&self, store: &Mutex<Store>, data: Vec<u8>) {
        let mut l = lock(&self.live);
        let offset = l.out.push(&data);
        if let Screen::Live(s) = &mut l.screen {
            let (term, parser) = &mut **s;
            parser.advance(term, &data);
        }
        if l.watched && !l.removed {
            // Under the lock, so that the pieces go out in order.
            lock(store).ephemeral(EphemeralEvent::RunOutput {
                thread_id: self.thread.clone(),
                id: l.run.id,
                offset,
                data,
            });
        }
        drop(l);
        self.news.notify_one();
    }

    /// Tell the clients how it is now: always, or only if its last line is new.
    fn tell(&self, store: &Mutex<Store>, always: bool) {
        let mut l = lock(&self.live);
        let line = l.screen.last_line();
        if l.removed || (line == l.run.last_line && !always) {
            return;
        }
        l.run.last_line = line;
        let event = EphemeralEvent::RunChanged {
            thread_id: self.thread.clone(),
            run: l.run.clone(),
        };
        let mut store = lock(store);
        store.side_run(&event);
        store.kept(event);
    }
}

#[derive(Default)]
struct All {
    threads: HashMap<ThreadId, Vec<Arc<Entry>>>,
    last_id: u64,
}

#[derive(Clone)]
pub struct Runs {
    store: Arc<Mutex<Store>>,
    all: Arc<Mutex<All>>,
}

/// By itself PowerShell says 1 for every program that fails.
pub(crate) const POWERSHELL_EXIT: &str =
    "if (!$?) { if ($LASTEXITCODE) { exit $LASTEXITCODE }; exit 1 }";

/// Why Windows could not start a program, for the codes of which it shows no box here (see
/// `no_error_boxes` in `main.rs`).
fn start_failure(code: i32) -> Option<&'static str> {
    match code as u32 {
        0xC000_0135 if cfg!(windows) => Some("Windows could not start it, a DLL is missing"),
        0xC000_0142 if cfg!(windows) => Some("Windows could not start it (0xc0000142)"),
        _ => None,
    }
}

/// `command` in the shell that the user's terminal has, without their own settings for it: the
/// harnesses run their commands like that too.
#[allow(clippy::disallowed_methods)]
fn in_shell(command: &str) -> CommandBuilder {
    let (shell, name) = shell();
    let mut cmd = CommandBuilder::new(shell);
    if name.contains("PowerShell") {
        let command = format!("{command}\n{POWERSHELL_EXIT}");
        cmd.args(["-NoLogo", "-NoProfile", "-Command", &command]);
    } else {
        cmd.args(["-c", command]);
    }
    cmd
}

/// The shell for commands, and what agents call it.
pub fn shell() -> (std::ffi::OsString, String) {
    let shell = terminal::shell();
    let stem = Path::new(&shell).file_stem().unwrap_or_default();
    match stem.to_string_lossy().to_ascii_lowercase().as_str() {
        "pwsh" => (shell, "PowerShell 7".into()),
        "powershell" => (shell, "Windows PowerShell".into()),
        // cmd.exe has its own rules for quotes: what it runs might not be what the user allowed.
        "cmd" => ("powershell.exe".into(), "Windows PowerShell".into()),
        other => (shell, other.to_owned()),
    }
}

/// Whether the thread's agent may run `command` now, or why not. With the thread, what an answer for
/// always is about, and whether the user is not asked.
pub(crate) fn may(
    store: &Mutex<Store>,
    thread: &ThreadId,
    command: &str,
) -> Result<(ThreadCtx, Option<Call>, bool), String> {
    let st = lock(store);
    let ctx = st.ctx(thread).map_err(|e| e.message)?;
    let mode = ctx.thread.permission_mode;
    if mode == PermissionMode::Plan {
        return Err("this thread is in plan mode, in which no commands run".into());
    }
    let (at, none) = (Path::new(&ctx.cwd), Value::Null);
    let call = Call::command("Bunshn", &shell().1, command, &none, at);
    let free = mode == PermissionMode::BypassPermissions
        || (mode == PermissionMode::Auto && crate::limits::only_reads(command))
        || st.allows(thread, call.as_ref());
    Ok((ctx, call, free))
}

/// Ask the user whether the thread's agent may use one of Bunshn's own tools. They say yes to all
/// of `input`, so what a card cannot hold is refused.
pub fn ask_user(
    store: &Mutex<Store>,
    thread: &ThreadId,
    approval: &ApprovalId,
    tool: &str,
    input: &Value,
    call_id: Option<String>,
) -> Result<(), ProtoError> {
    let input_json = input.to_string();
    if input_json.len() > APPROVAL_JSON_MAX {
        return Err(bad(
            "this is too long to show the user all of it, so they were not asked and nothing was \
             done: make it shorter",
        ));
    }
    let mut st = lock(store);
    let summary = input["command"].as_str().map(str::to_owned);
    let summary = summary.unwrap_or_else(|| input_json.clone());
    let asked = Event::ApprovalRequested {
        thread_id: thread.clone(),
        approval_id: approval.clone(),
        tool_name: format!("{}__{tool}", crate::mcp::NAME),
        input_summary: summary,
        input_json,
        call_id: call_id.or_else(|| st.open_call(thread, tool)),
    };
    let busy = st.ctx(thread)?.thread.status != ThreadStatus::Idle;
    let status = busy.then_some(ThreadStatus::NeedsYou);
    st.emit(thread, status, vec![asked])
}

/// Such a question has its answer.
pub fn resolved(
    store: &Mutex<Store>,
    thread: &ThreadId,
    approval: &ApprovalId,
    decision: ApprovalDecision,
) -> Result<(), ProtoError> {
    let mut st = lock(store);
    // The turn may have ended in the meantime.
    let busy = st.ctx(thread)?.thread.status != ThreadStatus::Idle;
    let resolved = Event::ApprovalResolved {
        approval_id: approval.clone(),
        decision,
        thread_id: thread.clone(),
    };
    let status = busy.then_some(ThreadStatus::Working);
    st.emit(thread, status, vec![resolved])
}

impl Runs {
    pub fn new(store: Arc<Mutex<Store>>) -> Self {
        Self {
            store,
            all: Default::default(),
        }
    }

    /// Run `command` for the thread's agent, or ask the user first if the thread's permission mode
    /// says so. A command that is asked about or runs already is not started again.
    pub fn begin(&self, thread: &ThreadId, command: &str) -> Result<Arc<Entry>, String> {
        let mut all = lock(&self.all);
        let (ctx, call, allowed) = may(&self.store, thread, command)?;
        let head = lock(&self.store).head();
        all.last_id = head.map_err(|e| e.to_string())?.max(all.last_id + 1);
        let id = all.last_id;
        let mine = all.threads.entry(thread.clone()).or_default();
        let going = || mine.iter().filter(|e| e.going());
        // Not a script of the user: it may run in another shell, and was not allowed to the agent.
        let same = |e: &&Arc<Entry>| e.script.is_none() && lock(&e.live).run.command == command;
        if let Some(e) = going().find(same) {
            return Ok(e.clone());
        }
        if going().count() >= RUNNING_MAX {
            return Err(format!(
                "{RUNNING_MAX} commands of this thread run already; stop one with stop_command"
            ));
        }
        let phase = if allowed { Phase::Runs } else { Phase::Asks };
        let entry = Entry::new(ctx, id, command, None, false, None, phase);
        self.list_new(mine, &entry);
        drop(all);
        if allowed {
            self.start(&entry);
        } else {
            let mut card = json!({"command": command});
            lock(&self.store).offer(thread, &entry.approval, call, &mut card);
            let asked = ask_user(
                &self.store,
                thread,
                &entry.approval,
                "run_command",
                &card,
                None,
            );
            if let Err(e) = asked {
                entry.refuse(e.message);
            }
        }
        Ok(entry)
    }

    /// Run the action `name`: what the store has under it now, else the repository's, if it is
    /// trusted. One that goes on already is not started again.
    pub fn begin_action(&self, thread: &ThreadId, name: &str) -> Result<Run, ProtoError> {
        self.begin_saved(thread, name, |_, _| Ok(()), false)
            .map(|e| e.run())
    }

    /// Run the action `name` for the setup that began `at`, only as `command` and while the user
    /// still wants it in every new worktree.
    pub fn begin_setup(
        &self,
        thread: &ThreadId,
        at: i64,
        name: &str,
        command: &str,
    ) -> Result<Arc<Entry>, ProtoError> {
        let still = |st: &Store, a: &ProjectAction| {
            if !st.setup(thread).is_some_and(|s| s.started_at == at) {
                return Err(bad("the worktree is gone"));
            }
            match a.new_worktree && a.run == command {
                true => Ok(()),
                false => Err(bad("the action was changed")),
            }
        };
        self.begin_saved(thread, name, still, true)
    }

    fn begin_saved(
        &self,
        thread: &ThreadId,
        name: &str,
        check: impl Fn(&Store, &ProjectAction) -> Result<(), ProtoError>,
        setup: bool,
    ) -> Result<Arc<Entry>, ProtoError> {
        // Once: what is compared with what the user trusted is what runs.
        let reading = repo_actions::of(&self.store, thread)?;
        let mut all = lock(&self.all);
        // A held checkout is about to be removed or changed, and would be held open. Whoever holds
        // it ends the thread's commands afterwards, which waits for `all`.
        let (ctx, action, head) = {
            let st = lock(&self.store);
            let (ctx, action) = st.action(thread, name, reading.as_ref())?;
            check(&st, &action)?;
            (ctx, action, st.head().map_err(internal)?)
        };
        let mine = all.threads.entry(thread.clone()).or_default();
        let going = || mine.iter().filter(|e| e.going());
        let same = |e: &&Arc<Entry>| {
            if e.script.is_some() {
                return false;
            }
            let l = lock(&e.live);
            let its = l.run.action.as_deref();
            its.is_some_and(|n| actions::same_name(n, name))
        };
        if let Some(e) = going().find(same) {
            // The user sees what runs under the name; a setup asked for this very command.
            if setup && e.run().command != action.run {
                return Err(bad(format!(
                    "{name} runs already, with an older command; stop it first"
                )));
            }
            return Ok(e.clone());
        }
        if going().count() >= RUNNING_MAX {
            return Err(bad(format!(
                "{RUNNING_MAX} commands of this thread run already; stop one first"
            )));
        }
        // Its last run gives way to this one.
        if let Some(old) = mine.iter().position(|e| same(&e)) {
            self.drop_from_lists(&mine.remove(old));
        }
        let (run, name) = (&action.run, Some(action.name));
        let entry = Entry::new(ctx, 0, run, name, setup, None, Phase::Runs);
        self.list_new(mine, &entry);
        all.last_id = head.max(all.last_id + 1);
        lock(&entry.live).run.id = all.last_id;
        drop(all);
        if let Err(e) = self.try_start(&entry) {
            let why = format!("it could not start: {e:#}");
            entry.refuse(why.clone());
            return Err(bad(why));
        }
        Ok(entry)
    }

    /// Run a script that the user pressed play on, whatever the thread's permission mode: it is
    /// their own act. One that goes on already is not started again. `folder`: only there.
    pub fn begin_script(
        &self,
        thread: &ThreadId,
        shell: ScriptShell,
        script: &str,
        folder: Option<&str>,
    ) -> Result<Run, ProtoError> {
        if script.trim().is_empty() || script.len() > SCRIPT_MAX || script.contains('\0') {
            return Err(bad(
                "this script cannot be run: it is empty, too long or not text",
            ));
        }
        let program = scripts::find(shell).map_err(bad)?;
        let mut all = lock(&self.all);
        let (ctx, head) = {
            let st = lock(&self.store);
            (st.may_run(thread)?, st.head().map_err(internal)?)
        };
        if folder.is_some_and(|f| f != ctx.cwd) {
            return Err(bad(
                "this thread has moved to another folder; press it again",
            ));
        }
        let mine = all.threads.entry(thread.clone()).or_default();
        let same = |e: &&Arc<Entry>| {
            e.script.as_ref().is_some_and(|s| s.shell == shell)
                && lock(&e.live).run.command == script
        };
        if let Some(e) = mine.iter().filter(|e| e.going()).find(same) {
            return Ok(e.run());
        }
        if mine.iter().filter(|e| e.going()).count() >= RUNNING_MAX {
            return Err(bad(format!(
                "{RUNNING_MAX} commands of this thread run already; stop one first"
            )));
        }
        // Its last run gives way to this one.
        if let Some(old) = mine.iter().position(|e| same(&e)) {
            self.drop_from_lists(&mine.remove(old));
        }
        let name = Some(shell.run_name().to_owned());
        let source = Script { shell, program };
        let entry = Entry::new(ctx, 0, script, name, false, Some(source), Phase::Runs);
        self.list_new(mine, &entry);
        all.last_id = head.max(all.last_id + 1);
        lock(&entry.live).run.id = all.last_id;
        drop(all);
        if let Err(e) = self.try_start(&entry) {
            let why = format!("it could not start: {e:#}");
            entry.refuse(why.clone());
            return Err(bad(why));
        }
        Ok(entry.run())
    }

    /// Put a new command on its thread's list, and the oldest that have ended off it.
    fn list_new(&self, mine: &mut Vec<Arc<Entry>>, entry: &Arc<Entry>) {
        mine.push(entry.clone());
        while mine.iter().filter(|e| !e.going()).count() > ENDED_MAX {
            let oldest = mine.iter().position(|e| !e.going()).expect("counted");
            self.drop_from_lists(&mine.remove(oldest));
        }
    }

    /// The user's answer to a question about one of these commands. `None` if it is not about one.
    pub fn answer(
        &self,
        approval: &ApprovalId,
        decision: ApprovalDecision,
        message: Option<String>,
    ) -> Option<Result<(), ProtoError>> {
        let entry = {
            let all = lock(&self.all);
            let mut entries = all.threads.values().flatten();
            entries.find(|e| e.approval == *approval)?.clone()
        };
        if !entry.claim() {
            return Some(Err(bad("no such pending approval")));
        }
        let told = resolved(&self.store, &entry.thread, &entry.approval, decision);
        if decision == ApprovalDecision::Deny {
            entry.refuse(message.map_or("the user said no".to_owned(), |m| {
                format!("the user said no: {m}")
            }));
        } else {
            entry.phase.send_replace(Phase::Runs);
            self.start(&entry);
        }
        Some(told)
    }

    /// The thread's turn has ended: nobody waits for the answers any more.
    pub fn withdraw(&self, thread: &ThreadId) {
        let mine = lock(&self.all).threads.get(thread).cloned();
        for e in mine.iter().flatten().filter(|e| e.claim()) {
            let _ = resolved(&self.store, thread, &e.approval, ApprovalDecision::Deny);
            e.refuse("your turn ended before the user answered".into());
        }
    }

    fn start(&self, entry: &Arc<Entry>) {
        if let Err(e) = self.try_start(entry) {
            entry.refuse(format!("it could not start: {e:#}"));
        }
    }

    fn try_start(&self, entry: &Arc<Entry>) -> Result<()> {
        // Its output waits for this lock until there is a screen.
        let mut l = lock(&entry.live);
        // The file goes when the command has ended, or does not start.
        let (mut cmd, file) = match &entry.script {
            Some(s) => {
                let (cmd, file) = s.command(&l.run.command)?;
                (cmd, Some(file))
            }
            None => (in_shell(&l.run.command), None),
        };
        cmd.cwd(&entry.cwd);
        for (name, value) in &entry.env {
            cmd.env(name, value);
        }
        let (e, store) = (entry.clone(), self.store.clone());
        let started = terminal::start(cmd, COLS, ROWS, move |data| e.printed(&store, data))?;
        let (pty, mut child, written) = started;
        // A command without a name is the agent's; an action is the user's.
        l.tree = Some(match l.run.action {
            Some(_) => job::contain_pty(&*child),
            None => job::contain_pty_command(&*child),
        });
        l.screen = Screen::new(Answers(pty.typed.clone()));
        l.pty = Some(pty);
        l.run.started_at = now_ms();
        let gone = l.removed;
        drop(l);
        if gone {
            // The thread was closed while this began.
            entry.kill();
        }
        entry.tell(&self.store, true);

        let (e, store) = (entry.clone(), self.store.clone());
        tokio::spawn(async move {
            loop {
                e.news.notified().await;
                if !e.going() {
                    return;
                }
                e.tell(&store, false);
                tokio::time::sleep(TELL_GAP).await;
            }
        });
        let (e, store) = (entry.clone(), self.store.clone());
        std::thread::spawn(move || {
            let code = child.wait().ok().map(|s| s.exit_code() as i32);
            let (pty, tree) = {
                let mut l = lock(&e.live);
                (l.pty.take(), l.tree.take().filter(|_| l.stopped))
            };
            let mut ending = std::mem::take(&mut lock(&e.live).ending);
            if let Some(tree) = tree {
                ending.push(tree.ending());
                tree.kill();
            }
            // It has not ended while one of its processes is still there.
            while !Ending::wait(&ending) {}
            #[cfg(test)]
            {
                let delay = *lock(&e.exit_delay);
                std::thread::sleep(delay);
            }
            // Closing it ends the output, once all of it has been read. Something that the
            // command left running may keep it open.
            drop(pty);
            let _ = written.recv_timeout(STOP_GRACE);
            drop(file);
            let mut l = lock(&e.live);
            l.run.code = code.filter(|_| !l.stopped);
            l.run.ended_at = Some(now_ms());
            l.screen = Screen::Text(l.screen.text());
            drop(l);
            e.phase.send_replace(Phase::Ended);
            e.tell(&store, true);
            e.news.notify_one();
        });
        Ok(())
    }

    /// Interrupt a command as Ctrl+C does, and kill it if it still runs a moment later.
    pub fn stop(&self, entry: &Arc<Entry>, by: Option<&str>) {
        let mut l = lock(&entry.live);
        if let Some(pty) = &l.pty {
            let _ = pty.typed.send(vec![3]);
            l.stopped = true;
            l.note = by.map(|by| format!("{by} stopped it"));
        }
        drop(l);
        let entry = entry.clone();
        tokio::spawn(async move {
            entry.wait(Duration::ZERO, STOP_GRACE).await;
            entry.kill();
        });
    }

    /// [`Runs::stop`] for the agent, which is told how it is: waits until the command has ended,
    /// at most [`STOP_WAIT`].
    pub async fn stop_and_wait(&self, entry: &Arc<Entry>) {
        self.stop(entry, None);
        // One that waits for the user is not being stopped.
        let limit = match entry.phase() {
            Phase::Runs => STOP_WAIT,
            _ => 2 * STOP_GRACE,
        };
        entry.wait(Duration::ZERO, limit).await;
    }

    pub fn find(&self, thread: &ThreadId, id: u64) -> Option<Arc<Entry>> {
        let all = lock(&self.all);
        let mine = all.threads.get(thread)?;
        mine.iter().find(|e| lock(&e.live).run.id == id).cloned()
    }

    /// The thread's commands, oldest first.
    pub fn of(&self, thread: &ThreadId) -> Vec<Arc<Entry>> {
        let all = lock(&self.all);
        all.threads.get(thread).cloned().unwrap_or_default()
    }

    /// The commands that still run, of all threads, each with its thread.
    pub fn going(&self) -> Vec<(ThreadId, String)> {
        let all = lock(&self.all);
        let going = all.threads.values().flatten().filter(|e| e.going());
        going
            .map(|e| (e.thread.clone(), lock(&e.live).run.command.clone()))
            .collect()
    }

    /// `Request::GetRuns`.
    pub fn list(&self, thread: &ThreadId) -> Vec<Run> {
        let mine = self.of(thread);
        let listed = mine.iter().filter(|e| e.listed());
        listed.map(|e| lock(&e.live).run.clone()).collect()
    }

    /// `Request::GetAddresses`.
    pub fn addresses(&self, thread: &ThreadId) -> Vec<RunAddress> {
        let mine = self.of(thread);
        let going = mine.iter().filter(|e| e.phase() == Phase::Runs);
        going
            .flat_map(|e| {
                let (run, text) = {
                    let l = lock(&e.live);
                    (l.run.id, l.screen.text())
                };
                let found = addresses::of(&text).into_iter();
                found.map(move |address| RunAddress { run, address })
            })
            .collect()
    }

    /// `Request::Run`: what the user does with a command.
    pub fn act(&self, thread: &ThreadId, id: u64, op: RunOp) -> Result<Response, ProtoError> {
        let entry = self.find(thread, id).filter(|e| e.listed());
        let entry = entry.ok_or_else(|| bad("that command is no longer there"))?;
        match op {
            RunOp::Stop => self.stop(&entry, Some("the user")),
            RunOp::Remove if entry.going() => return Err(bad("that command still runs")),
            RunOp::Remove => {
                if let Some(mine) = lock(&self.all).threads.get_mut(thread) {
                    mine.retain(|e| !Arc::ptr_eq(e, &entry));
                }
                self.drop_from_lists(&entry);
            }
            RunOp::Open { .. } | RunOp::Watch => {
                let mut l = lock(&entry.live);
                l.watched = true;
                let was = l.size;
                if let RunOp::Open { cols, rows } = op {
                    l.resize(cols, rows);
                }
                return Ok(Response::RunOpened {
                    scrollback: l.out.bytes(),
                    end: l.out.end,
                    cols: was.0,
                    rows: was.1,
                });
            }
            RunOp::Resize { cols, rows } => lock(&entry.live).resize(cols, rows),
            RunOp::Input(data) => {
                let l = lock(&entry.live);
                let pty = l.pty.as_ref().ok_or_else(|| bad("the command has ended"))?;
                let _ = pty.typed.send(data);
            }
        }
        Ok(Response::Ok)
    }

    fn drop_from_lists(&self, entry: &Entry) {
        let mut l = lock(&entry.live);
        l.removed = true;
        let event = EphemeralEvent::RunRemoved {
            thread_id: entry.thread.clone(),
            id: l.run.id,
        };
        let mut store = lock(&self.store);
        store.side_run(&event);
        store.kept(event);
    }

    /// End all of the thread's commands and forget them.
    pub fn close(&self, thread: &ThreadId) {
        self.withdraw(thread);
        let mine = lock(&self.all).threads.remove(thread);
        for e in mine.iter().flatten() {
            self.drop_from_lists(e);
            e.kill();
        }
    }

    pub fn close_all(&self) {
        for e in lock(&self.all).threads.values().flatten() {
            e.kill();
        }
    }
}

impl Live {
    fn resize(&mut self, cols: u16, rows: u16) {
        let Some(pty) = &mut self.pty else {
            return;
        };
        let size = terminal::size(cols, rows);
        if pty.resize(size).is_ok()
            && let Screen::Live(s) = &mut self.screen
        {
            s.0.resize(TermSize::new(size.cols.into(), size.rows.into()));
            self.size = (size.cols, size.rows);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bunshn_protocol::Request;

    /// A command that ignores Ctrl+C and is slow to exit once killed, as on a loaded machine.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stop_answers_only_what_is_true() {
        let dir = crate::temp::temp_dir("runs");
        let mut store = Store::open(&dir.join("t.db")).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let Response::Project(p) = store.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let store = Arc::new(Mutex::new(store));
        let runs = Runs::new(store.clone());
        let command = if cfg!(windows) {
            "[Console]::TreatControlCAsInput = $true; echo ready; Start-Sleep 600"
        } else {
            "trap '' INT; echo ready; sleep 600"
        };
        let entry = runs.begin(&p.default_thread_id, command).unwrap();
        let approval = entry.approval.clone();
        let allowed = runs.answer(&approval, ApprovalDecision::AllowOnce, None);
        allowed.unwrap().unwrap();
        while !entry.tail(5).lines().any(|l| l.trim() == "ready") {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        *lock(&entry.exit_delay) = 2 * STOP_GRACE;
        let stopping = {
            let (runs, entry) = (runs.clone(), entry.clone());
            tokio::spawn(async move { runs.stop_and_wait(&entry).await })
        };
        while !lock(&entry.live).stopped {
            tokio::task::yield_now().await;
        }
        let said = entry.state();
        assert!(said.contains(" is being stopped, "), "{said}");
        stopping.await.unwrap();
        let said = entry.state();
        assert!(said.contains(" ended after "), "{said}");
    }

    /// The agent waits with no time for the command itself, and wakes between the user's no and
    /// what follows from it, which the locked store holds up here.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_refused_command_never_seems_to_run() {
        let dir = crate::temp::temp_dir("runs");
        let mut store = Store::open(&dir.join("t.db")).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let Response::Project(p) = store.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let store = Arc::new(Mutex::new(store));
        let runs = Runs::new(store.clone());
        let entry = runs.begin(&p.default_thread_id, "echo x").unwrap();
        assert!(entry.phase() == Phase::Asks);

        let held = lock(&store);
        let (r, id) = (runs.clone(), entry.approval.clone());
        let no = std::thread::spawn(move || r.answer(&id, ApprovalDecision::Deny, None));
        while entry.phase() == Phase::Asks {
            std::thread::yield_now();
        }
        assert!(!entry.listed());
        assert!(!entry.state().contains("runs"), "{}", entry.state());
        let e = entry.clone();
        let agent = tokio::spawn(async move {
            e.wait(Duration::from_secs(60), Duration::ZERO).await;
            e.state()
        });
        std::thread::sleep(Duration::from_millis(100));
        assert!(!agent.is_finished());
        drop(held);
        let said = agent.await.unwrap();
        assert!(said.contains("did not run: the user said no"), "{said}");
        no.join().unwrap().unwrap().unwrap();
    }
}
