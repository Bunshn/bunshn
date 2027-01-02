//! Bunshn server: QUIC listener, SQLite state, event log with broadcast.

#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod acp;
mod acp_adapter;
mod actions;
mod addresses;
mod allowed;
mod antigravity;
mod attachments;
mod automation;
mod automation_log;
mod branches;
mod checkpoint;
mod claude;
mod claude_rules;
mod code;
mod code_mode;
mod codex;
mod commands;
mod defaults;
mod devices;
#[cfg(test)]
#[path = "../tests/support/direct_git.rs"]
mod direct_git;
mod facts;
mod figures;
mod files;
mod folders;
mod forge;
mod git;
mod git_trust;
mod goal;
mod goalcheck;
mod grok;
mod handoff;
mod harness;
mod helpers;
mod http;
mod identity;
mod job;
mod layout;
mod limited;
mod limits;
mod lookup;
mod lsp;
mod luau;
mod marketplaces;
pub mod mcp;
mod merge;
mod message;
mod models;
mod moving;
mod near;
mod notes;
mod oauth;
mod opencode;
mod opencode_asks;
mod opencode_http;
mod plan;
mod polish;
pub mod port;
mod project_trust;
mod provider;
mod pull;
mod pull_widget;
mod questions;
mod reach;
mod rebase;
mod repo_actions;
mod resume;
mod review;
mod rights;
mod runs;
mod scripts;
mod search;
mod setup;
mod shared;
mod side_widgets;
mod skill_ask;
mod skill_check;
mod skills;
mod speak;
mod stash;
mod stated;
pub mod stdio;
mod store;
mod suggest;
#[cfg(test)]
#[path = "../tests/support/temp.rs"]
mod temp;
mod terminal;
mod transcribe;
mod turn_clock;
pub mod update;
pub mod vault;
mod widget_script;
mod widgets;
mod workspace;
mod write;

#[cfg(windows)]
#[doc(hidden)]
pub use job::share_console;

use rights::Right;
use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use acp_adapter::AcpAdapter;
use anyhow::{Context, Result};
use bunshn_protocol::{
    ALPN, AllowScope, ApprovalDecision, ApprovalId, ClientInfo, ClientMsg, EphemeralEvent,
    FACTS_PROJECTS, FrameError, MAX_ATTACHMENTS, MAX_FRAME, MessageTo, PROTOCOL_VERSION, Pairing,
    ProtoError, Provider, Request, Response, ServerMsg, TerminalOf, ThreadId, ThreadStatus, close,
    encode, read_frame, read_frame_within, write_frame,
};
use claude::ClaudeAdapter;
use codex::CodexAdapter;
use provider::ProviderAdapter;
use questions::Whose;
use quinn::{Endpoint, ServerConfig, crypto::rustls::QuicServerConfig};
use store::{Store, bad, internal, lock};
use tokio::sync::{
    OwnedSemaphorePermit, Semaphore,
    broadcast::error::{RecvError, TryRecvError},
    mpsc,
};
use tokio::task::JoinHandle;
use tokio::time::timeout_at;

/// Whoever connects could fill the memory before their token is checked, so until then they get
/// this long, may send this much (a hello is far smaller), and there are only so many of them.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_HELLO: u32 = 4096;
const MAX_STRANGERS: usize = 64;

/// How long `ListSkills` waits for the harnesses before it answers without the others.
const SKILLS_WAIT: Duration = Duration::from_secs(1);
/// How long a prompt with a `$word` waits for its harness to list its skills.
const DOLLAR_WAIT: Duration = Duration::from_secs(4);

#[derive(Clone)]
pub struct Config {
    pub data_dir: PathBuf,
    pub addr: SocketAddr,
    /// The `claude` executable; defaults to `BUNSHN_CLAUDE_BIN`, then a lookup on `PATH`.
    pub claude_bin: Option<PathBuf>,
    /// Where Claude keeps its sessions; defaults to `CLAUDE_CONFIG_DIR`, then `~/.claude`.
    pub claude_home: Option<PathBuf>,
    /// The `opencode` executable; defaults to `BUNSHN_OPENCODE_BIN`, then a lookup on `PATH`.
    pub opencode_bin: Option<PathBuf>,
    /// Speak to OpenCode through `opencode acp` instead of its HTTP API
    /// (`BUNSHN_OPENCODE_TRANSPORT=acp`).
    pub opencode_acp: bool,
    /// The `codex` executable; defaults to `BUNSHN_CODEX_BIN`, then a lookup on `PATH`.
    pub codex_bin: Option<PathBuf>,
    /// The `grok` executable; defaults to `BUNSHN_GROK_BIN`, then a lookup on `PATH`.
    pub grok_bin: Option<PathBuf>,
    /// The `agy` executable; defaults to `BUNSHN_ANTIGRAVITY_BIN`, then a lookup on `PATH`.
    pub antigravity_bin: Option<PathBuf>,
    /// GitHub REST API base for github.com pull requests; `None` means
    /// `https://api.github.com`, an empty string disables the REST path.
    pub github_api: Option<String>,
    /// More hosts to sign in to with a code, as (host, kind, client id), besides the built-in
    /// apps for github.com and gitlab.com.
    pub forge_clients: Vec<(String, bunshn_protocol::ForgeKind, String)>,
    /// The executable harnesses start as the Bunshn MCP server (`<bin> mcp`); defaults to this
    /// executable.
    pub mcp_bin: Option<PathBuf>,
    /// One executable for every language server (tests); otherwise `BUNSHN_LSP_<LANG>`, then `PATH`.
    pub lsp_bin: Option<PathBuf>,
    pub timeouts: Timeouts,
}

/// Waits that tests make shorter.
#[derive(Clone, Copy)]
pub struct Timeouts {
    /// How long a sub-thread's report is held back while its agent still has work in the
    /// background (which it may never finish: a development server).
    pub report_hold: Duration,
    /// How long an agent may take to end a cancelled turn before its process is killed.
    pub stop_grace: Duration,
    /// How long a connection has to say hello.
    pub hello: Duration,
    /// How soon a harness is asked again for the limits of its plan when the user wants that.
    pub limits_again: Duration,
    /// How often what is due is looked for.
    pub tick: Duration,
    /// How long a harness may take to list its models (`Request::HarnessModels`).
    pub models: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            report_hold: Duration::from_secs(10 * 60),
            stop_grace: acp_adapter::CANCEL_GRACE,
            hello: HELLO_TIMEOUT,
            limits_again: Duration::from_secs(10),
            tick: Duration::from_secs(20),
            models: Duration::from_secs(45),
        }
    }
}

/// What becomes of a prompt that meets a server restarting to update: kept for the next one.
enum IfRestarting {
    /// Queued at the back; `user`: the user wrote it.
    Queue { user: bool },
    /// It came from the queue (`Store::pop_prompt`): back to its place.
    PutBack(bunshn_protocol::QueuedPrompt, store::Queued),
    /// The plan it came from stays in the store (`resume.rs`), which is asked whether it still
    /// stands.
    Resume,
    /// The user has a thread that a usage limit stopped go on now, in Bunshn's words. `goal`: the
    /// limit stopped its goal too, which goes on with it.
    GoOn { goal: bool },
    /// `GoOn` on what the user picked (`Request::GoOnWith`), which is set as the turn begins.
    GoOnWith {
        goal: bool,
        to: bunshn_protocol::RunsWith,
    },
    /// It works on the thread's goal, because a user said so (`goal.rs`). `again`: by itself,
    /// since the user changed the goal, unless it was stopped meanwhile.
    Goal { again: bool },
}

pub struct Server {
    endpoint: Endpoint,
    pairing: Pairing,
    core: Arc<Core>,
    /// Held while the server runs (`SERVER_LOCK`).
    dir_lock: std::fs::File,
}

/// Shared state behind every connection: the store and the provider adapters.
struct Core {
    store: Arc<Mutex<Store>>,
    claude: ClaudeAdapter,
    opencode: opencode::OpenCode,
    codex: CodexAdapter,
    grok: AcpAdapter,
    antigravity: AcpAdapter,
    pr: workspace::PrTools,
    terminals: terminal::Terminals,
    /// Held while a harness is asked for its models; in it, when the last ask failed.
    asking: [Arc<tokio::sync::Mutex<Option<std::time::Instant>>>; 5],
    /// This core, for what it does in the background.
    me: std::sync::OnceLock<std::sync::Weak<Core>>,
    /// The executable of each harness, for `ListHarnesses`.
    bins: Vec<(Provider, std::ffi::OsString)>,
    auto: automation::Auto,
    /// Threads whose agent has the delegate rule in the instructions it last fetched.
    ruled: std::sync::Mutex<std::collections::HashSet<ThreadId>>,
    lsp: Arc<lsp::Lsps>,
    shared: shared::Shared,
    scripts: code_mode::Desk,
    timeouts: Timeouts,
    /// Turns whose agent does not have the prompt yet, and whether Stop was pressed on one.
    starting: std::sync::Mutex<std::collections::HashMap<ThreadId, bool>>,
    messages: message::Gates,
    /// Turns whose prompt waits for the user's word on a skill or on the project's settings.
    skill_asks: skill_ask::Asks,
    code: Arc<code::CodeIndex>,
    defaults: defaults::Defaults,
    plans: plan::Plans,
    voices: Arc<speak::Voices>,
    commands: Arc<commands::Commands>,
    updates: update::Updates,
    /// The connections past their hello, in connect order. Open pull requests are polled only
    /// while there is one.
    clients: Mutex<std::collections::BTreeMap<u64, (ClientInfo, quinn::Connection)>>,
    /// What an agent may ask each of them about its layout.
    apps: layout::Apps,
}

impl Core {
    /// Run blocking checkpoint work off the async runtime.
    async fn blocking(
        &self,
        f: impl FnOnce(&Mutex<Store>, &checkpoint::Checkpoints) -> Result<Response, ProtoError>
        + Send
        + 'static,
    ) -> Result<Response, ProtoError> {
        let store = self.store.clone();
        let cp = lock(&store).checkpoints();
        tokio::task::spawn_blocking(move || f(&store, &cp))
            .await
            .map_err(internal)?
    }

    /// Tell the clients the git status once files were put back.
    async fn after_revert(
        &self,
        id: ThreadId,
        res: Result<Response, ProtoError>,
    ) -> Result<Response, ProtoError> {
        if res.is_ok() {
            let store = self.store.clone();
            let of = id.clone();
            let refresh = move || workspace::refresh_quiet(&store, &of);
            tokio::task::spawn_blocking(refresh)
                .await
                .map_err(internal)?;
        }
        // The checkout was held for it (`checkpoint::held`).
        self.send_held_back(&[id]);
        res
    }

    /// Whether `token` is a paired device's. Never a pairing code: none is spent here.
    fn paired(&self, token: &str) -> Result<bool> {
        Ok(devices::check(lock(&self.store).db(), token, devices::now())?.is_some())
    }

    /// `Request::ListClients`: the newest connections first.
    fn client_list(&self) -> Result<Response, ProtoError> {
        let known = devices::list(lock(&self.store).db(), devices::now()).map_err(internal_err)?;
        let open: Vec<ClientInfo> = lock(&self.clients)
            .values()
            .rev()
            .filter(|(_, conn)| conn.close_reason().is_none())
            .map(|(client, _)| client.clone())
            .collect();
        let mut list: Vec<ClientInfo> = Vec::new();
        for c in open.into_iter().chain(known) {
            if c.device.is_none() || list.iter().all(|have| have.device != c.device) {
                list.push(c);
            }
        }
        Ok(Response::Clients(list))
    }

    /// Snapshot the work tree before the provider sees the prompt, which does not wait for long.
    async fn snapshot_before(&self, ctx: &store::ThreadCtx, turn_id: &bunshn_protocol::TurnId) {
        let (store, ctx, turn) = (self.store.clone(), ctx.clone(), turn_id.clone());
        let by = std::time::Instant::now() + checkpoint::BEFORE_LIMIT;
        let (done, wait) = tokio::sync::oneshot::channel::<()>();
        // Not a thread of the runtime: a late one goes on, and the server's end would wait for it.
        std::thread::spawn(move || {
            checkpoint::snapshot_before(&store, &ctx, &turn, by);
            drop(done);
        });
        let _ = timeout_at(by.into(), wait).await;
    }

    /// The thread's agent fetched its instructions, with the delegate rule or without.
    fn ruled(&self, thread: &ThreadId, with_rule: bool) {
        let mut ruled = lock(&self.ruled);
        if with_rule {
            ruled.insert(thread.clone());
        } else {
            ruled.remove(thread);
        }
    }

    /// Start a turn with a prompt the user sent.
    async fn send_prompt(
        &self,
        thread_id: bunshn_protocol::ThreadId,
        text: String,
    ) -> Result<(), ProtoError> {
        self.start_prompt(thread_id, text, IfRestarting::Queue { user: true })
            .await
    }

    /// Start a turn: snapshot, then hand the prompt to the thread's harness.
    async fn start_prompt(
        &self,
        thread_id: bunshn_protocol::ThreadId,
        text: String,
        keep: IfRestarting,
    ) -> Result<(), ProtoError> {
        // It is for the harness, not the model: nothing may stand before it, and what the next
        // prompt has to tell the agent waits for that one.
        let compact = provider::is_compact(&text);
        if compact {
            let ctx = lock(&self.store).ctx(&thread_id)?;
            let why = if ctx.thread.provider == Provider::Grok {
                Some("Grok cannot compact from here")
            } else if ctx.session_id.is_none() {
                Some("there is nothing to compact yet")
            } else {
                None
            };
            if let Some(why) = why {
                // Waiting cures neither: from the queue it goes, and the chat says why.
                if matches!(keep, IfRestarting::PutBack(..)) {
                    let why = format!("The conversation was not compacted: {why}");
                    return lock(&self.store).note(&thread_id, why);
                }
                return Err(crate::store::bad(why));
            }
        }
        // A prompt of the user closes the questions that wait (`Store::begin`). No other may: it
        // waits in the queue. An answer comes from there too, once they are closed.
        let user = match &keep {
            IfRestarting::Queue { user } => *user,
            IfRestarting::PutBack(prompt, _) => prompt.user,
            IfRestarting::Resume | IfRestarting::GoOn { .. } | IfRestarting::GoOnWith { .. } => {
                false
            }
            IfRestarting::Goal { .. } => true,
        };
        let queued = match &keep {
            IfRestarting::PutBack(_, queued) => Some(*queued),
            _ => None,
        };
        let answer = queued.is_some_and(|q| q.answer);
        let keep_goal = match &keep {
            IfRestarting::Goal { again } => Some(*again),
            _ => None,
        };
        let from = match (user, answer) {
            _ if matches!(keep, IfRestarting::Goal { .. }) => Whose::Other,
            (true, false) => Whose::User(queued.map_or_else(message::written, |q| q.written)),
            (true, true) => Whose::Card,
            (false, true) => Whose::MainAgent,
            (false, false) => Whose::Other,
        };
        let mut text = text;
        if !matches!(keep, IfRestarting::Goal { .. })
            && let Some(word) = bunshn_client::goals::command(&text)
        {
            // Only what a user wrote as a message of their own is a command. From anybody else, and
            // in the answer to an agent's question, Claude would take it for one, without a cap.
            if user && !answer {
                {
                    let st = lock(&self.store);
                    if !st.free(&st.ctx(&thread_id)?.thread) {
                        return Err(bad("a turn is already in progress"));
                    }
                }
                let queued = matches!(keep, IfRestarting::PutBack(..));
                return match Box::pin(self.goal_word(&thread_id, word, &text)).await {
                    // Nobody waits for the answer, and it would block the queue.
                    Err(e) if queued => {
                        let why = format!("The goal did not start: {}", e.message);
                        lock(&self.store).note(&thread_id, why)
                    }
                    done => done.map(drop),
                };
            }
            text = format!("[Bunshn] Not a command:\n{text}");
        }
        if commands::is_clear(&text) && (user || !lock(&self.store).asks(&thread_id)) {
            return self.clear_context(&thread_id, &text).await;
        }
        // Its harness changed: the agent it had must not stay.
        let mut switched = false;
        let (ctx, turn_id) = {
            let mut store = lock(&self.store);
            if !user && store.asks(&thread_id) {
                return Err(bad("the agent waits for the user's answer"));
            }
            // Kept for the server that starts after the update.
            if matches!(keep, IfRestarting::Resume) {
                if store.restarting {
                    return Err(bad("Bunshn is restarting to update"));
                }
                store.may_resume(&thread_id)?;
            }
            // A goal that a usage limit held up goes on with its thread, if it is the user or the
            // user's plan that has it go on. Not by the text: anybody can write that.
            let by_user = matches!(
                keep,
                IfRestarting::Resume | IfRestarting::GoOn { .. } | IfRestarting::GoOnWith { .. }
            );
            let held = match keep {
                IfRestarting::Resume => store.goal_limited(&thread_id),
                IfRestarting::GoOn { goal } | IfRestarting::GoOnWith { goal, .. } => goal,
                _ => false,
            };
            // The same for one that waits for its worktree (`setup.rs`).
            if store.restarting || store.setup_waits(&thread_id) {
                return match keep {
                    IfRestarting::Queue { user } => store.queue_prompt(&thread_id, &text, user),
                    IfRestarting::PutBack(prompt, queued) => store.requeue(&prompt, queued),
                    IfRestarting::Resume => Ok(()),
                    // From the queue it would go on without its goal.
                    IfRestarting::GoOn { goal: false } => {
                        store.queue_prompt(&thread_id, &text, false)
                    }
                    IfRestarting::GoOn { .. }
                    | IfRestarting::GoOnWith { .. }
                    | IfRestarting::Goal { .. } => Err(bad(match store.restarting {
                        true => "Bunshn is restarting to update",
                        false => "the thread waits for its worktree",
                    })),
                };
            }
            // Under the same lock as the turn's begin, and before anything takes the limit away.
            if let IfRestarting::GoOnWith { to, .. } = &keep {
                switched = store.go_to(&thread_id, to)?;
                store.user_sent_on(&thread_id)?;
            }
            let run = match keep {
                IfRestarting::Goal { again } => {
                    if again && !store.goal_again(&thread_id) {
                        return Err(bad("the goal was stopped"));
                    }
                    Some(store.goal_run(&thread_id)?)
                }
                _ if held => store.goal_run(&thread_id).ok(),
                _ => None,
            };
            let begun = if compact {
                store.begin_own_turn(&thread_id, &text)?
            } else if by_user {
                store.begin_resumed(&thread_id, &text)?
            } else {
                store.begin_turn(&thread_id, &text)?
            };
            let mut begun: (store::ThreadCtx, _) = begun;
            if run.is_some() {
                if let Err(e) = store.goal_begins(&thread_id) {
                    let (ctx, turn_id) = begun;
                    drop(store);
                    self.end_before_start(&ctx, turn_id);
                    return Err(e);
                }
                begun.0.goal = run;
            }
            if let Whose::User(written) = from {
                store.user_began(&begun.1, written)?;
                if !compact {
                    store.mark_typed(&thread_id, Some(&begun.1), written, false)?;
                }
            }
            // The goal's words are the user's, but one that goes on again is no new wish.
            if matches!(keep_goal, Some(false)) && text.starts_with("/goal ") {
                store.mark_typed(&thread_id, Some(&begun.1), store::now_ms(), true)?;
            }
            begun.0.before = store.about_questions(&begun.0.thread, &text, from);
            // Under the store lock: whoever sees the thread working finds it here.
            lock(&self.starting).insert(thread_id.clone(), false);
            begun
        };
        if switched {
            self.end_session(&thread_id).await;
        }
        self.run_turn(ctx, turn_id, text, Vec::new()).await
    }

    /// Hand the prompt of a turn that has begun to the harness. The one way there is: what has to
    /// be asked before stands here. `once`: what the user allowed for this prompt.
    async fn run_turn(
        &self,
        mut ctx: store::ThreadCtx,
        turn_id: bunshn_protocol::TurnId,
        text: String,
        once: Vec<String>,
    ) -> Result<(), ProtoError> {
        let thread_id = ctx.thread.id.clone();
        self.learn_behind(ctx.thread.provider);
        let compact = provider::is_compact(&text);
        let text = match &ctx.goal {
            Some(run) => run.prompt(ctx.thread.provider),
            None if text == resume::GO_ON && ctx.session_id.is_none() => {
                match lock(&self.store).never_had(&thread_id) {
                    Some(asked) => format!("{text} What the user asked:\n\n{asked}"),
                    None => text,
                }
            }
            None => text,
        };
        self.snapshot_before(&ctx, &turn_id).await;
        if self.asks_about_git(&ctx, &turn_id, &text, &once).await {
            return Ok(());
        }
        // After the snapshot, which can take long: a file could change meanwhile.
        if self
            .asks_about_project(&mut ctx, &turn_id, &text, &once)
            .await
        {
            return Ok(());
        }
        // Boxed: asking a harness is a large future, and `run_turn` stands deep in others.
        let dollar = Box::pin(self.dollar_skills(&ctx, &text)).await;
        if (self.asks_about_skill(&ctx, &turn_id, &text, &once, &dollar)).await {
            return Ok(());
        }
        if lock(&self.starting).get(&thread_id) == Some(&true) {
            lock(&self.starting).remove(&thread_id);
            self.end_before_start(&ctx, turn_id);
            return Ok(());
        }
        // A harness runs a slash command or skill only when the prompt starts with it.
        let command = text.starts_with('/');
        ctx.asked = text.clone();
        let text = match &ctx.rewind_note {
            // It waits for a prompt that can carry it.
            Some(note) if command => {
                lock(&self.store).keep_rewind_note(&thread_id, Some(note));
                text
            }
            Some(note) => format!("{note}\n\n{text}"),
            _ => text,
        };
        // Every prompt but a compact or a slash command carries the delegate rule and the
        // project's steering: the tool server's instructions alone did not make a real agent
        // delegate. A reminder of the rule is enough for an agent that has it in those.
        let named = skills::sentence(&dollar);
        let text = if compact {
            text
        } else if command {
            // Behind it: the command has to stay first.
            match named {
                Some(named) => format!("{text}\n\n{named}"),
                None => text,
            }
        } else {
            let mut before = notes::in_front(&self.store, &ctx, &turn_id).await;
            let mut store = lock(&self.store);
            if let Some(mut rule) = mcp::delegate_rule(&store, &thread_id) {
                // Codex shows the instructions only once it looks its tools up, and Grok is
                // not known to show them. A session that started before the mode has none.
                if matches!(
                    ctx.thread.provider,
                    Provider::ClaudeCode | Provider::OpenCode
                ) && lock(&self.ruled).contains(&thread_id)
                    && store.mcp_server(&ctx.thread).is_some()
                {
                    rule = mcp::delegate_reminder(rule);
                }
                before += &format!("[Bunshn:{rule}]\n\n");
            }
            let steering = store.steering(&thread_id);
            if !steering.is_empty() {
                before +=
                    &format!("[Bunshn: The user's steering for this project:\n{steering}]\n\n");
            }
            before += &store.how_read(&thread_id, Some(&turn_id));
            let named = named.map(|n| format!("{n}\n\n")).unwrap_or_default();
            before + &ctx.before + &named + &text
        };
        let provider = ctx.thread.provider;
        match provider {
            Provider::ClaudeCode => self.claude.send_turn(ctx, turn_id, text).await,
            Provider::OpenCode => self.opencode.send_turn(ctx, turn_id, text).await,
            Provider::Codex => self.codex.send_turn(ctx, turn_id, text).await,
            Provider::Grok => self.grok.send_turn(ctx, turn_id, text).await,
            Provider::Antigravity => self.antigravity.send_turn(ctx, turn_id, text).await,
        }
        // Stop came while the harness took the prompt: now it can be told.
        let stopped = lock(&self.starting).remove(&thread_id);
        if stopped == Some(true) {
            self.interrupt(&thread_id, provider).await?;
        }
        Ok(())
    }

    /// Stop was pressed before the agent had the prompt: it does not get it.
    fn end_before_start(&self, ctx: &store::ThreadCtx, turn_id: bunshn_protocol::TurnId) {
        let thread_id = &ctx.thread.id;
        // What that prompt would have told the agent waits for the next one.
        lock(&self.store).keep_rewind_note(thread_id, ctx.rewind_note.as_deref());
        let ended = bunshn_protocol::Event::TurnCompleted {
            thread_id: thread_id.clone(),
            turn_id,
            ok: false,
            error: Some("interrupted".to_owned()),
            usage: None,
        };
        let idle = Some(bunshn_protocol::ThreadStatus::Idle);
        if let Err(e) = checkpoint::emit(&self.store, thread_id, idle, vec![ended]) {
            eprintln!("stop: failed to record it: {}", e.message);
        }
    }

    /// Stop the thread's running turn, also one whose agent does not have its prompt yet.
    async fn stop_turn(&self, thread_id: &ThreadId) -> Result<(), ProtoError> {
        self.cancel_resume(thread_id);
        lock(&self.store).goal_stays(thread_id);
        self.end_turn(thread_id).await
    }

    /// [`Self::stop_turn`], but a goal that was changed goes on after it.
    async fn end_turn(&self, thread_id: &ThreadId) -> Result<(), ProtoError> {
        if self.drop_skill_ask(thread_id) {
            return Ok(());
        }
        let provider = lock(&self.store).ctx(thread_id)?.thread.provider;
        if let Some(stopped) = lock(&self.starting).get_mut(thread_id) {
            *stopped = true;
            return Ok(());
        }
        self.interrupt(thread_id, provider).await
    }

    /// Give the user's `text` to the running turn. False when its harness did not take it.
    async fn steer_turn(&self, ctx: &store::ThreadCtx, text: &str) -> bool {
        match ctx.thread.provider {
            Provider::ClaudeCode => self.claude.steer(ctx, text).await,
            Provider::OpenCode => self.opencode.steer(ctx, text).await,
            Provider::Codex => self.codex.steer(ctx, text).await,
            Provider::Grok => self.grok.steer(ctx, text).await,
            Provider::Antigravity => self.antigravity.steer(ctx, text).await,
        }
    }

    async fn interrupt(&self, thread_id: &ThreadId, provider: Provider) -> Result<(), ProtoError> {
        let turn = lock(&self.store).open_turn(thread_id);
        self.scripts.stop(thread_id, turn);
        match provider {
            Provider::ClaudeCode => self.claude.interrupt(thread_id).await,
            Provider::OpenCode => self.opencode.interrupt(thread_id).await,
            Provider::Codex => self.codex.interrupt(thread_id).await,
            Provider::Grok => self.grok.interrupt(thread_id).await,
            Provider::Antigravity => self.antigravity.interrupt(thread_id).await,
        }
    }

    /// `/clear`: end the thread's agent and forget its session. No turn: the next prompt starts
    /// with an empty context.
    async fn clear_context(
        &self,
        thread_id: &bunshn_protocol::ThreadId,
        text: &str,
    ) -> Result<(), ProtoError> {
        {
            let st = lock(&self.store);
            if !st.free(&st.ctx(thread_id)?.thread) {
                return Err(bad("a turn is already in progress"));
            }
        }
        // First, so the old agent cannot store its session id again.
        self.end_session(thread_id).await;
        lock(&self.store).clear_context(thread_id, text)
    }

    /// `Request::SendWithFiles`: name the uploads in the message, then send or queue it.
    async fn send_with_files(
        &self,
        files: Vec<String>,
        thread_id: ThreadId,
        text: String,
        queue: bool,
    ) -> Result<Response, ProtoError> {
        let _held = attachments::hold(&files).map_err(bad)?;
        let (full, made) = self.attach(&thread_id, &files, &text)?;
        let again = thread_id.clone();
        let req = if queue {
            Request::QueuePrompt {
                thread_id,
                text: full,
            }
        } else {
            Request::SendPrompt {
                thread_id,
                text: full,
            }
        };
        let done = Box::pin(self.handle(req)).await;
        let data_dir = lock(&self.store).data_dir().to_path_buf();
        if done.is_err() {
            attachments::give_back(&data_dir, &again, &made);
        }
        done
    }

    /// `text` with the uploads `files` named in it, which are now `thread_id`'s, and those of
    /// them to give back if the message is refused.
    pub(crate) fn attach(
        &self,
        thread_id: &ThreadId,
        files: &[String],
        text: &str,
    ) -> Result<(String, Vec<String>), ProtoError> {
        let (named, rest) = bunshn_protocol::split_attachments(text);
        if files.is_empty() && named.is_empty() {
            return Ok((text.to_owned(), Vec::new()));
        }
        let goal = bunshn_client::goals::command(&rest).is_some();
        if goal || commands::is_clear(&rest) || provider::is_compact(&rest) || rest.trim() == "/mcp"
        {
            return Err(bad(format!("{} takes no files", rest.trim())));
        }
        let data_dir = {
            let store = lock(&self.store);
            store.ctx(thread_id)?;
            store.data_dir().to_path_buf()
        };
        if named.len() + files.len() > MAX_ATTACHMENTS {
            return Err(bad(format!(
                "a prompt takes at most {MAX_ATTACHMENTS} files"
            )));
        }
        let mut paths = attachments::bring(&data_dir, thread_id, &named).map_err(bad)?;
        let adopted = attachments::adopt(&data_dir, thread_id, files).map_err(bad)?;
        paths.extend(adopted.paths);
        let full = bunshn_protocol::with_attachments(&paths, &rest);
        Ok((full, adopted.made))
    }

    /// Answer with a yes that stays: the call goes on the list of what is allowed, and its harness
    /// hears "once".
    async fn allow_for(
        &self,
        approval_id: ApprovalId,
        scope: AllowScope,
    ) -> Result<Response, ProtoError> {
        let added = lock(&self.store).add_allowed(&approval_id, scope)?;
        let always = ApprovalDecision::AllowAlways;
        let told = self.answer_approval(approval_id, always, None).await;
        if told.is_err() {
            lock(&self.store).undo_allowed(&added);
        }
        told
    }

    async fn answer_approval(
        &self,
        approval_id: ApprovalId,
        decision: ApprovalDecision,
        message: Option<String>,
    ) -> Result<Response, ProtoError> {
        let id = approval_id.clone();
        let told = self.pass_answer(approval_id, decision, message).await;
        if told.is_ok() {
            lock(&self.store).answered(&id);
        }
        told
    }

    /// Give the user's answer to whoever asked.
    async fn pass_answer(
        &self,
        approval_id: ApprovalId,
        decision: ApprovalDecision,
        message: Option<String>,
    ) -> Result<Response, ProtoError> {
        let deny = decision == ApprovalDecision::Deny;
        let message = message.filter(|m| deny && !m.trim().is_empty());
        let asker = lock(&self.store).asker(&approval_id);
        if let Some(thread_id) = asker {
            self.decline_waiting(&thread_id, &approval_id, decision, message)
                .await?;
            return Ok(Response::Ok);
        }
        let runs = self.terminals.runs.clone();
        let (id, why) = (approval_id.clone(), message.clone());
        if let Some(told) = self.shared.answer(&id, decision, why.clone(), Vec::new()) {
            return told.map(|()| Response::Ok);
        }
        let own = tokio::task::spawn_blocking(move || runs.answer(&id, decision, why));
        if let Some(told) = own.await.map_err(internal)? {
            return told.map(|()| Response::Ok);
        }
        if let Some(told) = self.answer_skill(&approval_id, decision).await {
            let thread_id = told?;
            if let Some(text) = message {
                self.queue_user_prompt(&thread_id, text).await?;
            }
            return Ok(Response::Ok);
        }
        // No turn will end to send what was queued while it waited.
        let outside = self.opencode.asked_outside_turn(&approval_id);
        let left = if self.opencode.has_approval(&approval_id) {
            self.opencode
                .answer_approval(&approval_id, decision, message)
                .await?
        } else if self.codex.has_approval(&approval_id) {
            self.codex
                .answer_approval(&approval_id, decision, message)
                .await?
        } else if self.grok.has_approval(&approval_id) {
            self.grok
                .answer_approval(&approval_id, decision, message)
                .await?
        } else if self.antigravity.has_approval(&approval_id) {
            self.antigravity
                .answer_approval(&approval_id, decision, message)
                .await?
        } else {
            self.claude
                .answer_approval(&approval_id, decision, message)
                .await?
        };
        if let Some((thread_id, text)) = left {
            self.queue_user_prompt(&thread_id, text).await?;
        }
        if let Some(thread_id) = outside {
            self.send_queued(&thread_id).await;
        }
        Ok(Response::Ok)
    }

    async fn handle(&self, req: Request) -> Result<Response, ProtoError> {
        match req {
            Request::StartWithFiles { files, start } => self.start_thread(start, files, None).await,
            Request::SendWithFiles {
                files,
                thread_id,
                text,
                queue,
            } => self.send_with_files(files, thread_id, text, queue).await,
            Request::FindFiles { to, query, limit } => {
                let Some(root) = lock(&self.store).workspace_of(&to)? else {
                    return Ok(Response::Paths(Vec::new()));
                };
                let code = self.code.clone();
                let limit = limit.min(200) as usize;
                tokio::task::spawn_blocking(move || code.find_files(&root, &query, limit))
                    .await
                    .map(Response::Paths)
                    .map_err(internal)
            }
            Request::ReadAttached { to, at } => {
                let data_dir = {
                    let store = lock(&self.store);
                    if let Some(thread) = to.thread() {
                        store.ctx(thread)?;
                    }
                    store.data_dir().to_path_buf()
                };
                tokio::task::spawn_blocking(move || attachments::read(&data_dir, &at))
                    .await
                    .map_err(internal)?
                    .map(Response::Image)
                    .map_err(bad)
            }
            Request::Upload { to, name, bytes } => {
                let (data_dir, drafts) = {
                    let store = lock(&self.store);
                    if let Some(thread) = to.thread() {
                        store.ctx(thread)?;
                    }
                    (store.data_dir().to_path_buf(), store.drafts()?)
                };
                let stage = move || attachments::stage(&data_dir, &name, &bytes, &drafts);
                tokio::task::spawn_blocking(stage)
                    .await
                    .map_err(internal)?
                    .map(Response::Uploaded)
                    .map_err(bad)
            }
            Request::SendPrompt { thread_id, text } | Request::QueuePrompt { thread_id, text }
                if text.trim() == "/mcp" =>
            {
                self.restart_agent(&thread_id).await?;
                lock(&self.store).sent(MessageTo::Thread(thread_id), &text);
                Ok(Response::Ok)
            }
            Request::ClearContext { thread_id } => {
                let ctx = lock(&self.store).ctx(&thread_id)?;
                let nothing = ctx.rewind_note.is_none() && ctx.thread.handoff.is_none();
                if ctx.session_id.is_none() && nothing {
                    return Err(bad("the agent already starts fresh"));
                }
                self.clear_context(&thread_id, "").await?;
                lock(&self.store).sides_after(&Request::ClearContext {
                    thread_id: thread_id.clone(),
                });
                self.send_queued(&thread_id).await;
                Ok(Response::Ok)
            }
            Request::PreviewHandoff { thread_id } => {
                let store = self.store.clone();
                tokio::task::spawn_blocking(move || handoff::preview(&store, &thread_id))
                    .await
                    .map_err(internal)?
            }
            Request::RestartAgent { thread_id } => {
                self.restart_agent(&thread_id).await?;
                lock(&self.store).sides_after(&Request::RestartAgent { thread_id });
                Ok(Response::Ok)
            }
            Request::ListToolServers { thread_id, start } => {
                self.tool_servers(&thread_id, start).await
            }
            Request::SendPrompt { thread_id, text } | Request::QueuePrompt { thread_id, text }
                if bunshn_client::goals::command(&text).is_some() =>
            {
                let word = bunshn_client::goals::command(&text).expect("asked above");
                self.goal_word(&thread_id, word, &text).await
            }
            Request::SetGoal {
                thread_id,
                text,
                cap,
                anyway,
            } => self.set_goal(&thread_id, &text, cap, anyway).await,
            Request::PauseGoal { thread_id } => self.pause_goal(&thread_id).await,
            Request::ResumeGoal { thread_id, cap } => self.resume_goal(&thread_id, cap).await,
            Request::ClearGoal { thread_id } => self.clear_goal(&thread_id).await,
            Request::SendPrompt { thread_id, text } => {
                if let Err(e) = lock(&self.store).user_wrote(&thread_id) {
                    eprintln!("automation: resetting the budget: {}", e.message);
                }
                let cleared = commands::is_clear(&text);
                self.send_prompt(thread_id.clone(), text).await?;
                // No turn will end to send what was held.
                if cleared {
                    self.send_queued(&thread_id).await;
                }
                Ok(Response::Ok)
            }
            Request::QueuePrompt { thread_id, text } => {
                self.queue_user_prompt(&thread_id, text).await?;
                Ok(Response::Ok)
            }
            Request::SteerPrompt {
                thread_id,
                text,
                files,
            } => {
                if text.starts_with('/') {
                    return self.send_with_files(files, thread_id, text, true).await;
                }
                let _held = attachments::hold(&files).map_err(bad)?;
                let (full, made) = self.attach(&thread_id, &files, &text)?;
                let done = self
                    .steer(&thread_id, full, true, false, message::written())
                    .await;
                let data_dir = lock(&self.store).data_dir().to_path_buf();
                if done.is_err() {
                    attachments::give_back(&data_dir, &thread_id, &made);
                }
                done.map(|()| Response::Ok)
            }
            Request::SendQueuedNow { thread_id, id } => {
                let (p, queued) = lock(&self.store).take_queued(&thread_id, id)?;
                let sent = self
                    .steer(
                        &thread_id,
                        p.text.clone(),
                        p.user,
                        queued.answer,
                        queued.written,
                    )
                    .await;
                if sent.is_err() {
                    lock(&self.store).requeue(&p, queued)?;
                }
                sent.map(|()| Response::Ok)
            }
            Request::Mcp { token, message } => mcp::handle(self, &token.0, &message).await,
            Request::LspDiagnostics { thread_id, path } => {
                self.lsp_may_run(&thread_id)?;
                let (root, path) = lock(&self.store).ctx(&thread_id)?.place(&path);
                let d = self
                    .lsp
                    .diagnostics(&root, &path, Duration::from_secs(15))
                    .await
                    .map_err(crate::store::bad)?;
                Ok(Response::Diagnostics {
                    diagnostics: d.list,
                    pending: d.pending,
                })
            }
            // Only from `serve_connection`, which knows who asks.
            Request::AllowLanguageServers { thread_id } => {
                let mut store = lock(&self.store);
                let project = store.ctx(&thread_id)?.thread.project_id;
                store.trust_project(&project, lsp::YES)?;
                Ok(Response::Ok)
            }
            Request::LspHover {
                thread_id,
                path,
                line,
                column,
            } => {
                self.lsp_may_run(&thread_id)?;
                let (root, path) = lock(&self.store).ctx(&thread_id)?.place(&path);
                let text = self.lsp.hover(&root, &path, line, column).await;
                text.map(Response::Text).map_err(crate::store::bad)
            }
            req @ (Request::CodeOutline { .. }
            | Request::CodeSearch { .. }
            | Request::CodeMap { .. }) => {
                let id = req.thread_id().cloned().expect("thread request");
                let ctx = lock(&self.store).ctx(&id)?;
                let root = PathBuf::from(&ctx.cwd);
                let code = self.code.clone();
                tokio::task::spawn_blocking(move || match req {
                    Request::CodeOutline { path, .. } => {
                        let (root, rel) = ctx.place(&path);

                        let place = |s| bunshn_protocol::CodeSymbol {
                            path: path.replace('\\', "/"),
                            ..s
                        };
                        code.outline(&root, &rel)
                            .map(|l| Response::Symbols(l.into_iter().map(place).collect()))
                    }
                    Request::CodeSearch { query, .. } => {
                        Ok(Response::Symbols(code.search(&root, &query, 100)))
                    }
                    _ => {
                        let mut files = code.map(&root, &[]);
                        code::trim_map(&mut files, code::MAP_SYMBOLS);
                        Ok(Response::CodeMap(files))
                    }
                })
                .await
                .map_err(|e| crate::store::bad(e.to_string()))?
                .map_err(crate::store::bad)
            }
            // On a connection of their own: a search keeps nobody else from the store.
            req @ (Request::Search { .. } | Request::FindInThread { .. }) => {
                let file = lock(&self.store).data_dir().join("bunshn.db");
                tokio::task::spawn_blocking(move || {
                    let db = search::open(&file)?;
                    match req {
                        Request::FindInThread {
                            thread_id,
                            text,
                            before,
                        } => search::in_thread(&db, &thread_id, &text, before).map(Response::Found),
                        Request::Search { query } => {
                            search::threads(&db, &query).map(Response::Search)
                        }
                        _ => unreachable!("matched above"),
                    }
                })
                .await
                .map_err(internal)?
                .map_err(internal)
            }
            Request::SaveAutomation(a) => self.save_automation(*a).await.map(Response::Automation),
            Request::RunAutomation { id } => {
                let a = lock(&self.store).automation(&id)?;
                self.run_automation(a, None).await;
                Ok(Response::Ok)
            }
            Request::GetAutomationLogs => lock(&self.store)
                .automation_logs()
                .map(Response::AutomationLogs),
            Request::SetAutomationOptions { id, options } => {
                lock(&self.store).set_automation_options(&id, options)
            }
            Request::DraftAutomation { project_id, text } => {
                Box::pin(self.draft_automation(project_id, text)).await
            }
            Request::CancelResume { thread_id } => {
                self.cancel_resume(&thread_id);
                Ok(Response::Ok)
            }
            Request::GoOn {
                thread_id,
                provider,
            } => {
                // Asked first: what follows takes the limit away, and pauses the goal.
                let goal = lock(&self.store).goal_limited(&thread_id);
                if let Some(provider) = provider {
                    let switch = Request::SetThreadProvider {
                        thread_id: thread_id.clone(),
                        provider,
                        model: None,
                    };
                    Box::pin(self.handle(switch)).await?;
                }
                // The words are Bunshn's: the threads below keep their count.
                lock(&self.store).user_sent_on(&thread_id)?;
                let go = resume::GO_ON.to_owned();
                self.start_prompt(thread_id, go, IfRestarting::GoOn { goal })
                    .await?;
                Ok(Response::Ok)
            }
            Request::GoOnWith {
                thread_id,
                provider,
                model,
                effort,
                extra,
            } => {
                let goal = lock(&self.store).goal_limited(&thread_id);
                let to = bunshn_protocol::RunsWith {
                    provider,
                    model,
                    effort,
                    extra,
                };
                let go = resume::GO_ON.to_owned();
                self.start_prompt(thread_id, go, IfRestarting::GoOnWith { goal, to })
                    .await?;
                Ok(Response::Ok)
            }
            Request::HarnessModels { provider } => self
                .harness_models(provider)
                .await
                .map(Response::HarnessModels),
            Request::Interrupt { thread_id } => {
                self.stop_turn(&thread_id).await?;
                Ok(Response::Ok)
            }
            Request::AnswerApproval {
                approval_id,
                decision: ApprovalDecision::AllowAlways,
                ..
            } if lock(&self.store).lasting(&approval_id) => {
                self.allow_for(approval_id, AllowScope::Thread).await
            }
            Request::AllowFor { approval_id, scope } => self.allow_for(approval_id, scope).await,
            Request::AnswerApproval {
                approval_id,
                decision,
                message,
            } => self.answer_approval(approval_id, decision, message).await,
            Request::AllowWithKeys { approval_id, keys } => {
                let once = bunshn_protocol::ApprovalDecision::AllowOnce;
                let told = self.shared.answer(&approval_id, once, None, keys);
                told.unwrap_or_else(|| {
                    Err(ProtoError {
                        code: bunshn_protocol::ErrorCode::NotFound,
                        message: "that question is over".into(),
                    })
                })?;
                Ok(Response::Ok)
            }
            // In a running turn only Claude and Codex ask.
            Request::AnswerQuestion {
                approval_id,
                answers,
            } => {
                let asker = lock(&self.store).asker(&approval_id);
                if let Some(thread_id) = asker {
                    self.answer_waiting(&thread_id, &approval_id, &answers)
                        .await?;
                } else if self.codex.has_approval(&approval_id) {
                    self.codex.answer_question(&approval_id, answers).await?;
                } else {
                    self.claude.answer_question(&approval_id, answers)?;
                }
                Ok(Response::Ok)
            }
            Request::ListAgents { thread_id } => {
                let ctx = lock(&self.store).ctx(&thread_id)?;
                let (agents, current) = match ctx.thread.provider {
                    Provider::OpenCode => self
                        .opencode
                        .list_agents(&ctx)
                        .await
                        .map_err(internal_err)?,
                    Provider::Grok => self.grok.list_agents(&ctx).await.map_err(internal_err)?,
                    Provider::ClaudeCode => (
                        self.listing(
                            Provider::ClaudeCode,
                            &ctx.thread.project_id,
                            ctx.listing_dir(),
                        )
                        .await?
                        .agents,
                        None,
                    ),
                    Provider::Codex | Provider::Antigravity => (Vec::new(), None),
                };
                Ok(Response::Agents { agents, current })
            }
            Request::ListModels { thread_id } => {
                let ctx = lock(&self.store).ctx(&thread_id)?;
                let (models, current) = match ctx.thread.provider {
                    Provider::OpenCode => self
                        .opencode
                        .list_models(&ctx)
                        .await
                        .map_err(internal_err)?,
                    Provider::Grok => self.grok.list_models(&ctx).await.map_err(internal_err)?,
                    Provider::Antigravity => self
                        .antigravity
                        .list_models(&ctx)
                        .await
                        .map_err(internal_err)?,
                    Provider::Codex => {
                        (self.codex.list_models().await.map_err(internal_err)?, None)
                    }
                    Provider::ClaudeCode => (
                        self.listing(
                            Provider::ClaudeCode,
                            &ctx.thread.project_id,
                            ctx.listing_dir(),
                        )
                        .await?
                        .models,
                        None,
                    ),
                };
                Ok(Response::Models { models, current })
            }
            Request::ListHarnesses => Ok(Response::Harnesses(harness::list(&self.bins).await)),
            Request::HarnessDefault { provider } => {
                let reply = |(model, effort)| Response::DefaultModel { model, effort };
                if let Some(d) = self.defaults.cached(provider) {
                    return Ok(reply(d));
                }
                let bin = self.bin(provider)?;
                let dir = polish::folder(lock(&self.store).data_dir());
                let dir = dir.map_err(|e| internal_err(e.into()))?;
                let m = match provider {
                    Provider::ClaudeCode => defaults::claude(&bin, &dir).await,
                    Provider::OpenCode => defaults::opencode(&bin, &dir).await,
                    Provider::Codex => self.codex.default_model().await,
                    Provider::Grok => defaults::grok(&bin, &dir).await,
                    Provider::Antigravity => defaults::antigravity(&bin, &dir).await,
                }
                .map_err(internal_err)?;
                self.defaults.store(provider, m.clone());
                lock(&self.store).side_default(provider, m.0.clone());
                Ok(reply(m))
            }
            Request::PlanLimits {
                provider,
                again,
                start,
            } => Ok(Response::PlanLimits(
                self.plan_limits(provider, again, start, true).await,
            )),
            Request::ListCommands {
                project_id,
                provider,
            } => {
                let dir = self.listed_dir(&project_id)?;
                let listed = self
                    .listing(provider, &project_id, dir)
                    .await
                    .unwrap_or_else(|e| {
                        eprintln!("commands: {}", e.message);
                        Default::default()
                    });
                let mut list = listed.commands;
                let takes = provider == Provider::OpenCode && self.opencode.takes_skills();
                if !takes && provider != Provider::Codex {
                    commands::add_dollar(provider, &listed.skills, &mut list);
                }
                commands::add_own(provider, &mut list);
                Ok(Response::Commands(list))
            }
            Request::ListSkills { project_id, again } => {
                let dir = self.listed_dir(&project_id)?;
                if again {
                    self.commands.forget_dir(&dir);
                }
                Ok(Response::Skills(self.skill_list(&project_id, &dir).await))
            }
            Request::ProjectFacts { projects, full } => {
                let asked: Vec<_> = {
                    let store = lock(&self.store);
                    let all = store.projects()?.into_iter();
                    all.filter(|p| projects.contains(&p.id))
                        .take(FACTS_PROJECTS)
                        .map(|p| (p.id, p.path, p.folders))
                        .collect()
                };
                tokio::task::spawn_blocking(move || facts::of(asked, full))
                    .await
                    .map_err(|e| internal_err(e.into()))
                    .map(Response::ProjectFacts)
            }
            Request::BrowseFolders { path } => {
                tokio::task::spawn_blocking(move || folders::browse(path.as_deref()))
                    .await
                    .map_err(|e| internal_err(e.into()))?
                    .map(Response::Folders)
                    .map_err(|e| bad(format!("{e:#}")))
            }
            Request::PolishText {
                provider,
                model,
                effort,
                instruction,
                text,
            } => {
                let bin = self.bin(provider)?;
                let (data, effort) = {
                    let store = lock(&self.store);
                    let word = |e| store.effort_word(provider, model.as_deref(), e);
                    (store.data_dir().to_path_buf(), effort.and_then(word))
                };
                tokio::task::spawn_blocking(move || {
                    polish::run(
                        &data,
                        &bin,
                        provider,
                        model.as_deref(),
                        effort.as_deref(),
                        &instruction,
                        &text,
                    )
                })
                .await
                .map_err(|e| internal_err(e.into()))?
            }
            Request::Transcribe { pcm } => {
                let data = lock(&self.store).data_dir().to_path_buf();
                tokio::task::spawn_blocking(move || transcribe::run(&data, &pcm))
                    .await
                    .map_err(|e| internal_err(e.into()))?
            }
            Request::ListSharedTools => Ok(self.shared.all()),
            Request::CheckSharedTool(source) => {
                let codex = self.bin(Provider::Codex)?;
                let check = self.shared.check_new(source, &codex).await?;
                Ok(Response::ToolCheck(check))
            }
            Request::KeySharedTool { id, keys } => {
                Ok(Response::ToolCheck(self.shared.key(&id, keys).await?))
            }
            Request::SignInSharedTool { id, redirect } => {
                let url = self.shared.sign_in(&id, &redirect).await?;
                Ok(Response::ToolSignIn { url })
            }
            Request::SignedInSharedTool {
                id,
                state,
                code,
                issuer,
            } => {
                let check = self.shared.signed_in(&id, &state, &code.0, issuer).await?;
                Ok(Response::ToolCheck(check))
            }
            Request::AddSharedTool { id, name } => {
                self.shared.add(&id, name.trim())?;
                Ok(self.shared.all())
            }
            Request::SetSharedTool {
                name,
                on,
                per_thread,
            } => {
                self.shared.set(&name, on, per_thread).await?;
                Ok(self.shared.all())
            }
            Request::RemoveSharedTool { name } => {
                self.shared.remove(&name)?;
                Ok(self.shared.all())
            }
            Request::FindSharedTools => {
                let codex = self.bin(Provider::Codex)?;
                Ok(Response::FoundTools(self.shared.found(&codex).await))
            }
            // Answered per connection (`pair_token`): it depends on how the client got in.
            Request::PairToken => Err(store::bad("PairToken is answered by the connection")),
            Request::ListClients => self.client_list(),
            Request::RemoveDevice { id } => {
                {
                    let store = lock(&self.store);
                    devices::remove(store.db(), id).map_err(internal_err)?;
                    for (client, conn) in lock(&self.clients).values() {
                        if client.device == Some(id) {
                            conn.close(close::UNAUTHORIZED.into(), b"removed");
                        }
                    }
                }
                self.client_list()
            }
            Request::Speak { text, voice } => {
                let voices = self.voices.clone();
                tokio::task::spawn_blocking(move || voices.speak(&text, &voice))
                    .await
                    .map_err(|e| internal_err(e.into()))?
            }
            Request::GetVoice { voice } => {
                speak::check(&voice)?;
                Ok(Response::Voice(self.voices.state(&voice)))
            }
            Request::DownloadVoice { voice } => {
                speak::check(&voice)?;
                let store = self.store.clone();
                Ok(Response::Voice(self.voices.download(&voice, move |s| {
                    lock(&store).ephemeral(EphemeralEvent::VoiceProgress(s))
                })))
            }
            Request::CancelVoiceDownload | Request::RemoveVoice => {
                let voices = self.voices.clone();
                let remove = matches!(req, Request::RemoveVoice);
                let state = tokio::task::spawn_blocking(move || match remove {
                    true => voices.remove(),
                    false => voices.cancel(),
                })
                .await
                .map_err(|e| internal_err(e.into()))?;
                lock(&self.store).ephemeral(EphemeralEvent::VoiceProgress(state.clone()));
                Ok(Response::Voice(state))
            }
            Request::OpenTerminal {
                thread_id,
                cols,
                rows,
            } => {
                let ctx = lock(&self.store).ctx(&thread_id)?;
                let terms = self.terminals.clone();
                let (scrollback, end, fresh) = tokio::task::spawn_blocking(move || {
                    terms.open(&thread_id, &ctx.cwd, cols, rows)
                })
                .await
                .map_err(|e| internal_err(e.into()))?
                .map_err(internal_err)?;
                Ok(Response::Terminal {
                    scrollback,
                    end,
                    fresh,
                })
            }
            Request::WatchTerminal { thread_id } => {
                let watched = self.terminals.watch(&thread_id);
                let (scrollback, end, (cols, rows)) = watched.map_err(|e| bad(e.to_string()))?;
                Ok(Response::RunOpened {
                    scrollback,
                    end,
                    cols,
                    rows,
                })
            }
            // About one connection, which sees to it.
            Request::Follow { .. } => Err(bad("only a connection can follow")),
            Request::GetWidgets { .. } | Request::PressWidget { .. } => {
                Err(bad("only a connection can do this"))
            }
            Request::SetWidget { id, change } => lock(&self.store).set_widget(&id, &change),
            Request::TerminalInput { thread_id, data } => {
                self.terminals
                    .input(&thread_id, data)
                    .map_err(internal_err)?;
                Ok(Response::Ok)
            }
            Request::ResizeTerminal {
                thread_id,
                cols,
                rows,
            } => {
                self.terminals
                    .resize(&thread_id, cols, rows)
                    .map_err(internal_err)?;
                Ok(Response::Ok)
            }
            Request::CloseTerminal { thread_id } => {
                self.terminals.close_shell(&thread_id);
                Ok(Response::Ok)
            }
            Request::GetRuns { thread_id } => {
                Ok(Response::Runs(self.terminals.runs.list(&thread_id)))
            }
            Request::GetAddresses { thread_id } => {
                let runs = self.terminals.runs.clone();
                self.blocking_ok(move |_| Ok(Response::Addresses(runs.addresses(&thread_id))))
                    .await
            }
            Request::SuggestActions { project_id } => {
                self.blocking_ok(move |store| actions::suggest(store, &project_id))
                    .await
            }
            Request::RunAction { thread_id, name } => {
                let runs = self.terminals.runs.clone();
                self.blocking_ok(move |_| {
                    let run = runs.begin_action(&thread_id, &name)?;
                    Ok(Response::Runs(vec![run]))
                })
                .await
            }
            Request::RunScript {
                thread_id,
                shell,
                script,
            } => {
                let runs = self.terminals.runs.clone();
                self.blocking_ok(move |_| {
                    let run = runs.begin_script(&thread_id, shell, &script, None)?;
                    Ok(Response::Runs(vec![run]))
                })
                .await
            }
            Request::PrepareRunFix { thread_id, id } => {
                let runs = self.terminals.runs.clone();
                self.blocking_ok(move |store| actions::prepare_fix(store, &runs, &thread_id, id))
                    .await
            }
            Request::SkipSetup { thread_id } => {
                self.skip_setup(&thread_id).await.map(|()| Response::Ok)
            }
            Request::RetrySetup { thread_id } => {
                self.blocking_ok(move |store| {
                    setup::retry(store, &thread_id).map(|()| Response::Ok)
                })
                .await
            }
            Request::GetSharedActions { thread_id } => {
                self.blocking_ok(move |store| repo_actions::look(store, &thread_id))
                    .await
            }
            // Only from `serve_connection`, which knows who asks.
            Request::TrustActions { thread_id, version } => {
                self.blocking_ok(move |store| {
                    repo_actions::trust(store, &thread_id, &version).map(|()| Response::Ok)
                })
                .await
            }
            Request::ForgetActionsTrust { project_id } => {
                let id = project_id.clone();
                let done = self
                    .blocking_ok(move |store| lock(store).forget_trust(&id))
                    .await;
                self.claude.end_open(&project_id);
                self.opencode.end_open(&project_id);
                self.codex.end_open(&project_id).await;
                self.antigravity.end_open(&project_id);
                self.commands.forget_projects();
                done
            }
            Request::Run { thread_id, id, op } => self.terminals.runs.act(&thread_id, id, op),
            Request::DeleteThread { thread_id } => {
                let doomed = lock(&self.store).doom_thread(&thread_id)?;
                self.delete_stashed(doomed, None).await
            }
            Request::RemoveProject { project_id } => {
                let doomed = lock(&self.store).doom_project(&project_id)?;
                self.delete_stashed(doomed, None).await
            }
            Request::DeleteThreadStashed { thread_id, stashes } => {
                let doomed = lock(&self.store).doom_thread(&thread_id)?;
                self.delete_stashed(doomed, Some(stashes)).await
            }
            Request::RemoveProjectStashed {
                project_id,
                stashes,
            } => {
                let doomed = lock(&self.store).doom_project(&project_id)?;
                self.delete_stashed(doomed, Some(stashes)).await
            }
            req @ (Request::ListBranchesDetailed { .. }
            | Request::Fetch { .. }
            | Request::SwitchBranch { .. }
            | Request::Pull { .. }
            | Request::UpdateFromBase { .. }
            | Request::RestoreStash { .. }
            | Request::StashToBranch { .. }
            | Request::DropStash { .. }) => self.branch_request(req).await,
            req @ (Request::StartMerge { .. }
            | Request::SolveStash { .. }
            | Request::PrepareMergeFix { .. }
            | Request::GetConflict { .. }
            | Request::ResolveConflict { .. }
            | Request::FinishMerge { .. }
            | Request::AbortMerge { .. }) => self.merge_request(req).await,
            req @ (Request::BringIn { .. }
            | Request::UndoRebase { .. }
            | Request::ForcePush { .. }
            | Request::TakeRemote { .. }) => self.rebase_request(req).await,
            Request::PreviewMove { thread_id } => self.preview_move(thread_id).await,
            Request::MoveThread {
                thread_id,
                to,
                stash,
            } => self.move_thread(thread_id, to, stash).await,
            Request::GetPullRequest { thread_id } => self.look_at_pull(thread_id).await,
            Request::MergePullRequest {
                thread_id,
                head,
                how,
            } => self.merge_pull(thread_id, head, how).await,
            Request::SetAutoMerge {
                thread_id,
                head,
                how,
            } => self.set_auto_merge(thread_id, head, how).await,
            Request::MarkPullRequestReady { thread_id } => {
                let (id, host) = (thread_id.clone(), self.pr.hosts.clone());
                self.blocking_ok(move |s| pull::mark_ready(s, &host, &id))
                    .await?;
                self.look_at_pull(thread_id).await
            }
            Request::GetCheckLog { thread_id, log } => {
                let host = self.pr.hosts.clone();
                self.blocking_ok(move |s| pull::log(s, &host, &thread_id, &log))
                    .await
                    .map(Response::CheckLog)
            }
            Request::PrepareCheckFix { thread_id } => {
                let host = self.pr.hosts.clone();
                self.blocking_ok(move |s| pull::prepare_fix(s, &host, &thread_id))
                    .await
            }
            Request::GetDiff { thread_id, scope } => {
                self.blocking(move |s, cp| checkpoint::get_diff(s, cp, &thread_id, &scope))
                    .await
            }
            Request::RevertFile {
                thread_id,
                scope,
                path,
            } => {
                let id = thread_id.clone();
                let res = self
                    .blocking(move |s, cp| {
                        checkpoint::revert_file(s, cp, &thread_id, &scope, &path)
                    })
                    .await;
                self.after_revert(id, res).await
            }
            Request::RevertHunk {
                thread_id,
                scope,
                path,
                old_path,
                hunk,
            } => {
                let id = thread_id.clone();
                let res = self
                    .blocking(move |s, cp| {
                        let old = old_path.as_deref().unwrap_or(&path);
                        checkpoint::revert_hunk(s, cp, &thread_id, &scope, &path, old, &hunk)
                    })
                    .await;
                self.after_revert(id, res).await
            }
            Request::RewindToTurn { thread_id, turn_id } => {
                let id = thread_id.clone();
                let res = self
                    .blocking(move |s, cp| checkpoint::rewind(s, cp, &thread_id, &turn_id))
                    .await;
                self.send_held_back(&[id]);
                res
            }
            req @ Request::SetAgentLimits { .. } => {
                let mut store = lock(&self.store);
                let res = store.handle(req);
                job::set_priority(store.agent_limits().priority);
                res
            }
            req @ Request::SetCodeMode { on } => {
                let res = lock(&self.store).handle(req);
                if !on {
                    self.scripts.stop_all();
                }
                let barred = lock(&self.scripts.barred).clone();
                let now = EphemeralEvent::CodeMode { on, barred };
                lock(&self.store).kept(now);
                res
            }
            req @ Request::SpawnThread { worktree: true, .. } => self.spawn_in_worktree(req).await,
            Request::MergeIntoParent { thread_id } => self
                .merge_into_parent(thread_id, None)
                .await
                .map(Response::Merge),
            Request::StartThread(u) => self.start_thread(u, Vec::new(), None).await,
            req @ (Request::CreateWorktree { .. }
            | Request::GetGitStatus { .. }
            | Request::ListBranches { .. }
            | Request::Commit { .. }
            | Request::CommitHunks { .. }
            | Request::Push { .. }
            | Request::CreatePullRequest { .. }
            | Request::RemoveWorktree { .. }
            | Request::GenerateCommitMessage { .. }
            | Request::ListDir { .. }
            | Request::ReadFile { .. }
            | Request::WriteFile { .. }
            | Request::ReadImage { .. }
            | Request::GetGitSettings
            | Request::SetGitSettings { .. }
            | Request::ListForges
            | Request::ForgeSignIn { .. }
            | Request::ForgeSignInPoll { .. }
            | Request::ForgeSetToken { .. }
            | Request::ForgeSignOut { .. }) => {
                // A terminal keeps its old directory; end it when the workspace moves (a removal
                // does that itself).
                let moved = match &req {
                    Request::CreateWorktree { thread_id, .. } => Some(thread_id.clone()),
                    _ => None,
                };
                let res = self.git_request(req).await;
                if let (Some(id), Ok(_)) = (moved, &res) {
                    self.terminals.close(&id);
                    self.shared.close(&id);
                    // Only now: its commands are not among those just ended.
                    self.blocking_ok(move |store| setup::begin(store, &id).map(|()| Response::Ok))
                        .await?;
                }
                res
            }
            other => {
                // Threads that are archived or settled, and whether it is the first.
                let (leaving, archiving) = match &other {
                    Request::ArchiveThread {
                        thread_id,
                        archived: true,
                    } => (lock(&self.store).settles_with(thread_id)?, true),
                    Request::SettleThread {
                        thread_id,
                        settled: true,
                    } => (lock(&self.store).settles_with(thread_id)?, false),
                    _ => (Vec::new(), false),
                };
                let leaving: Vec<_> = leaving.into_iter().map(ThreadId).collect();
                // Their plans after a usage limit are dropped with it.
                let waited = self.waiting_reports(&leaving);
                // A thread that gets another harness; the agent it had must not stay.
                let switched = match &other {
                    Request::SetThreadProvider {
                        thread_id,
                        provider,
                        ..
                    } => lock(&self.store)
                        .ctx(thread_id)
                        .ok()
                        .filter(|c| c.thread.provider != *provider)
                        .map(|_| thread_id.clone()),
                    _ => None,
                };
                // The mode or access of a thread may change: its agent has to hear of it.
                let allowed = match &other {
                    Request::SetThreadOptions { thread_id, .. }
                    | Request::SetAgentAccess { thread_id, .. } => Some(thread_id.clone()),
                    _ => None,
                };
                let had_tools = allowed.as_ref().and_then(|id| self.has_tools(id));
                let restored = match &other {
                    Request::ArchiveThread {
                        thread_id,
                        archived: false,
                    } => Some(thread_id.clone()),
                    _ => None,
                };
                let store = self.store.clone();
                let res = tokio::task::spawn_blocking(move || lock(&store).handle(other))
                    .await
                    .map_err(internal)?;
                match &res {
                    Ok(Response::Thread(t)) => self.refresh_branch(t.id.clone()).await,
                    Ok(Response::Project(p)) => {
                        self.refresh_branch(p.default_thread_id.clone()).await;
                    }
                    _ => {}
                }
                if !leaving.is_empty() && res.is_ok() {
                    let mut due = waited;
                    if archiving {
                        due.extend(self.held_reports(&leaving));
                    }
                    self.report_left(&leaving, due).await;
                    if archiving {
                        self.end_archived_sessions().await;
                    }
                }
                // What waited in the queue while it was archived goes now.
                if let Some(id) = restored.filter(|_| res.is_ok()) {
                    let ids = lock(&self.store).subtree(&id)?;
                    self.send_held_back(&ids.into_iter().map(ThreadId).collect::<Vec<_>>());
                }
                if let Some(id) = switched.filter(|_| res.is_ok()) {
                    self.end_session(&id).await;
                }
                if let Some(id) = allowed.filter(|_| res.is_ok()) {
                    if self.has_tools(&id) != had_tools {
                        // A harness learns of Bunshn's tools only when its session starts. In a
                        // turn the old session stays: the server refuses its calls.
                        let _ = self.restart_agent(&id).await;
                    }
                    let ctx = lock(&self.store).ctx(&id);
                    if let Ok(ctx) = ctx {
                        // Codex's sub-agents keep their mode, also when the thread left Codex.
                        self.codex.end_soon(&id);
                        match ctx.thread.provider {
                            Provider::ClaudeCode => self.claude.set_mode(&ctx),
                            Provider::Grok => self.grok.set_mode(&ctx),
                            // Theirs starts with the next turn.
                            Provider::OpenCode | Provider::Codex | Provider::Antigravity => {}
                        }
                    }
                }
                res
            }
        }
    }

    /// `Request::HarnessModels`: the kept list, else asked now, one ask at a time per harness.
    async fn harness_models(
        &self,
        provider: Provider,
    ) -> Result<Vec<bunshn_protocol::HarnessModel>, ProtoError> {
        if let Some(models) = lock(&self.store).listed(provider) {
            return Ok(models);
        }
        let mut failed = self.asking[provider as usize].lock().await;
        if let Some(models) = lock(&self.store).listed(provider) {
            return Ok(models);
        }
        let asked = self.ask_models(provider).await;
        *failed = asked.is_err().then(std::time::Instant::now);
        asked
    }

    /// Ask a harness of which nothing is known, without waiting for it: unless someone asks
    /// already, or an ask failed a short while ago.
    fn learn_behind(&self, provider: Provider) {
        if lock(&self.store).has_list(provider) {
            return;
        }
        let Ok(mut failed) = self.asking[provider as usize].clone().try_lock_owned() else {
            return;
        };
        if failed.is_some_and(|at| at.elapsed() < models::KEEP) {
            return;
        }
        let Some(core) = self.me.get().and_then(std::sync::Weak::upgrade) else {
            return;
        };
        tokio::spawn(async move {
            let asked = core.ask_models(provider).await;
            *failed = asked.is_err().then(std::time::Instant::now);
        });
    }

    /// Ask the harness now and keep its list. The caller holds its `asking`.
    async fn ask_models(
        &self,
        provider: Provider,
    ) -> Result<Vec<bunshn_protocol::HarnessModel>, ProtoError> {
        let bin = self.bin(provider)?;
        let dir = polish::folder(lock(&self.store).data_dir());
        let dir = dir.map_err(|e| internal_err(e.into()))?;
        let ask = async {
            match provider {
                Provider::ClaudeCode => models::claude(&bin, &dir).await,
                Provider::OpenCode => models::opencode(&bin, &dir).await,
                Provider::Codex => models::codex(&self.codex).await,
                Provider::Grok => self.grok.harness_models(&dir).await,
                Provider::Antigravity => self.antigravity.harness_models(&dir).await,
            }
        };
        // Given up, the processes it started end with it.
        let list = match tokio::time::timeout(self.timeouts.models, ask).await {
            Ok(list) => list,
            Err(late) => Err(late.into()),
        };
        let list = list.map_err(|e| {
            let why = commands::why(&e);
            bad(format!("could not list the models: {why}"))
        })?;
        let models = list.models.clone();
        lock(&self.store).keep_models(provider, list);
        Ok(models)
    }

    /// The folder a project's harnesses are asked in.
    fn listed_dir(&self, project: &bunshn_protocol::ProjectId) -> Result<String, ProtoError> {
        let store = lock(&self.store);
        let p = store.projects()?.into_iter().find(|p| p.id == *project);
        let p = p.ok_or_else(|| internal_err(anyhow::anyhow!("no such project")))?;
        Ok(match p.path.is_empty() {
            true => store
                .data_dir()
                .join("threads")
                .to_string_lossy()
                .into_owned(),
            false => p.path,
        })
    }

    /// The skills of the harnesses that have answered in [`SKILLS_WAIT`]. The others are asked on:
    /// what they say is kept for the next request.
    async fn skill_list(
        &self,
        project: &bunshn_protocol::ProjectId,
        dir: &str,
    ) -> bunshn_protocol::SkillList {
        let until = tokio::time::Instant::now() + SKILLS_WAIT;
        let ask = async |p: Provider| {
            let bin = match self.bin(p) {
                Ok(bin) => bin,
                Err(e) => return (p, Err(e.message), false, false),
            };
            self.ask_behind(p, bin, project, dir).await;
            // Held while someone asks the harness.
            let gate = self.commands.gate(p, dir);
            let answered = tokio::time::timeout_at(until, gate.lock()).await.is_ok();
            match self.commands.cached(p, dir) {
                Some((l, _)) => (p, l.failed.map_or(Ok(l.skills), Err), !answered, l.closed),
                None => (p, Ok(Vec::new()), true, false),
            }
        };
        let all: [_; 5] = tokio::join!(
            ask(Provider::ClaudeCode),
            ask(Provider::Codex),
            ask(Provider::OpenCode),
            ask(Provider::Grok),
            ask(Provider::Antigravity),
        )
        .into();
        let waiting: Vec<_> = all.iter().filter(|a| a.2).map(|a| a.0).collect();
        let closed: Vec<_> = all.iter().filter(|a| a.3).map(|a| a.0).collect();
        let answers = all.map(|(p, answer, ..)| (p, answer));
        skills::list(&answers, &waiting, &closed)
    }

    /// Ask the harness for its completions in the background, unless a new list is there or someone
    /// asks already. The gate is held until the answer is kept.
    async fn ask_behind(
        &self,
        provider: Provider,
        bin: std::ffi::OsString,
        project: &bunshn_protocol::ProjectId,
        dir: &str,
    ) {
        let gate = self.commands.gate(provider, dir);
        let cached = self.commands.cached(provider, dir);
        if cached.is_some_and(|(_, stale)| !stale) {
            return;
        }
        let Ok(probing) = gate.try_lock_owned() else {
            return;
        };
        let (cache, codex) = (self.commands.clone(), self.codex.clone());
        let mut withdrawn = cache.withdrawn(provider);
        // Each harness's own yes, and after `withdrawn`: one taken back meanwhile counts.
        let (open, held) = self.asks_project(provider, project, dir).await;
        let dir = dir.to_owned();
        tokio::spawn(async move {
            let _probing = probing;
            let probe = commands::probe(provider, &bin, &dir, (open, held), &codex);
            if let Some(res) = withdrawn.unless(probe).await {
                cache.store_new(provider, &dir, &res, &withdrawn);
            }
        });
    }

    /// The skills that the harness lists in `dir`, waiting for a new list only [`DOLLAR_WAIT`]:
    /// a prompt is held meanwhile. Then an older one, or none.
    async fn skills_soon(
        &self,
        provider: Provider,
        bin: std::ffi::OsString,
        project: &bunshn_protocol::ProjectId,
        dir: &str,
    ) -> Vec<skills::Skill> {
        let asked = async {
            self.ask_behind(provider, bin, project, dir).await;
            drop(self.commands.gate(provider, dir).lock().await);
        };
        let _ = tokio::time::timeout(DOLLAR_WAIT, asked).await;
        let cached = self.commands.cached(provider, dir);
        cached.map(|(l, _)| l.skills).unwrap_or_default()
    }

    /// The harness's completions (and Claude's models and agents) in `dir`, from cache at once;
    /// an old list is refreshed in the background.
    async fn listing(
        &self,
        provider: Provider,
        project: &bunshn_protocol::ProjectId,
        dir: String,
    ) -> Result<commands::Listing, ProtoError> {
        let bin = self.bin(provider)?;
        if let Some((c, stale)) = self.commands.cached(provider, &dir) {
            // Taken: someone is asking already.
            let gate = self.commands.gate(provider, &dir);
            if stale && let Ok(probing) = gate.try_lock_owned() {
                let (cache, codex) = (self.commands.clone(), self.codex.clone());
                let mut withdrawn = cache.withdrawn(provider);
                let (open, held) = self.asks_project(provider, project, &dir).await;
                tokio::spawn(async move {
                    let _probing = probing;
                    let probe = commands::probe(provider, &bin, &dir, (open, held), &codex);
                    if let Some(res) = withdrawn.unless(probe).await {
                        cache.store_new(provider, &dir, &res, &withdrawn);
                    }
                });
            }
            return Ok(c);
        }
        let list = self.fresh_listing(provider, &bin, project, &dir).await;
        list.map_err(internal_err)
    }

    /// [`Self::listing`], but never an old list: it waits for the new one.
    async fn fresh_listing(
        &self,
        provider: Provider,
        bin: &std::ffi::OsString,
        project: &bunshn_protocol::ProjectId,
        dir: &str,
    ) -> anyhow::Result<commands::Listing> {
        let gate = self.commands.gate(provider, dir);
        let _probing = gate.lock().await;
        if let Some((c, false)) = self.commands.cached(provider, dir) {
            return Ok(c);
        }
        loop {
            let mut withdrawn = self.commands.withdrawn(provider);
            let (open, held) = self.asks_project(provider, project, dir).await;
            let probe = commands::probe(provider, bin, dir, (open, held), &self.codex);
            if let Some(res) = withdrawn.unless(probe).await {
                // A failure too, so waiters and repeat asks don't probe again until it is old.
                self.commands.store_new(provider, dir, &res, &withdrawn);
                return res;
            }
        }
    }

    /// The skills of every harness in `dir`, or why it does not say.
    async fn skills(
        &self,
        project: &bunshn_protocol::ProjectId,
        dir: &str,
    ) -> [(Provider, skills::Answer); 5] {
        let ask = async |p: Provider| {
            let list = match self.bin(p) {
                Ok(bin) => self.fresh_listing(p, &bin, project, dir).await,
                Err(e) => Err(anyhow::anyhow!(e.message)),
            };
            let answer = match list {
                Ok(l) => l.failed.map_or(Ok(l.skills), Err),
                Err(e) => Err(commands::why(&e)),
            };
            (p, answer)
        };
        tokio::join!(
            ask(Provider::ClaudeCode),
            ask(Provider::Codex),
            ask(Provider::OpenCode),
            ask(Provider::Grok),
            ask(Provider::Antigravity),
        )
        .into()
    }

    /// The executable the server runs for `provider`.
    fn bin(&self, provider: Provider) -> Result<std::ffi::OsString, ProtoError> {
        self.bins
            .iter()
            .find(|(p, _)| *p == provider)
            .map(|(_, b)| b.clone())
            .ok_or_else(|| internal(format!("no executable for {provider:?}")))
    }

    /// [`Self::delete`], once it is settled what becomes of the threads' stashes. Without `fate`
    /// it is refused if there are any.
    async fn delete_stashed(
        &self,
        doomed: store::Doomed,
        fate: Option<bunshn_protocol::StashFate>,
    ) -> Result<Response, ProtoError> {
        if doomed.stashes.is_empty() {
            return self.delete(doomed).await;
        }
        let store = self.store.clone();
        let settled =
            tokio::task::spawn_blocking(move || match branches::settle(&store, &doomed, fate) {
                Ok(()) => Ok(doomed),
                Err(e) => {
                    let beside = lock(&store).beside(&doomed);
                    lock(&store).release_doomed(&doomed);
                    Err((e, beside))
                }
            });
        match settled.await.map_err(internal)? {
            Ok(doomed) => self.delete(doomed).await,
            Err((e, beside)) => {
                self.send_held_back(&beside);
                Err(e)
            }
        }
    }

    /// Delete held threads: stop their agents and shells, remove their worktrees (and `bunshn/`
    /// branches) and, with no project, their folder, then their rows and checkpoints. The project
    /// folder itself is never touched.
    async fn delete(&self, doomed: store::Doomed) -> Result<Response, ProtoError> {
        // Asked now: deleted threads cannot be looked up afterwards.
        let beside = lock(&self.store).beside(&doomed);
        let done = self.delete_doomed(doomed).await;
        // Their checkouts were held, whether the deletion went through or not.
        self.send_held_back(&beside);
        done
    }

    async fn delete_doomed(&self, doomed: store::Doomed) -> Result<Response, ProtoError> {
        let mut ending = Vec::new();
        for id in &doomed.ids {
            self.terminals.close(id);
            self.shared.close(id);
            self.scripts.forget(id);
            ending.extend(self.end_session(id).await);
        }
        job::Ending::gone(ending).await;
        let refused = lock(&self.store).refuse_all(&doomed.ids);
        if let Err(e) = refused {
            lock(&self.store).release_doomed(&doomed);
            return Err(e);
        }
        let mut due = self.held_reports(&doomed.ids);
        due.extend(self.waiting_reports(&doomed.ids));
        let told = self.report_left(&doomed.ids, due).await;
        let worktrees = doomed.worktrees.iter().map(|(_, path, _)| path);
        for path in worktrees.chain(&doomed.folders) {
            self.lsp.close_root(std::path::Path::new(path)).await;
        }
        let store = self.store.clone();
        let done = tokio::task::spawn_blocking(move || {
            let (cp, data_dir, root, prefix) = {
                let s = lock(&store);
                (
                    s.checkpoints(),
                    s.data_dir().to_path_buf(),
                    s.worktree_root(),
                    s.branch_prefix(),
                )
            };
            if !doomed.worktrees.is_empty() || !doomed.folders.is_empty() {
                let projects = doomed.checkpoints.iter().map(|(p, _)| p);
                let projects: std::collections::HashSet<_> = projects.collect();
                projects.into_iter().for_each(|p| cp.make_way(p));
            }
            let roots = [data_dir.join("worktrees"), root.clone()];
            let removed = remove_worktrees(&doomed, &roots, &prefix)
                .and_then(|()| remove_folders(&doomed.folders, &data_dir.join("threads")));
            if let Err(e) = removed {
                lock(&store).release_doomed(&doomed);
                return Err(bad(format!("{e:#}")));
            }
            lock(&store).delete_rows(&doomed)?;
            branches::forget(&store, &doomed);
            merge::sweep(&store);
            search::tend(Arc::downgrade(&store));
            for id in &doomed.ids {
                let _ = std::fs::remove_dir_all(attachments::thread_dir(&data_dir, id));
                let _ = std::fs::remove_file(claude::mcp_file(&data_dir, id));
                let _ = std::fs::remove_file(claude::instructions_file(&data_dir, id));
            }
            let forgot = match &doomed.project {
                Some(p) => {
                    // The worktrees folder is per project folder name, so it may be shared.
                    if let Some(name) = std::path::Path::new(&p.path).file_name() {
                        // Only an empty folder goes.
                        for r in &roots {
                            let _ =
                                std::fs::remove_dir(r.join(git::slugify(&name.to_string_lossy())));
                        }
                    }
                    cp.forget_project(&p.id.0)
                }
                None => {
                    let mut threads = doomed.checkpoints.iter();
                    let forgot = threads.try_for_each(|(p, t)| cp.forget_thread(p, t));
                    // Can take minutes in a big project; the answer does not wait for it.
                    std::thread::spawn(move || {
                        for (project, _) in &doomed.checkpoints {
                            let busy = lock(&store).works_in(project);
                            cp.maintain(project, busy);
                        }
                    });
                    forgot
                }
            };
            if let Err(e) = forgot {
                eprintln!("delete: checkpoints left behind: {e:#}");
            }
            Ok(Response::Ok)
        })
        .await
        .map_err(internal)
        .flatten();
        // One in the same checkout could not begin a turn until now.
        for parent in told {
            self.go_on(&parent).await;
        }
        done
    }

    /// Stop the agent processes and shells of archived threads: each agent holds hundreds of MB.
    async fn end_archived_sessions(&self) {
        let threads = lock(&self.store).threads().unwrap_or_default();
        for t in threads.iter().filter(|t| t.archived) {
            self.terminals.close(&t.id);
            self.shared.close(&t.id);
            self.end_session(&t.id).await;
        }
    }

    /// Whether the thread's agent gets Bunshn's tools at all.
    fn has_tools(&self, id: &bunshn_protocol::ThreadId) -> Option<bool> {
        let store = lock(&self.store);
        let thread = store.ctx(id).ok()?.thread;
        Some(store.access(&thread) != bunshn_protocol::AgentAccess::Off)
    }

    /// See `Request::RestartAgent`.
    async fn restart_agent(&self, id: &bunshn_protocol::ThreadId) -> Result<(), ProtoError> {
        let status = lock(&self.store).ctx(id)?.thread.status;
        if status != ThreadStatus::Idle {
            return Err(crate::store::bad("a turn is in progress"));
        }
        self.shared.close(id);
        self.end_session(id).await;
        Ok(())
    }

    /// The servers an agent named, with the shared ones in their own rows: to the agent their tools
    /// are Bunshn's, and its own copies are off.
    fn with_shared(
        &self,
        mut list: Vec<bunshn_protocol::ToolServer>,
    ) -> Vec<bunshn_protocol::ToolServer> {
        let on = self.shared.list().into_iter();
        let on: Vec<_> = on.filter(|s| s.on && s.tools.is_some()).collect();
        let Some(bunshn) = list.iter_mut().find(|s| s.name == mcp::NAME) else {
            return list;
        };
        let theirs = on.iter().filter_map(|s| s.tools).sum();
        bunshn.tools = bunshn.tools.map(|n| n.saturating_sub(theirs));
        list.retain(|s| !on.iter().any(|o| o.name == s.name));
        list.extend(on.into_iter().map(|s| bunshn_protocol::ToolServer {
            name: s.name,
            state: s.state,
            tools: s.tools,
            error: s.error,
        }));
        list
    }

    /// See `Request::ListToolServers`. Waits a while for servers that are starting.
    async fn tool_servers(
        &self,
        id: &bunshn_protocol::ThreadId,
        start: bool,
    ) -> Result<Response, ProtoError> {
        let ctx = lock(&self.store).ctx(id)?;
        let until = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let list = match ctx.thread.provider {
                Provider::ClaudeCode => self.claude.tool_servers(&ctx, start).await,
                Provider::OpenCode => self.opencode.tool_servers(&ctx, start).await,
                Provider::Codex => self.codex.tool_servers(&ctx, start).await,
                // Grok and Antigravity do not say over ACP.
                Provider::Grok | Provider::Antigravity => Ok(Vec::new()),
            }
            .map_err(internal_err)?;
            let list = self.with_shared(list);
            let starting = |s: &bunshn_protocol::ToolServer| {
                s.state == bunshn_protocol::ToolServerState::Starting
            };
            if !list.iter().any(starting) || tokio::time::Instant::now() > until {
                return Ok(Response::ToolServers(list));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// Stop the thread's agent, whichever harness it is of. The next turn starts a new one. See
    /// `ProviderAdapter::end_session` for what is returned.
    async fn end_session(&self, id: &bunshn_protocol::ThreadId) -> Vec<job::Ending> {
        self.drop_skill_ask(id);
        let turn = lock(&self.store).open_turn(id);
        self.scripts.stop(id, turn);
        let ended = [
            self.claude.end_session(id).await,
            self.opencode.end_session(id).await,
            self.codex.end_session(id).await,
            self.grok.end_session(id).await,
            self.antigravity.end_session(id).await,
        ];
        ended.into_iter().flatten().collect()
    }

    /// Take the thread's session, if it has one, along to the project's own folder, where the
    /// thread is about to go. False when that has to wait for the next turn.
    async fn move_session(&self, id: &bunshn_protocol::ThreadId) -> bool {
        let Ok(mut ctx) = lock(&self.store).ctx(id) else {
            return false;
        };
        if ctx.session_id.is_none() {
            return false;
        }
        ctx.cwd = ctx.project_path.clone();
        self.follow(ctx).await
    }

    /// The same to the folder where the thread is in `ctx`.
    async fn follow(&self, ctx: store::ThreadCtx) -> bool {
        let moved = match ctx.thread.provider {
            Provider::ClaudeCode => self.claude.move_session(&ctx).await,
            Provider::OpenCode => self.opencode.move_session(&ctx).await,
            Provider::Codex => self.codex.move_session(&ctx).await,
            Provider::Grok => self.grok.move_session(&ctx).await,
            Provider::Antigravity => self.antigravity.move_session(&ctx).await,
        };
        moved
            .inspect_err(|e| eprintln!("moving a session: {e:#}"))
            .is_ok()
    }

    /// See `ProviderAdapter::end_unused`.
    async fn end_unused(&self, before: provider::Before<'_>) {
        self.claude.end_unused(before).await;
        self.opencode.end_unused(before).await;
        self.codex.end_unused(before).await;
        self.grok.end_unused(before).await;
        self.antigravity.end_unused(before).await;
    }

    /// See `ProviderAdapter::idle`.
    async fn idle_agents(&self) -> Vec<(bunshn_protocol::ThreadId, i64)> {
        let mut idle = self.claude.idle().await;
        idle.extend(self.opencode.idle().await);
        idle.extend(self.codex.idle().await);
        idle.extend(self.grok.idle().await);
        idle.extend(self.antigravity.idle().await);
        idle
    }
}

/// Remove doomed worktrees, deleting a branch only when Bunshn made it: it starts with `bunshn/`
/// or today's prefix. `roots` are the folders Bunshn makes worktrees in.
fn remove_worktrees(
    doomed: &store::Doomed,
    roots: &[std::path::PathBuf],
    prefix: &str,
) -> Result<()> {
    for (project, path, branch) in &doomed.worktrees {
        let (project, path) = (std::path::Path::new(project), std::path::Path::new(path));
        let ours = branch.starts_with(git::DEFAULT_PREFIX) || branch.starts_with(prefix);
        match git::remove_worktree(project, path, branch, ours, true) {
            Ok(Some(why)) => eprintln!("delete: branch {branch} kept: {why}"),
            Ok(None) => {}
            // A project folder that is gone cannot run git. Delete the worktree's folder only
            // where Bunshn makes them; one made under an earlier setting is left on disk.
            Err(_) if !project.exists() => {
                if roots.iter().any(|r| path.starts_with(r)) {
                    let _ = std::fs::remove_dir_all(path);
                } else {
                    eprintln!("delete: left {} on disk", path.display());
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Delete the folders of threads with no project, only ever straight in `root`, where Bunshn makes
/// them. Tried again for a while: on Windows a file stays open for a moment after the agent or
/// shell that used it has ended.
fn remove_folders(folders: &[String], root: &std::path::Path) -> Result<()> {
    let root = root.canonicalize()?;
    for path in folders {
        let real = std::path::Path::new(path).canonicalize();
        if real.is_ok_and(|p| p.parent() != Some(&root)) {
            eprintln!("delete: left {path} on disk");
            continue;
        }
        let mut tries = 0;
        while let Err(e) = std::fs::remove_dir_all(path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tries += 1;
            if tries == 10 {
                anyhow::bail!("cannot delete {path}: {e}");
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
    }
    Ok(())
}

impl Server {
    /// Bind, create the identity and database if needed, write `pairing.json` and start accepting.
    pub async fn start(config: Config) -> Result<Self> {
        std::fs::create_dir_all(&config.data_dir)?;
        identity::protect(&config.data_dir)?;
        let dir_lock = std::fs::File::create(config.data_dir.join(bunshn_protocol::SERVER_LOCK))?;
        if let Err(e) = dir_lock.try_lock() {
            anyhow::bail!(
                "another bunshn-server is using {} ({e})",
                config.data_dir.display()
            );
        }
        if port::taken(config.addr) {
            return Err(port::taken_error(config.addr));
        }
        let id = identity::load_or_create(&config.data_dir)?;
        let db = config.data_dir.join("bunshn.db");
        let had_db = std::fs::metadata(&db).is_ok_and(|m| m.len() > 0);
        let store = Arc::new(Mutex::new(Store::open(&db)?));
        lock(&store).stop_grace = config.timeouts.stop_grace;
        job::set_priority(lock(&store).agent_limits().priority);
        // Before anything is accepted, so no thread or upload appears meanwhile. A database made
        // just now knows no thread, also when the one before it was lost: nothing goes then.
        if had_db {
            let store = lock(&store);
            match store
                .thread_ids()
                .and_then(|known| Ok((known, store.drafts()?)))
            {
                Ok((known, drafts)) => attachments::sweep(&config.data_dir, &known, &drafts),
                Err(e) => eprintln!("attachments not cleared: {}", e.message),
            }
        }

        {
            let store = store.clone();
            tokio::task::spawn_blocking(move || {
                merge::recover(&store);
                moving::recover(&store);
                branches::recover(&store);
                rebase::sweep(&store);
                // A big checkout takes a while; it has its lock before a client can prompt.
                std::thread::spawn(move || checkpoint::recover(&store));
            })
            .await?;
        }

        #[allow(deprecated)] // shortcut: same as bunshn_client::ring_provider
        let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(vec![id.cert.clone()], id.key.clone_key())?;
        tls.alpn_protocols = vec![ALPN.to_vec()];
        let mut transport = quinn::TransportConfig::default();
        transport
            .max_concurrent_bidi_streams(1u32.into())
            .max_concurrent_uni_streams(0u32.into())
            .datagram_receive_buffer_size(None)
            .receive_window(MAX_HELLO.into());
        let mut server_config =
            ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
        server_config.transport_config(Arc::new(transport));
        let endpoint = Endpoint::server(server_config, config.addr).map_err(|e| {
            match e.kind() == std::io::ErrorKind::AddrInUse {
                true => port::taken_error(config.addr),
                false => e.into(),
            }
        })?;

        let pairing = identity::write_pairing(&config.data_dir, &id, endpoint.local_addr()?)?;
        lock(&store).cert_sha256.clone_from(&pairing.cert_sha256);
        let token = Arc::<str>::from(id.token);
        let claude_bin = config
            .claude_bin
            .map_or_else(claude::resolve_bin, PathBuf::into_os_string);
        let opencode_spec = opencode::spec(config.opencode_bin.map(PathBuf::into_os_string));
        let grok_spec = grok::spec(config.grok_bin.map(PathBuf::into_os_string));
        let antigravity_spec =
            antigravity::spec(config.antigravity_bin.map(PathBuf::into_os_string));
        let codex_bin = codex::resolve(config.codex_bin.map(PathBuf::into_os_string));
        let bins = vec![
            (Provider::ClaudeCode, claude_bin.clone()),
            (Provider::OpenCode, opencode_spec.bin.clone()),
            (Provider::Codex, codex_bin.clone()),
            (Provider::Grok, grok_spec.bin.clone()),
            (Provider::Antigravity, antigravity_spec.bin.clone()),
        ];
        let voices = Arc::new(speak::Voices::new(&config.data_dir));
        let core = Arc::new(Core {
            pr: workspace::PrTools {
                hosts: workspace::Hosts {
                    clients: forge::default_clients()
                        .into_iter()
                        .chain(
                            config
                                .forge_clients
                                .into_iter()
                                .map(|(host, kind, id)| forge::Client { host, kind, id }),
                        )
                        .collect(),
                    github_api: config
                        .github_api
                        .unwrap_or_else(|| "https://api.github.com".to_owned()),
                },
                pending: Mutex::default(),
            },
            claude: ClaudeAdapter::new(store.clone(), Some(claude_bin.clone()), config.claude_home),
            opencode: if config.opencode_acp {
                opencode::OpenCode::Acp(AcpAdapter::new(store.clone(), opencode_spec))
            } else {
                opencode::OpenCode::Http(opencode_http::OpenCodeHttp::new(
                    store.clone(),
                    opencode_spec.bin,
                ))
            },
            codex: CodexAdapter::new(store.clone(), codex_bin),
            grok: AcpAdapter::new(store.clone(), grok_spec),
            antigravity: AcpAdapter::new(store.clone(), antigravity_spec),
            bins,
            asking: Default::default(),
            me: Default::default(),
            terminals: terminal::Terminals::new(store.clone()),
            auto: automation::Auto::default(),
            ruled: Default::default(),
            shared: {
                let data = config.data_dir.clone();
                std::thread::spawn(move || forge::protect(&data));
                shared::Shared::new(store.clone(), config.data_dir.clone())
            },
            scripts: Default::default(),
            lsp: lsp::Lsps::new(config.lsp_bin.map(PathBuf::into_os_string)),
            timeouts: config.timeouts,
            starting: Default::default(),
            messages: Default::default(),
            skill_asks: Default::default(),
            code: code::CodeIndex::new(),
            defaults: defaults::Defaults::default(),
            plans: Default::default(),
            voices,
            commands: Default::default(),
            updates: Default::default(),
            clients: Default::default(),
            apps: Default::default(),
            store,
        });
        let _ = core.me.set(Arc::downgrade(&core));
        lock(&core.store).own_claude = core.claude.skill_places("", Vec::new()).own;
        let mcp_bin = match config.mcp_bin {
            Some(b) => Some(b.into_os_string()),
            None => std::env::current_exe().ok().map(PathBuf::into_os_string),
        };
        if let Some(bin) = mcp_bin {
            lock(&core.store).set_mcp_launch(mcp::Launch {
                bin,
                defs: core.shared.defs(),
            });
        }
        search::tend(Arc::downgrade(&core.store));
        core.reschedule();
        tokio::spawn(automation::run(core.clone()));
        tokio::spawn(widget_script::tend(core.clone()));
        tokio::spawn(setup::tend(core.clone()));
        tokio::spawn(core.lsp.clone().reap());
        tokio::spawn(core.clone().poll_prs());
        tokio::spawn(core.clone().follow_pulls());
        tokio::spawn(core.clone().follow_sides());
        let ep = endpoint.clone();
        let accept_core = core.clone();
        let strangers = Arc::new(Semaphore::new(MAX_STRANGERS));
        tokio::spawn(async move {
            while let Some(incoming) = ep.accept().await {
                // This machine's own clients get in however many others knock.
                let stranger = match strangers.clone().try_acquire_owned() {
                    Ok(permit) => Some(permit),
                    Err(_) if is_local(incoming.remote_address(), incoming.local_ip()) => None,
                    Err(_) => {
                        incoming.refuse();
                        continue;
                    }
                };
                let (core, token) = (accept_core.clone(), token.clone());
                tokio::spawn(async move {
                    if let Err(e) = serve_connection(incoming, core, token, stranger).await {
                        eprintln!("connection ended: {e:#}");
                    }
                });
            }
        });
        Ok(Self {
            endpoint,
            pairing,
            core,
            dir_lock,
        })
    }

    /// Let clients update this server (`ClientMsg::Update`); until then they are told to do it
    /// on this computer.
    pub fn set_up_updates(&self, setup: update::Setup) {
        self.core.updates.set_up(setup);
    }

    pub fn pairing(&self) -> &Pairing {
        &self.pairing
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.endpoint.local_addr().expect("bound endpoint")
    }

    /// Stop the agents and shared tools nobody has used for `time`. The server does this by
    /// itself (`automation::IdleLimits`); tests do not wait that long.
    pub async fn end_unused_agents(&self, time: Duration) {
        let before = store::now_ms() - time.as_millis() as i64;
        self.core.end_unused(&|_| before).await;
        self.core.shared.end_unused(before);
    }

    /// Whether an agent waits for `thread` in `wait_thread`; for tests, which act once it does.
    pub fn is_waited_on(&self, thread: &ThreadId) -> bool {
        self.core.auto.is_waited_on(thread)
    }

    /// Stop accepting and close all connections.
    pub async fn shutdown(self) {
        lock(&self.core.store).stopping();
        self.core.scripts.close();
        self.core.auto.stop();
        let voices = self.core.voices.clone();
        let _ = tokio::task::spawn_blocking(move || voices.cancel()).await;
        self.core.claude.shutdown().await;
        self.core.opencode.shutdown().await;
        self.core.codex.shutdown().await;
        self.core.grok.shutdown().await;
        self.core.antigravity.shutdown().await;
        let terminals = self.core.terminals.clone();
        let _ = tokio::task::spawn_blocking(move || terminals.close_all()).await;
        self.core.lsp.close_all().await;
        self.endpoint.close(0u32.into(), b"shutdown");
        self.endpoint.wait_idle().await;
        // Closing the file is not enough on Unix: a process that is just starting has a copy of it.
        let _ = self.dir_lock.unlock();
    }
}

fn internal_err(e: anyhow::Error) -> ProtoError {
    ProtoError {
        code: bunshn_protocol::ErrorCode::Internal,
        message: format!("{e:#}"),
    }
}

/// A response's frame; one too large for a frame becomes an error, so the connection lives.
fn response_frame(id: u64, result: Result<Response, ProtoError>) -> Result<Vec<u8>, FrameError> {
    match encode(&ServerMsg::Response { id, result }) {
        Err(FrameError::TooLarge(n)) => encode(&ServerMsg::Response {
            id,
            result: Err(ProtoError {
                code: bunshn_protocol::ErrorCode::Internal,
                message: format!("response of {n} bytes is over the {MAX_FRAME} byte frame limit"),
            }),
        }),
        r => r,
    }
}

/// Compare secrets in time that does not depend on where they first differ.
fn same_secret(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

/// Keeps a connection in `Core::clients` for as long as it is served.
struct Listed(Arc<Core>, u64);

impl Listed {
    /// `store` is the lock its token was checked under: a device removed between the check and
    /// this would stay connected.
    fn new(core: &Arc<Core>, store: &Store, conn: &quinn::Connection, who: &Who) -> Self {
        let info = ClientInfo {
            addr: conn.remote_address().to_string(),
            local: matches!(who, Who::Local),
            since: devices::now(),
            device: match who {
                Who::Local => None,
                Who::Device(d) => Some(d.id),
            },
            connected: true,
        };
        note_seen(store, &info);
        // A counter, not quinn's id or `since` (seconds): the list keeps connect order.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        lock(&core.clients).insert(n, (info, conn.clone()));
        Listed(core.clone(), n)
    }
}

impl Drop for Listed {
    fn drop(&mut self) {
        self.0.apps.gone(self.1);
        let client = lock(&self.0.clients).remove(&self.1);
        if let Some((info, _)) = client {
            note_seen(&lock(&self.0.store), &info);
        }
    }
}

/// A paired device is here, or was until now: keep it for the list of devices.
fn note_seen(store: &Store, client: &ClientInfo) {
    if let Some(id) = client.device
        && let Err(e) = devices::seen(store.db(), id, &client.addr, devices::now())
    {
        eprintln!("devices: {e:#}");
    }
}

/// How a connection proved itself at its hello.
enum Who {
    Local,
    Device(devices::Device),
}

/// `Request::PairToken`: the token this client presents from now on. A new device gets its
/// first one, a device's old token is swapped for a fresh one; otherwise it is the one it came
/// with.
fn pair_token(core: &Core, who: &Who, presented: &str) -> Result<Response, ProtoError> {
    let token = match who {
        Who::Local => None,
        Who::Device(device) => {
            devices::renew(lock(&core.store).db(), *device, devices::now()).map_err(internal_err)?
        }
    };
    Ok(Response::Text(
        token.unwrap_or_else(|| presented.to_owned()),
    ))
}

/// Whether the client at `peer`, which reached the server at `here`, runs on this machine.
fn is_local(peer: SocketAddr, here: Option<IpAddr>) -> bool {
    let peer = peer.ip().to_canonical();
    // A server that listens on one address of the machine sees its own clients come from there.
    peer.is_loopback() || here.is_some_and(|ip| ip.to_canonical() == peer)
}

/// `stranger` is held until the client has proved itself.
async fn serve_connection(
    incoming: quinn::Incoming,
    core: Arc<Core>,
    token: Arc<str>,
    stranger: Option<OwnedSemaphorePermit>,
) -> Result<()> {
    let deadline = tokio::time::Instant::now() + core.timeouts.hello;
    let conn = timeout_at(deadline, incoming).await?.context("handshake")?;
    let hello = async {
        let (send, mut recv) = conn.accept_bi().await?;
        let msg = read_frame_within::<ClientMsg, _>(&mut recv, MAX_HELLO.into()).await?;
        anyhow::Ok((send, recv, msg))
    };
    let (mut send, mut recv, protocol_version, client_token, last_seq) =
        match timeout_at(deadline, hello).await {
            Ok(Ok((
                send,
                recv,
                ClientMsg::Hello {
                    protocol_version,
                    token,
                    last_seq,
                },
            ))) => (send, recv, protocol_version, token.0, last_seq),
            // Whatever the client's protocol: this is how one side catches up with the other.
            Ok(Ok((send, _, ClientMsg::Update { token: given, ask }))) => {
                let local = is_local(conn.remote_address(), conn.local_ip());
                if !(local && same_secret(&given.0, &token) || core.paired(&given.0)?) {
                    conn.close(close::UNAUTHORIZED.into(), b"bad token");
                    return Ok(());
                }
                drop(stranger);
                return update::answer(&core, &conn, send, ask).await;
            }
            // Not the same as a wrong one: the client, or this computer, was only slow.
            Err(_) => {
                conn.close(close::HELLO_LATE.into(), b"the connection was too slow");
                return Ok(());
            }
            Ok(_) => {
                conn.close(close::BAD_HELLO.into(), b"expected hello");
                return Ok(());
            }
        };
    // Version first, as `stdio.rs` does: an old client with a stale token is told to update,
    // not to re-pair.
    if protocol_version != PROTOCOL_VERSION {
        // The code alone tells any client; the reason names both versions for newer ones.
        let why = bunshn_protocol::version_mismatch(PROTOCOL_VERSION, protocol_version);
        eprintln!("refused a client: {why}");
        conn.close(close::VERSION_MISMATCH.into(), why.as_bytes());
        return Ok(());
    }
    // Three ways in: the local token (this machine only), a pairing code (once), or a paired
    // device's own token.
    let local = is_local(conn.remote_address(), conn.local_ip());
    let code = client_token.starts_with(bunshn_protocol::PAIR_CODE_PREFIX) && {
        let data = lock(&core.store).data_dir().to_path_buf();
        bunshn_client::take_pair_code(&data, &client_token)
    };
    let known = {
        let store = lock(&core.store);
        let who = if local && same_secret(&client_token, &token) {
            Some(Who::Local)
        } else if code {
            Some(Who::Device(devices::pair(store.db(), devices::now())?))
        } else {
            devices::check(store.db(), &client_token, devices::now())?.map(Who::Device)
        };
        who.map(|who| (Listed::new(&core, &store, &conn, &who), who))
    };
    let Some((listed, who)) = known else {
        conn.close(close::UNAUTHORIZED.into(), b"bad token");
        return Ok(());
    };
    let n = listed.1;
    let device = match &who {
        Who::Local => None,
        Who::Device(d) => Some(d.id),
    };
    let mut directed = core.apps.connected(n, device);
    drop(stranger);
    // From here on its one stream has the usual window.
    conn.set_receive_window(quinn::VarInt::MAX);
    let attach = lock(&core.store).attach(last_seq)?;
    eprintln!(
        "client connected (last_seq={last_seq:?}, {})",
        if attach.snapshot.is_some() {
            "snapshot"
        } else {
            "replay"
        }
    );
    write_frame(
        &mut send,
        &ServerMsg::Welcome {
            server_version: env!("CARGO_PKG_VERSION").to_owned(),
            protocol_version: PROTOCOL_VERSION,
            seq: attach.head,
            snapshot: attach.snapshot,
            unsent: attach.unsent,
        },
    )
    .await?;
    // Before anything that could let the client send: it says what the server takes, so that
    // what was pasted can be named with the first prompt. A client that does not know it skips it.
    let runs = lock(&core.store).run_defaults();
    let runs = runs.map_err(|e| anyhow::anyhow!(e.message))?;
    let runs = ServerMsg::Ephemeral(EphemeralEvent::RunDefaults(runs));
    write_frame(&mut send, &runs).await?;
    let days = message::DAYS;
    let messages = ServerMsg::Ephemeral(EphemeralEvent::TakesMessages { days });
    write_frame(&mut send, &messages).await?;
    for (seq, event) in attach.replay {
        write_frame(&mut send, &ServerMsg::Event { seq, event }).await?;
    }
    // After what was missed: a turn that began in it takes no mark away from this.
    let failed = lock(&core.store).failed_turns();
    let failed = failed.map_err(|e| anyhow::anyhow!(e.message))?;
    let failed = ServerMsg::Ephemeral(EphemeralEvent::FailedTurns(failed));
    write_frame(&mut send, &failed).await?;
    let limits = lock(&core.store).agent_limits();
    let limits = ServerMsg::Ephemeral(EphemeralEvent::AgentLimits(limits));
    write_frame(&mut send, &limits).await?;
    let skills = ServerMsg::Ephemeral(EphemeralEvent::ListsSkills);
    write_frame(&mut send, &skills).await?;
    let helpers = ServerMsg::Ephemeral(EphemeralEvent::ShowsHelpers);
    write_frame(&mut send, &helpers).await?;
    let scripts = ServerMsg::Ephemeral(EphemeralEvent::RunsScripts);
    write_frame(&mut send, &scripts).await?;
    let projects = ServerMsg::Ephemeral(EphemeralEvent::TellsProjects);
    write_frame(&mut send, &projects).await?;
    let times = ServerMsg::Ephemeral(EphemeralEvent::TimesTurns);
    write_frame(&mut send, &times).await?;
    let figures = ServerMsg::Ephemeral(EphemeralEvent::ShowsFigures);
    write_frame(&mut send, &figures).await?;
    let widgets = ServerMsg::Ephemeral(EphemeralEvent::ShowsWidgets {
        schema: bunshn_protocol::WIDGET_SCHEMA,
    });
    write_frame(&mut send, &widgets).await?;
    let allowed = ServerMsg::Ephemeral(EphemeralEvent::AllowedChanged);
    write_frame(&mut send, &allowed).await?;
    let tracks = ServerMsg::Ephemeral(EphemeralEvent::TracksAutomations);
    write_frame(&mut send, &tracks).await?;
    let layout = ServerMsg::Ephemeral(EphemeralEvent::TakesLayout);
    write_frame(&mut send, &layout).await?;
    let addresses = ServerMsg::Ephemeral(EphemeralEvent::FindsAddresses);
    write_frame(&mut send, &addresses).await?;
    let on = lock(&core.store).code_mode();
    let barred = lock(&core.scripts.barred).clone();
    let code_mode = ServerMsg::Ephemeral(EphemeralEvent::CodeMode { on, barred });
    write_frame(&mut send, &code_mode).await?;
    let look = ServerMsg::Ephemeral(lock(&core.store).computer_look());
    write_frame(&mut send, &look).await?;
    // Tells it if that has changed. It reads files, which nobody waits for here.
    let look = core.clone();
    tokio::spawn(async move { code_mode::barred(&look, None).await });
    let links = lock(&core.store).project_links();
    let links = links.map_err(|e| anyhow::anyhow!(e.message))?;
    let links = ServerMsg::Ephemeral(EphemeralEvent::ProjectLinks(links));
    write_frame(&mut send, &links).await?;

    // Reading in its own task keeps `read_frame` out of `select!`, which is not cancel-safe.
    let (req_tx, mut req_rx) = mpsc::channel(32);
    tokio::spawn(async move {
        while let Ok(msg) = read_frame::<ClientMsg, _>(&mut recv).await {
            if req_tx.send(msg).await.is_err() {
                break;
            }
        }
    });

    let (done_tx, mut done_rx) = mpsc::channel::<(u64, Result<Response, ProtoError>)>(8);
    // The last request of each lane that has an order.
    let mut lanes = HashMap::<(Lane, Option<ThreadId>), JoinHandle<()>>::new();
    let mut live = attach.live;
    let mut ephemeral = attach.ephemeral;
    let mut kept = attach.kept_changes;
    let mut last_sent = attach.head;
    let mut follows: Option<Follows> = None;
    let watch = lock(&core.store).watch_widgets();
    let wants = |f: &Option<Follows>, e: &EphemeralEvent| f.as_ref().is_none_or(|f| f.wants(e));
    'next: loop {
        let (id, result) = tokio::select! {
            msg = req_rx.recv() => 'now: {
                // Reader gone means the client disconnected.
                let Some(msg) = msg else { return Ok(()) };
                let ClientMsg::Request { id, req } = msg else {
                    conn.close(close::BAD_HELLO.into(), b"unexpected hello");
                    return Ok(());
                };
                let own = matches!(who, Who::Local);
                if let Some(why) = may_not(&core, own, &req) {
                    let result = Err(store::bad(why));
                    write_frame(&mut send, &ServerMsg::Response { id, result }).await?;
                    continue 'next;
                }
                // Before it is done: the agent that it starts may ask for the app at once.
                if let Some(thread) = layout::message_for(&req)
                    && lock(&core.store).ctx(thread).is_ok()
                {
                    core.apps.sent(thread, n);
                }
                let work = match req {
                    Request::PressWidget {
                        id: widget,
                        part,
                        act,
                        values,
                        confirm,
                        thread,
                    } => {
                        let press = widgets::Pressing {
                            id: widget,
                            part,
                            act,
                            values,
                            confirm,
                            thread,
                        };
                        let may = |req: &Request| may_not(&core, own, req);
                        match core.press_begins(&watch, press, may) {
                            Ok(pull_widget::Press::Does(pressed)) => Work::Press(pressed),
                            Ok(pull_widget::Press::Said(said)) => {
                                break 'now (id, Ok(Response::WidgetPressed(said)));
                            }
                            Err(e) => break 'now (id, Err(e)),
                        }
                    }
                    req => Work::Ask(req),
                };
                let req = match &work {
                    Work::Press(pressed) => pressed.req(),
                    Work::Ask(req) => req,
                };
                let lane = lane(req);
                if lane != Lane::Line {
                    let key = (lane, req.thread_id().cloned());
                    let last = lanes.remove(&key);
                    let (core, done) = (core.clone(), done_tx.clone());
                    let watch = watch.clone();
                    let task = tokio::spawn(async move {
                        if let Some(last) = last {
                            let _ = last.await;
                        }
                        let mut result = match work {
                            // Not through `handle`, which is deep as it is and comes again below.
                            Work::Ask(Request::SendMessage(m)) => {
                                layout::FROM.scope(n, Box::pin(core.take_message(m))).await
                            }
                            Work::Press(pressed) => {
                                layout::FROM.scope(n, core.press_goes_on(&watch, *pressed)).await
                            }
                            Work::Ask(req) => layout::FROM.scope(n, core.client_asks(req)).await,
                        };
                        if let Ok(Response::SharedActions(s)) = &mut result {
                            s.may_trust = own;
                        }
                        let _ = done.send((id, result)).await;
                    });
                    if lane != Lane::Free {
                        lanes.retain(|_, t| !t.is_finished());
                        lanes.insert(key, task);
                    }
                    continue 'next;
                }
                let req = match work {
                    Work::Ask(req) => req,
                    Work::Press(pressed) => {
                        let result = layout::FROM.scope(n, core.press_goes_on(&watch, *pressed));
                        break 'now (id, result.await);
                    }
                };
                let result = match req {
                    Request::Follow { threads, terminals } => {
                        follows = Some(Follows {
                            threads: threads.into_iter().collect(),
                            terminals: terminals.into_iter().collect(),
                        });
                        Ok(Response::Ok)
                    }
                    Request::GetWidgets { scopes, have } => {
                        lock(&core.store).get_widgets(&watch, scopes, have)
                    }
                    Request::PairToken => pair_token(&core, &who, &client_token),
                    req @ (Request::TellLayout { .. }
                    | Request::LastLayout
                    | Request::LayoutDone { .. }) => layout::request(&core, n, req),
                    req => layout::FROM.scope(n, core.client_asks(req)).await,
                };
                (id, result)
            },
            Some(done) = done_rx.recv() => done,
            Some(event) = directed.recv() => {
                write_frame(&mut send, &ServerMsg::Ephemeral(event)).await?;
                continue;
            }
            ev = ephemeral.recv() => {
                match ev {
                    Ok(event) if !wants(&follows, &event) => {}
                    Ok(event) => {
                        // It is about a reply that has ended: the client hears of that first.
                        let after = matches!(event, EphemeralEvent::PromptSuggested { .. });
                        if after && !catch_up(&mut live, &mut last_sent, &mut send, &conn).await? {
                            return Ok(());
                        }
                        write_frame(&mut send, &ServerMsg::Ephemeral(event)).await?;
                    }
                    // Deltas are best-effort; the final message covers anything dropped.
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => return Ok(()),
                }
                continue;
            }
            _ = watch.due() => {
                if let Some(event) = watch.take() {
                    write_frame(&mut send, &ServerMsg::Ephemeral(event)).await?;
                }
                continue;
            }
            change = kept.recv() => {
                match change {
                    // Only the app on this machine restarts: nothing for a paired device.
                    Ok(EphemeralEvent::RestartToUpdate) if !matches!(who, Who::Local) => {}
                    Ok(event) if !wants(&follows, &event) => {}
                    Ok(event) => write_frame(&mut send, &ServerMsg::Ephemeral(event)).await?,
                    // Nothing covers a missed change, as with `live` below.
                    Err(RecvError::Lagged(_)) => {
                        conn.close(close::LAGGED.into(), b"lagged");
                        return Ok(());
                    }
                    Err(RecvError::Closed) => return Ok(()),
                }
                continue;
            }
            ev = live.recv() => {
                match ev {
                    Ok((seq, event)) if seq > last_sent => {
                        last_sent = seq;
                        write_frame(&mut send, &ServerMsg::Event { seq, event }).await?;
                    }
                    Ok(_) => {}
                    // Too slow to keep up; the client reconnects and resumes from its last seq.
                    Err(RecvError::Lagged(_)) => {
                        conn.close(close::LAGGED.into(), b"lagged");
                        return Ok(());
                    }
                    Err(RecvError::Closed) => return Ok(()),
                }
                continue;
            }
        };
        // Anything the response reflects was broadcast before the store lock was released, so
        // flush those events first: a client can then treat events that arrive before a response
        // as already covered by it.
        if !catch_up(&mut live, &mut last_sent, &mut send, &conn).await? {
            return Ok(());
        }
        // Those that no client may miss are part of it too.
        loop {
            match kept.try_recv() {
                Ok(EphemeralEvent::RestartToUpdate) if !matches!(who, Who::Local) => {}
                Ok(event) if !wants(&follows, &event) => {}
                Ok(event) => write_frame(&mut send, &ServerMsg::Ephemeral(event)).await?,
                Err(TryRecvError::Empty) => break,
                Err(_) => {
                    conn.close(close::LAGGED.into(), b"lagged");
                    return Ok(());
                }
            }
        }
        send.write_all(&response_frame(id, result)?).await?;
    }
}

/// Send the events that were broadcast so far; false when the connection is over.
async fn catch_up(
    live: &mut tokio::sync::broadcast::Receiver<store::SeqEvent>,
    last_sent: &mut u64,
    send: &mut quinn::SendStream,
    conn: &quinn::Connection,
) -> anyhow::Result<bool> {
    loop {
        match live.try_recv() {
            Ok((seq, event)) if seq > *last_sent => {
                *last_sent = seq;
                write_frame(send, &ServerMsg::Event { seq, event }).await?;
            }
            Ok(_) => {}
            Err(TryRecvError::Empty) => return Ok(true),
            Err(TryRecvError::Lagged(_)) => {
                conn.close(close::LAGGED.into(), b"lagged");
                return Ok(false);
            }
            Err(TryRecvError::Closed) => return Ok(false),
        }
    }
}

/// What a connection has asked for with `Request::Follow`.
struct Follows {
    threads: HashSet<ThreadId>,
    terminals: HashSet<TerminalOf>,
}

impl Follows {
    fn wants(&self, e: &EphemeralEvent) -> bool {
        let terminal = |thread_id: &ThreadId, run| {
            self.terminals.contains(&TerminalOf {
                thread_id: thread_id.clone(),
                run,
            })
        };
        match e {
            EphemeralEvent::TextDelta { thread_id, .. }
            | EphemeralEvent::ReasoningDelta { thread_id, .. }
            | EphemeralEvent::RunChanged { thread_id, .. }
            | EphemeralEvent::RunRemoved { thread_id, .. }
            | EphemeralEvent::HelperChanged { thread_id, .. } => self.threads.contains(thread_id),
            EphemeralEvent::TerminalOutput { thread_id, .. } => terminal(thread_id, None),
            EphemeralEvent::RunOutput { thread_id, id, .. } => terminal(thread_id, Some(*id)),
            EphemeralEvent::TerminalExited { .. }
            | EphemeralEvent::UnsentChanged(_)
            | EphemeralEvent::ScratchChanged { .. }
            | EphemeralEvent::ScratchDeleted { .. }
            | EphemeralEvent::Shown { .. }
            | EphemeralEvent::FileChanged { .. }
            | EphemeralEvent::RestartToUpdate
            | EphemeralEvent::PromptSuggested { .. }
            | EphemeralEvent::PlanLimitsChanged(_)
            | EphemeralEvent::VoiceProgress(_)
            | EphemeralEvent::AgentLimits(_)
            | EphemeralEvent::ListsSkills
            | EphemeralEvent::ShowsHelpers
            | EphemeralEvent::RunsScripts
            | EphemeralEvent::TellsProjects
            | EphemeralEvent::TimesTurns
            | EphemeralEvent::ShowsFigures
            // Sent by the connection itself, for what it asked about (`widgets.rs`).
            | EphemeralEvent::ShowsWidgets { .. }
            | EphemeralEvent::WidgetChanged { .. }
            | EphemeralEvent::WidgetGone { .. }
            | EphemeralEvent::AllowedChanged
            | EphemeralEvent::TracksAutomations
            | EphemeralEvent::TakesMessages { .. }
            | EphemeralEvent::TakesLayout
            | EphemeralEvent::FindsAddresses
            | EphemeralEvent::CodeMode { .. }
            | EphemeralEvent::ComputerLook { .. }
            // Sent by the connection it is for (`layout.rs`).
            | EphemeralEvent::ArrangeLayout { .. }
            | EphemeralEvent::ProjectLinks(_)
            | EphemeralEvent::FailedTurns(_)
            | EphemeralEvent::RunDefaults(_) => true,
        }
    }
}

/// Which of a connection's requests wait for each other, so that a slow one holds up nothing
/// else.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Lane {
    /// In the order they came; events and other replies wait too.
    Line,
    /// Beside everything else.
    Free,
    /// Beside everything else, but in order among themselves: a thread's git actions (hooks,
    /// network) ...
    Git,
    /// ... what starts, stops or undoes a thread's work, or moves it (a snapshot can wait for
    /// minutes while another one is tidied up) ...
    Work,
    /// ... and the sign-ins to git hosts (network).
    Forge,
}

/// What a connection asks for.
enum Work {
    Ask(Request),
    /// Of a widget's button: it waits in the lane of the request behind it.
    Press(Box<pull_widget::Pressed>),
}

/// Why a connection may not send this request. `own`: it is this computer's own client.
fn may_not(core: &Core, own: bool, req: &Request) -> Option<&'static str> {
    match rights::of(req) {
        _ if own => None,
        Right::Any => None,
        Right::Trust => Some("only Bunshn on the server's own computer can trust commands"),
        Right::Devices => Some("only this machine's own client may manage devices"),
        Right::Answer => core.trusts_a_skill(req).then_some(
            "only Bunshn on the server's own computer can always allow this; here you can allow it once",
        ),
    }
}

fn lane(req: &Request) -> Lane {
    match req {
        // MCP calls can wait for minutes (`wait_thread`), language servers for seconds, and
        // harness calls (polish, starting an agent to list its models, commands or defaults) up
        // to minutes. A new thread shows in the list while its worktree is made.
        Request::Mcp { .. }
        | Request::LspDiagnostics { .. }
        | Request::LspHover { .. }
        | Request::CodeOutline { .. }
        | Request::CodeSearch { .. }
        | Request::CodeMap { .. }
        | Request::Search { .. }
        | Request::FindInThread { .. }
        | Request::FindFiles { .. }
        | Request::GetAddresses { .. }
        // Its own lock and the version it names keep the order.
        | Request::WriteFile { .. }
        | Request::PolishText { .. }
        | Request::Transcribe { .. }
        | Request::Speak { .. }
        | Request::CancelVoiceDownload
        | Request::RemoveVoice
        | Request::ListModels { .. }
        | Request::ListAgents { .. }
        | Request::ListToolServers { .. }
        | Request::CheckSharedTool(_)
        | Request::KeySharedTool { .. }
        | Request::SignInSharedTool { .. }
        | Request::SignedInSharedTool { .. }
        | Request::AddSharedTool { .. }
        | Request::SetSharedTool { .. }
        | Request::FindSharedTools
        | Request::ListCommands { .. }
        | Request::ListSkills { .. }
        | Request::ProjectFacts { .. }
        | Request::ListHarnesses
        | Request::HarnessDefault { .. }
        | Request::HarnessModels { .. }
        | Request::PlanLimits { .. }
        // Only reads, and git can take long.
        | Request::GetDiff { .. }
        | Request::PreviewHandoff { .. }
        | Request::GenerateCommitMessage { .. }
        | Request::StartThread(_)
        | Request::StartWithFiles { .. }
        | Request::SpawnThread { worktree: true, .. }
        | Request::RunAutomation { .. }
        | Request::DraftAutomation { .. }
        | Request::RemoveProject { .. }
        | Request::RemoveProjectStashed { .. }
        | Request::ListBranchesDetailed { .. }
        | Request::Fetch { .. }
        | Request::GetPullRequest { .. }
        | Request::GetCheckLog { .. }
        | Request::PrepareCheckFix { .. }
        | Request::SuggestActions { .. }
        | Request::RunAction { .. }
        | Request::RunScript { .. }
        | Request::PrepareRunFix { .. }
        | Request::SkipSetup { .. }
        | Request::RetrySetup { .. }
        | Request::GetSharedActions { .. }
        | Request::TrustActions { .. }
        | Request::ForgetActionsTrust { .. }
        | Request::GetConflict { .. }
        | Request::BrowseFolders { .. }
        | Request::AnswerApproval { .. }
        | Request::AllowFor { .. }
        | Request::AnswerQuestion { .. }
        | Request::AllowWithKeys { .. } => Lane::Free,
        Request::Commit { .. }
        | Request::CommitHunks { .. }
        | Request::MergeIntoParent { .. }
        | Request::Push { .. }
        | Request::ForcePush { .. }
        | Request::CreatePullRequest { .. }
        | Request::MergePullRequest { .. }
        | Request::SetAutoMerge { .. }
        | Request::MarkPullRequestReady { .. }
        | Request::GetGitStatus { .. } => Lane::Git,
        // A new thread can take a while, and no other request is about it yet.
        Request::SendMessage(m) if !matches!(m.message.to, MessageTo::Thread(_)) => Lane::Free,
        Request::SendPrompt { .. }
        | Request::SendMessage(_)
        | Request::QueuePrompt { .. }
        | Request::SendWithFiles { .. }
        | Request::SteerPrompt { .. }
        | Request::SendQueuedNow { .. }
        // In order with the prompts they are about.
        | Request::EditQueuedPrompt { .. }
        | Request::MoveQueuedPrompt { .. }
        | Request::Interrupt { .. }
        | Request::GoOn { .. }
        | Request::CreateWorktree { .. }
        | Request::RemoveWorktree { .. }
        | Request::RevertFile { .. }
        | Request::RevertHunk { .. }
        | Request::RewindToTurn { .. }
        | Request::ClearContext { .. }
        | Request::RestartAgent { .. }
        | Request::DeleteThread { .. }
        | Request::DeleteThreadStashed { .. }
        | Request::SwitchBranch { .. }
        | Request::Pull { .. }
        | Request::UpdateFromBase { .. }
        | Request::RestoreStash { .. }
        | Request::StashToBranch { .. }
        | Request::DropStash { .. }
        | Request::StartMerge { .. }
        | Request::SolveStash { .. }
        | Request::PrepareMergeFix { .. }
        | Request::ResolveConflict { .. }
        | Request::FinishMerge { .. }
        | Request::AbortMerge { .. }
        | Request::BringIn { .. }
        | Request::UndoRebase { .. }
        | Request::TakeRemote { .. }
        | Request::MoveThread { .. }
        // In order with the prompts they apply to, and they can wait for an agent to end.
        | Request::SetThreadOptions { .. }
        | Request::SetThreadProvider { .. }
        | Request::SetHandoff { .. }
        | Request::SetThreadAgent { .. }
        | Request::SetThreadEffort { .. }
        | Request::SetThreadExtra { .. }
        | Request::GoOnWith { .. }
        | Request::SetAgentAccess { .. } => Lane::Work,
        Request::ListForges
        | Request::ForgeSignIn { .. }
        | Request::ForgeSignInPoll { .. }
        | Request::ForgeSetToken { .. }
        | Request::ForgeSignOut { .. } => Lane::Forge,
        _ => Lane::Line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_hears_only_what_it_follows() {
        let id = |s: &str| ThreadId(s.into());
        let follows = Follows {
            threads: HashSet::from([id("a")]),
            terminals: HashSet::from([TerminalOf {
                thread_id: id("b"),
                run: Some(7),
            }]),
        };
        let text = |t: &str| EphemeralEvent::TextDelta {
            thread_id: id(t),
            message_id: "m".into(),
            text: "x".into(),
        };
        let run = |t: &str, run| EphemeralEvent::RunOutput {
            thread_id: id(t),
            id: run,
            offset: 0,
            data: vec![1],
        };
        let shell = |t: &str| EphemeralEvent::TerminalOutput {
            thread_id: id(t),
            offset: 0,
            data: vec![1],
        };
        let heard = [text("a"), text("b"), run("b", 7), run("b", 8), run("a", 7)];
        let heard = heard.map(|e| follows.wants(&e));
        assert_eq!(heard, [true, false, true, false, false]);
        // A command is not the thread's shell.
        assert!(!follows.wants(&shell("a")) && !follows.wants(&shell("b")));
        // What nobody can ask for again comes in any case.
        let nothing = Follows {
            threads: HashSet::new(),
            terminals: HashSet::new(),
        };
        let typed = bunshn_protocol::Unsent::nothing(MessageTo::Thread(id("a")));
        assert!(nothing.wants(&EphemeralEvent::UnsentChanged(typed)));
    }

    /// The runner acts on every turn end and approval, however many events came in before it
    /// could look.
    #[tokio::test(flavor = "current_thread")]
    async fn a_flood_of_events_loses_no_report() {
        use bunshn_protocol::{
            ApprovalId, Automation, AutomationTarget, Event, Role, ThreadStatus, Trigger,
        };
        let dir = temp::temp_dir("flood");
        // Both threads that are prompted stay busy, so the prompts wait in their queues and no
        // agent is started.
        let none = Some(dir.join("no-agent"));
        let server = Server::start(Config {
            data_dir: dir.join("data"),
            addr: "127.0.0.1:0".parse().unwrap(),
            claude_bin: none.clone(),
            claude_home: None,
            opencode_bin: none.clone(),
            opencode_acp: true,
            codex_bin: none.clone(),
            grok_bin: none.clone(),
            antigravity_bin: none.clone(),
            github_api: Some(String::new()),
            forge_clients: Vec::new(),
            mcp_bin: none.clone(),
            lsp_bin: none,
            timeouts: Default::default(),
        })
        .await
        .unwrap();
        // The runner is listening.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let (main, watcher) = {
            let mut st = lock(&server.core.store);
            let Response::Project(p) = st
                .handle(Request::AddProject {
                    path: dir.to_string_lossy().into_owned(),
                })
                .unwrap()
            else {
                panic!("project")
            };
            let main = p.default_thread_id;
            let watcher = st.new_top_thread(&p.id, "Watcher".into()).unwrap().id;
            let child = st
                .agent_child(&main, "Worker".into(), None, false, Default::default())
                .unwrap()
                .id;
            for trigger in [
                Trigger::TurnEnded {
                    source: child.clone(),
                    children: false,
                    ok: None,
                },
                Trigger::NeedsApproval {
                    source: child.clone(),
                    children: false,
                },
            ] {
                st.put_automation(Automation {
                    id: String::new(),
                    project_id: p.id.clone(),
                    name: "watch".into(),
                    prompt: "seen {title}".into(),
                    trigger,
                    target: AutomationTarget::Thread(watcher.clone()),
                    enabled: true,
                    created_by: None,
                    last_run: None,
                    next_run: None,
                    last_error: None,
                })
                .unwrap();
            }
            st.begin_turn(&main, "work").unwrap();
            st.begin_turn(&watcher, "watch").unwrap();
            st.owe_reply(&main, &child).unwrap();
            let (_, turn) = st.begin_turn(&child, "do it").unwrap();
            let asked = Event::ApprovalRequested {
                thread_id: child.clone(),
                approval_id: ApprovalId("a".into()),
                tool_name: "Bash".into(),
                input_summary: String::new(),
                input_json: String::new(),
                call_id: None,
            };
            st.emit(&child, None, vec![asked]).unwrap();
            let ended = Event::TurnCompleted {
                thread_id: child.clone(),
                turn_id: turn.clone(),
                ok: true,
                error: None,
                usage: None,
            };
            let idle = Some(ThreadStatus::Idle);
            st.finish_turn(
                &child,
                &turn,
                true,
                None,
                (0, 0, 0),
                None,
                idle,
                vec![ended],
            )
            .unwrap();
            // Far more than the live channel holds, before the runner gets to run.
            let noise = Event::MessageAppended {
                thread_id: main.clone(),
                role: Role::Assistant,
                text: "noise".into(),
                message_id: None,
            };
            st.emit(&main, None, vec![noise; 3000]).unwrap();
            (main, watcher)
        };
        let queued = |thread: &ThreadId| -> Vec<String> {
            let st = lock(&server.core.store);
            let db = st.db();
            let mut q = db
                .prepare("SELECT text FROM prompt_queue WHERE thread_id = ?1")
                .unwrap();
            let rows = q.query_map([&thread.0], |r| r.get(0)).unwrap();
            rows.map(Result::unwrap).collect()
        };
        for _ in 0..100 {
            if !queued(&main).is_empty() && queued(&watcher).len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // Time for a second delivery to show.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let reports = queued(&main);
        assert_eq!(reports.len(), 1, "{reports:?}");
        assert!(reports[0].starts_with("[Bunshn] Child thread"));
        assert_eq!(queued(&watcher).len(), 2, "event automations");
        server.shutdown().await;
    }

    /// A report that arrives while an update restarts the server is kept as what it is, not as a
    /// prompt of the user's, which a failed turn would hold back.
    #[tokio::test(flavor = "current_thread")]
    async fn a_report_during_an_update_restart_is_not_the_users() {
        let dir = temp::temp_dir("restart-report");
        let none = Some(dir.join("no-agent"));
        let server = Server::start(Config {
            data_dir: dir.join("data"),
            addr: "127.0.0.1:0".parse().unwrap(),
            claude_bin: none.clone(),
            claude_home: None,
            opencode_bin: none.clone(),
            opencode_acp: true,
            codex_bin: none.clone(),
            grok_bin: none.clone(),
            antigravity_bin: none.clone(),
            github_api: Some(String::new()),
            forge_clients: Vec::new(),
            mcp_bin: none.clone(),
            lsp_bin: none,
            timeouts: Default::default(),
        })
        .await
        .unwrap();
        let parent = {
            let mut st = lock(&server.core.store);
            let path = dir.to_string_lossy().into_owned();
            let Response::Project(p) = st.handle(Request::AddProject { path }).unwrap() else {
                panic!("project")
            };
            st.restarting = true;
            p.default_thread_id
        };
        server
            .core
            .deliver(&parent, "[Bunshn] report".into())
            .await
            .unwrap();
        let user: bool = lock(&server.core.store)
            .db()
            .query_row("SELECT user FROM prompt_queue", [], |r| r.get(0))
            .unwrap();
        assert!(!user);
        server.shutdown().await;
    }

    /// Only what comes by the requests that carry the user's own words counts as said by them.
    #[tokio::test(flavor = "current_thread")]
    async fn the_users_words_are_those_of_their_own_requests() {
        let dir = temp::temp_dir("typed-words");
        let none = Some(dir.join("no-agent"));
        let server = Server::start(Config {
            data_dir: dir.join("data"),
            addr: "127.0.0.1:0".parse().unwrap(),
            claude_bin: none.clone(),
            claude_home: None,
            opencode_bin: none.clone(),
            opencode_acp: true,
            codex_bin: none.clone(),
            grok_bin: none.clone(),
            antigravity_bin: none.clone(),
            github_api: Some(String::new()),
            forge_clients: Vec::new(),
            mcp_bin: none.clone(),
            lsp_bin: none,
            timeouts: Default::default(),
        })
        .await
        .unwrap();
        let core = &server.core;
        let project = {
            let path = dir.to_string_lossy().into_owned();
            let made = lock(&core.store).handle(Request::AddProject { path });
            let Ok(Response::Project(p)) = made else {
                panic!("project")
            };
            p
        };
        let text = || "use Codex".to_owned();
        for way in ["send", "queue", "steer", "agent", "report"] {
            let thread_id = lock(&core.store)
                .new_top_thread(&project.id, way.into())
                .unwrap()
                .id;
            let id = thread_id.clone();
            // The turn fails, as there is no agent; the message is there all the same.
            let _ = match way {
                "send" => core
                    .handle(Request::SendPrompt {
                        thread_id,
                        text: text(),
                    })
                    .await
                    .map(drop),
                "queue" => core
                    .handle(Request::QueuePrompt {
                        thread_id,
                        text: text(),
                    })
                    .await
                    .map(drop),
                "steer" => core
                    .handle(Request::SteerPrompt {
                        thread_id,
                        text: text(),
                        files: Vec::new(),
                    })
                    .await
                    .map(drop),
                "agent" => core.deliver(&thread_id, text()).await.map(drop),
                _ => core
                    .deliver(&thread_id, "[Bunshn] use Codex".into())
                    .await
                    .map(drop),
            };
            let setup = limits::ChildSetup {
                provider: Some(Provider::Codex),
                ..Default::default()
            };
            let plan = lock(&core.store).child_plan(&id, &setup, None).unwrap();
            let users = ["send", "queue", "steer"].contains(&way);
            assert_eq!(plan.beyond.is_empty(), users, "{way}");
        }
        server.shutdown().await;
    }

    /// A queued prompt or report on its way when an update restarts the server keeps its place
    /// and whose it is.
    #[tokio::test(flavor = "current_thread")]
    async fn a_prompt_caught_by_a_restart_keeps_its_place_and_kind() {
        let dir = temp::temp_dir("restart-queued");
        let none = Some(dir.join("no-agent"));
        let server = Server::start(Config {
            data_dir: dir.join("data"),
            addr: "127.0.0.1:0".parse().unwrap(),
            claude_bin: none.clone(),
            claude_home: None,
            opencode_bin: none.clone(),
            opencode_acp: true,
            codex_bin: none.clone(),
            grok_bin: none.clone(),
            antigravity_bin: none.clone(),
            github_api: Some(String::new()),
            forge_clients: Vec::new(),
            mcp_bin: none.clone(),
            lsp_bin: none,
            timeouts: Default::default(),
        })
        .await
        .unwrap();
        let (thread, popped) = {
            let mut st = lock(&server.core.store);
            let path = dir.to_string_lossy().into_owned();
            let Response::Project(p) = st.handle(Request::AddProject { path }).unwrap() else {
                panic!("project")
            };
            let thread = p.default_thread_id;
            st.queue_prompt(&thread, "[Bunshn] report", false).unwrap();
            st.queue_prompt(&thread, "mine", true).unwrap();
            let popped = st.pop_prompt(&thread, false).unwrap().unwrap();
            // The update starts between the queue being read and the prompt being sent.
            st.restarting = true;
            (thread, popped)
        };
        let text = popped.0.text.clone();
        let keep = IfRestarting::PutBack(popped.0, popped.1);
        server.core.start_prompt(thread, text, keep).await.unwrap();
        let queue: Vec<(String, bool)> = {
            let st = lock(&server.core.store);
            let mut q = st
                .db()
                .prepare("SELECT text, user FROM prompt_queue ORDER BY seq")
                .unwrap();
            let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
            rows.map(Result::unwrap).collect()
        };
        assert_eq!(
            queue,
            [("[Bunshn] report".into(), false), ("mine".into(), true)]
        );
        server.shutdown().await;
    }

    /// Uploads wait in the connection, not decoded in memory.
    #[test]
    fn uploads_run_in_order() {
        let upload = Request::Upload {
            to: MessageTo::New(bunshn_protocol::ProjectId("p".into())),
            name: "a".into(),
            bytes: Vec::new(),
        };
        assert!(matches!(lane(&upload), Lane::Line));
    }

    /// A diff holds up nothing; options keep their order against prompts.
    #[test]
    fn slow_requests_leave_the_line() {
        let thread_id = ThreadId("t".into());
        let diff = Request::GetDiff {
            thread_id: thread_id.clone(),
            scope: bunshn_protocol::DiffScope::Thread,
        };
        assert!(matches!(lane(&diff), Lane::Free));
        let effort = Request::SetThreadEffort {
            thread_id: thread_id.clone(),
            effort: None,
        };
        let prompt = Request::SendPrompt {
            thread_id,
            text: String::new(),
        };
        assert!(matches!(lane(&effort), Lane::Work) && matches!(lane(&prompt), Lane::Work));
        assert!(effort.thread_id() == prompt.thread_id());
    }

    #[test]
    fn only_this_machine_is_local() {
        let local = |peer: &str, here: &str| {
            is_local(SocketAddr::new(peer.parse().unwrap(), 9), here.parse().ok())
        };
        assert!(local("127.0.0.1", "127.0.0.1") && local("::1", ""));
        assert!(local("192.168.1.5", "192.168.1.5") && local("::ffff:192.168.1.5", "192.168.1.5"));
        assert!(!local("192.168.1.6", "192.168.1.5") && !local("192.168.1.5", ""));
    }

    /// Whatever the database says, only a thread's own folder goes.
    #[test]
    fn only_folders_made_for_threads_are_deleted() {
        let dir = temp::temp_dir("folders");
        let root = dir.join("threads");
        let (own, gone, other) = (root.join("t"), root.join("gone"), dir.join("project"));
        let kept = [root.clone(), other.clone(), root.join("u/deep")];
        for d in kept.iter().chain([&own]) {
            std::fs::create_dir_all(d).unwrap();
        }
        let up = root.join("t/../../project");
        let all = kept.iter().chain([&up, &gone, &own]);
        let all: Vec<String> = all.map(|p| p.to_string_lossy().into_owned()).collect();
        remove_folders(&all, &root).unwrap();
        assert!(kept.iter().all(|d| d.exists()) && !own.exists());
    }

    #[test]
    fn oversize_response_becomes_an_error() {
        let big = Ok(Response::Text("x".repeat(MAX_FRAME + 1)));
        let msg: ServerMsg = bunshn_protocol::decode(&response_frame(9, big).unwrap()).unwrap();
        assert!(
            matches!(msg, ServerMsg::Response { id: 9, result: Err(e) } if e.message.contains("frame limit"))
        );
        let small = response_frame(1, Ok(Response::Ok)).unwrap();
        assert!(matches!(
            bunshn_protocol::decode(&small).unwrap(),
            ServerMsg::Response {
                id: 1,
                result: Ok(Response::Ok)
            }
        ));
    }
}
