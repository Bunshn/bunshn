//! One thread's chat as it grows: messages, steps, sub-threads and what the agent asks. The open
//! thread and each of its sub-threads have one. By the rules of the desktop's chat
//! (`bunshn-desktop` `timeline.rs` and `subthread.rs`): keep the two the same.

use bunshn_client::words::{UNFINISHED, describe, error_text, is_report, one_line, own_tool};
use bunshn_protocol::{
    Approval, Event, PlanEntry, PlanStatus, Project, Role, Thread, ThreadId, Timeline, TurnInfo,
    Workspace,
};

use crate::model::{DiagramKind, blocks, diagram};
use crate::now_ms;

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    User(String),
    Assistant(String),
    /// A closed Mermaid or SVG fence of a finished reply; `State::diagrams` has the image.
    Diagram {
        kind: DiagramKind,
        src: String,
    },
    /// A server note.
    Note(String),
    Step(Step),
    /// A sub-thread, where it was started.
    Kid(ThreadId),
}

/// Something the agent did with a tool.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub call_id: String,
    name: String,
    summary: String,
    /// "Ran", and "Running" while it runs.
    verbs: [&'static str; 2],
    pub target: String,
    /// The name of the icon for its kind, as the desktop has it.
    pub icon: &'static str,
    /// `None` while running.
    pub ok: Option<bool>,
    /// A sub-thread's card or the plan shows what it does.
    pub on_card: bool,
}

impl Step {
    fn new(call_id: &str, name: &str, summary: &str, input: &str, at: &Place) -> Self {
        let d = describe(name, summary, input, at.root(), &|id| at.label(id));
        Step {
            call_id: call_id.to_owned(),
            name: name.to_owned(),
            summary: summary.to_owned(),
            verbs: [d.verb, d.verb_run],
            target: d.target,
            icon: d.icon,
            ok: None,
            on_card: match own_tool(name) {
                // About to be a card.
                Some("spawn_thread") => true,
                Some("wait_thread") => at.names_kid(input),
                _ => name.eq_ignore_ascii_case("todowrite"),
            },
        }
    }

    fn finish(&mut self, ok: bool, output: &str, at: &Place) {
        self.ok = Some(ok);
        // Starting a sub-thread returns its id.
        let started = own_tool(&self.name) == Some("spawn_thread");
        self.on_card &= ok && (!started || at.names_kid(output));
    }

    pub fn verb(&self) -> &'static str {
        self.verbs[usize::from(self.ok.is_none())]
    }

    fn words(&self) -> String {
        format!("{} {}", self.verb(), self.target)
    }
}

/// A thread among the others.
pub struct Place<'a> {
    pub id: &'a ThreadId,
    pub projects: &'a [Project],
    pub threads: &'a [Thread],
}

impl<'a> Place<'a> {
    fn thread(&self, id: &str) -> Option<&'a Thread> {
        self.threads.iter().find(|t| t.id.0 == id)
    }

    /// Its sub-threads, oldest first.
    pub fn kids(&self) -> Vec<&'a Thread> {
        let its = |t: &&Thread| t.parent_id.as_ref() == Some(self.id);
        let mut kids: Vec<_> = self.threads.iter().filter(its).collect();
        kids.sort_by_key(|t| t.created_at);
        kids
    }

    fn names_kid(&self, text: &str) -> bool {
        self.kids().iter().any(|k| text.contains(&k.id.0))
    }

    /// The folder its agent works in: its own, else the project's.
    pub fn root(&self) -> &'a str {
        let Some(t) = self.thread(&self.id.0) else {
            return "";
        };
        match &t.workspace {
            Workspace::Worktree { path, .. } | Workspace::Folder { path } => path,
            Workspace::Main => {
                let project = self.projects.iter().find(|p| p.id == t.project_id);
                project.map_or("", |p| &p.path)
            }
        }
    }

    /// What another thread is called: its title, or the start of its id when it is not known.
    pub fn label(&self, id: &str) -> String {
        match self.thread(id) {
            Some(t) => format!("\u{201c}{}\u{201d}", t.title),
            None => id.chars().take(8).collect(),
        }
    }
}

#[derive(Default)]
pub struct Log {
    pub rows: Vec<Row>,
    /// The first message of `rows`, when the server has earlier ones.
    pub earlier: Option<i64>,
    /// How many `rows` came in front of those the chat opened with.
    pub prepended: i64,
    /// How many messages of the user are before `rows`.
    users_before: usize,
    /// For each turn, the oldest first, whether it was rewound.
    rewound: Vec<bool>,
    /// Assistant text still streaming: provider message id and the text so far.
    pub live: Option<(String, String)>,
    /// What the agent waits for, the newest last.
    pub asks: Vec<Approval>,
    /// The tasks the agent tracks.
    plan: Vec<PlanEntry>,
    /// Why the last turn did not end well.
    pub failed: Option<String>,
    /// The last reply in one line.
    reply: String,
    /// When the user last wrote, Unix milliseconds; 0 if that is not known.
    pub since: i64,
}

impl Log {
    /// A thread that starts with this message.
    pub fn starting(text: String) -> Self {
        Log {
            rows: vec![Row::User(text)],
            since: now_ms(),
            ..Default::default()
        }
    }

    /// The newest page of the thread. `more`: the server has earlier messages, `users_before` of
    /// them the user's.
    pub fn load(&mut self, t: Timeline, more: bool, users_before: u32, at: &Place) {
        let last = |role| t.messages.iter().rev().find(|m| m.role == role);
        *self = Log {
            rows: rows(&t, &at.kids(), at),
            earlier: first(&t, more),
            since: last(Role::User).map_or(0, |m| m.created_at),
            reply: last(Role::Assistant).map_or(String::new(), |m| one_line(&m.text)),
            asks: t.approvals,
            plan: t.plan.unwrap_or_default(),
            users_before: users_before as usize,
            failed: self.failed.take(),
            rewound: std::mem::take(&mut self.rewound),
            ..Default::default()
        };
    }

    /// The page before the first message.
    pub fn prepend(&mut self, t: &Timeline, more: bool, users_before: u32, at: &Place) {
        // Sub-threads older than that message are at the top until their place is there.
        let old = self.rows.iter().take_while(|r| matches!(r, Row::Kid(_)));
        let old: Vec<Row> = self.rows.drain(..old.count()).collect();
        let mut kids = at.kids();
        kids.retain(|k| old.contains(&Row::Kid(k.id.clone())));
        let rows = rows(t, &kids, at);
        self.prepended += rows.len() as i64 - old.len() as i64;
        self.rows.splice(0..0, rows);
        self.earlier = first(t, more);
        self.users_before = users_before as usize;
    }

    /// What a page does not say of the turns: how the last one ended, and which were rewound.
    pub fn turns(&mut self, turns: &[TurnInfo]) {
        self.rewound = turns.iter().map(|t| t.reverted).collect();
        if turns.last().is_none_or(|t| t.ok != Some(false)) {
            self.failed = None;
        } else if self.failed.is_none() {
            self.failed = Some(UNFINISHED.to_owned());
        }
    }

    /// Something happened in this thread.
    pub fn apply(&mut self, e: Event, at: &Place) {
        match e {
            Event::MessageAppended {
                role,
                text,
                message_id,
                ..
            } => {
                if self.live.as_ref().map(|(id, _)| id) == message_id.as_ref() {
                    self.live = None;
                }
                match role {
                    Role::User => self.since = now_ms(),
                    Role::Assistant => self.reply = one_line(&text),
                    Role::System => {}
                }
                self.rows.extend(message(role, text, at));
            }
            Event::ToolCallStarted {
                call_id,
                name,
                input_summary,
                input_json,
                ..
            } => self.rows.push(Row::Step(Step::new(
                &call_id,
                &name,
                &input_summary,
                &input_json,
                at,
            ))),
            Event::ToolCallFinished {
                call_id,
                ok,
                output_excerpt,
                ..
            } => {
                let its = |r: &&mut Row| matches!(r, Row::Step(s) if s.call_id == call_id);
                if let Some(Row::Step(s)) = self.rows.iter_mut().rev().find(its) {
                    s.finish(ok, &output_excerpt, at);
                }
            }
            Event::ApprovalRequested {
                thread_id,
                approval_id,
                tool_name,
                input_summary,
                input_json,
                call_id,
            } => self.asks.push(Approval {
                approval_id,
                thread_id,
                call_id,
                tool_name,
                input_summary,
                input_json,
                questions: Vec::new(),
            }),
            Event::QuestionAsked {
                approval_id,
                questions,
                ..
            } => {
                let mut asks = self.asks.iter_mut();
                if let Some(a) = asks.find(|a| a.approval_id == approval_id) {
                    a.questions = questions;
                }
            }
            Event::ApprovalResolved { approval_id, .. } => {
                self.asks.retain(|a| a.approval_id != approval_id);
            }
            Event::PlanUpdated { entries, .. } => self.plan = entries,
            Event::TurnStarted { .. } => self.failed = None,
            Event::TurnCompleted { ok, error, .. } => {
                self.live = None;
                self.failed = (!ok).then(|| error.unwrap_or_else(|| UNFINISHED.to_owned()));
            }
            _ => {}
        }
    }

    /// For each of `rows`, whether its turn was rewound: what it did to the files is undone. The
    /// n-th message of the user began the n-th turn.
    pub fn undone(&self) -> Vec<bool> {
        let mut turn = self.users_before;
        let one = |r: &Row| {
            turn += usize::from(matches!(r, Row::User(_)));
            let its = turn.checked_sub(1).and_then(|n| self.rewound.get(n));
            its == Some(&true)
        };
        self.rows.iter().map(one).collect()
    }

    /// More of a streaming reply.
    pub fn stream(&mut self, message_id: String, text: &str) {
        match &mut self.live {
            Some((id, so_far)) if *id == message_id => so_far.push_str(text),
            _ => self.live = Some((message_id, text.to_owned())),
        }
    }

    /// The streaming reply as rows, drawn after `rows`.
    pub fn live_rows(&self) -> Vec<String> {
        self.live
            .as_ref()
            .map_or(Vec::new(), |(_, text)| blocks(text))
    }

    /// Subagents still running, each by what it was asked to do.
    pub fn subagents(&self) -> Vec<String> {
        let its =
            |s: &&Step| s.ok.is_none() && ["task", "agent"].contains(&&*s.name.to_lowercase());
        let steps = self.rows.iter().filter_map(step).filter(its);
        steps.map(|s| s.summary.clone()).collect()
    }

    /// The plan while some of it is left; a finished plan is not shown.
    pub fn open_plan(&self) -> &[PlanEntry] {
        if self.plan.iter().all(|e| e.status == PlanStatus::Completed) {
            &[]
        } else {
            &self.plan
        }
    }

    /// Where the thread stands, in one line. While it works: the step it is on, else the latest
    /// step or message of its turn. Otherwise why its turn failed, else its last reply.
    pub fn line(&self, working: bool) -> String {
        if !working {
            return match &self.failed {
                Some(e) => one_line(&error_text(e)),
                None => self.reply.clone(),
            };
        }
        // This turn only: a step that an earlier, stopped turn left open is not running.
        let turn = self.rows.iter().rposition(|r| matches!(r, Row::User(_)));
        let turn = self.rows[turn.unwrap_or(0)..].iter().rev();
        let running = turn.clone().filter_map(step).find(|s| s.ok.is_none());
        let latest = turn.clone().find_map(|r| match r {
            Row::Step(s) => Some(s.words()),
            Row::Assistant(_) | Row::Diagram { .. } => Some(self.reply.clone()),
            Row::User(text) => Some(one_line(text)),
            Row::Note(_) | Row::Kid(_) => None,
        });
        running.map(Step::words).or(latest).unwrap_or_default()
    }
}

fn step(row: &Row) -> Option<&Step> {
    match row {
        Row::Step(s) => Some(s),
        _ => None,
    }
}

/// The thread whose chat an event is part of.
pub fn of(e: &Event) -> Option<&ThreadId> {
    match e {
        Event::MessageAppended { thread_id, .. }
        | Event::ToolCallStarted { thread_id, .. }
        | Event::ToolCallFinished { thread_id, .. }
        | Event::ApprovalRequested { thread_id, .. }
        | Event::QuestionAsked { thread_id, .. }
        | Event::ApprovalResolved { thread_id, .. }
        | Event::PlanUpdated { thread_id, .. }
        | Event::TurnStarted { thread_id, .. }
        | Event::TurnCompleted { thread_id, .. } => Some(thread_id),
        _ => None,
    }
}

/// Messages in order, each followed by the steps taken after it, and each of `kids` (oldest
/// first) before the first of them that is newer.
fn rows(t: &Timeline, kids: &[&Thread], at: &Place) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut kids = kids.iter().peekable();
    let mut add = |time: i64, new: Vec<Row>| {
        while let Some(k) = kids.next_if(|k| k.created_at < time) {
            rows.push(Row::Kid(k.id.clone()));
        }
        rows.extend(new);
    };
    let steps = |after: i64, add: &mut dyn FnMut(i64, Vec<Row>)| {
        for c in t.tool_calls.iter().filter(|c| c.after_message_id == after) {
            let mut s = Step::new(&c.call_id, &c.name, &c.input_summary, &c.input_json, at);
            if let Some(ok) = c.ok {
                s.finish(ok, c.output_excerpt.as_deref().unwrap_or_default(), at);
            }
            add(c.started_at, vec![Row::Step(s)]);
        }
    };
    steps(0, &mut add);
    for m in &t.messages {
        add(m.created_at, message(m.role, m.text.clone(), at));
        steps(m.id, &mut add);
    }
    add(i64::MAX, Vec::new());
    rows
}

/// Where the page before `t` ends, if there is one.
fn first(t: &Timeline, more: bool) -> Option<i64> {
    t.messages.first().map(|m| m.id).filter(|_| more)
}

fn message(role: Role, text: String, at: &Place) -> Vec<Row> {
    match role {
        Role::User => vec![Row::User(text)],
        Role::Assistant => {
            let row = |b: String| match diagram(&b) {
                Some((kind, src)) => Row::Diagram {
                    kind,
                    src: src.to_owned(),
                },
                None => Row::Assistant(b),
            };
            blocks(&text).into_iter().map(row).collect()
        }
        // Its card says it.
        Role::System if at.kids().iter().any(|k| is_report(&text, &k.title)) => Vec::new(),
        Role::System => vec![Row::Note(text)],
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::model::tests::{msg, project, thread, tid};
    use bunshn_protocol::{ApprovalId, ToolCall, TurnId};

    /// The chat of thread "t", whose sub-threads are "early" (made at 5) and "late" (at 25).
    struct Chat {
        log: Log,
        threads: Vec<Thread>,
        projects: Vec<Project>,
    }

    impl Chat {
        fn new() -> Self {
            let kid = |id: &str, created_at| Thread {
                parent_id: Some(tid("t")),
                created_at,
                ..thread(id, "p", 0)
            };
            Chat {
                log: Log::default(),
                threads: vec![kid("late", 25), kid("early", 5), thread("t", "p", 0)],
                projects: vec![project("p", "shop")],
            }
        }

        fn with(&mut self, f: impl FnOnce(&mut Log, &Place)) -> &mut Self {
            let at = Place {
                id: &tid("t"),
                projects: &self.projects,
                threads: &self.threads,
            };
            f(&mut self.log, &at);
            self
        }

        fn hear(&mut self, events: Vec<Event>) -> &mut Self {
            self.with(|log, at| events.into_iter().for_each(|e| log.apply(e, at)))
        }

        /// Its rows, one word or sentence for each.
        fn shows(&self) -> Vec<String> {
            let words = |r: &Row| match r {
                Row::User(t) | Row::Assistant(t) => t.clone(),
                Row::Diagram { .. } => "diagram".to_owned(),
                Row::Note(t) => format!("note: {t}"),
                Row::Step(s) if s.on_card => format!("({})", s.words()),
                Row::Step(s) => s.words(),
                Row::Kid(id) => format!("[{}]", id.0),
            };
            self.log.rows.iter().map(words).collect()
        }
    }

    pub fn say(role: Role, text: &str) -> Event {
        Event::MessageAppended {
            thread_id: tid("t"),
            role,
            text: text.into(),
            message_id: None,
        }
    }

    pub fn start(call: &str, name: &str, input: &str) -> Event {
        Event::ToolCallStarted {
            thread_id: tid("t"),
            call_id: call.into(),
            name: name.into(),
            input_summary: call.into(),
            input_json: input.into(),
        }
    }

    fn finish(call: &str, ok: bool, output: &str) -> Event {
        Event::ToolCallFinished {
            thread_id: tid("t"),
            call_id: call.into(),
            ok,
            output_excerpt: output.into(),
        }
    }

    fn end(error: Option<&str>) -> Event {
        Event::TurnCompleted {
            thread_id: tid("t"),
            turn_id: TurnId("x".into()),
            ok: error.is_none(),
            error: error.map(Into::into),
            usage: None,
        }
    }

    pub fn turn(ok: Option<bool>, reverted: bool) -> TurnInfo {
        TurnInfo {
            turn_id: TurnId("x".into()),
            thread_id: tid("t"),
            started_at: 0,
            finished_at: None,
            ok,
            has_checkpoint: false,
            reverted,
            files_changed: 0,
            additions: 0,
            deletions: 0,
            usage: None,
        }
    }

    fn call(id: &str, after: i64) -> ToolCall {
        ToolCall {
            thread_id: tid("t"),
            call_id: id.into(),
            name: "Bash".into(),
            input_summary: id.into(),
            input_json: String::new(),
            ok: Some(true),
            output_excerpt: None,
            after_message_id: after,
            started_at: after * 10 + 1,
            finished_at: None,
        }
    }

    /// Messages with these ids, each sent at ten times its id.
    fn page(ids: std::ops::Range<i64>) -> Timeline {
        let at = |id| Message {
            created_at: id * 10,
            ..msg(id, Role::User, &id.to_string())
        };
        Timeline {
            messages: ids.map(at).collect(),
            ..Default::default()
        }
    }

    use bunshn_protocol::Message;

    #[test]
    fn a_sub_thread_shows_where_it_was_started() {
        let mut chat = Chat::new();
        let newest = Timeline {
            tool_calls: vec![call("a", 2), call("b", 3)],
            ..page(2..4)
        };
        chat.with(|log, at| log.load(newest, true, 2, at));
        // "early" is from before this page, so it waits at the top.
        let shown = ["[early]", "2", "Ran a", "[late]", "3", "Ran b"];
        assert_eq!(chat.shows(), shown);
        assert_eq!((chat.log.earlier, chat.log.since), (Some(2), 30));
        chat.with(|log, at| log.prepend(&page(0..2), false, 0, at));
        let shown = ["0", "[early]", "1", "2", "Ran a", "[late]", "3", "Ran b"];
        assert_eq!(chat.shows(), shown);
        // Two rows came in front of "2", which was the second.
        assert_eq!((chat.log.earlier, chat.log.prepended), (None, 2));
    }

    #[test]
    fn all_of_a_rewound_turn_is_marked() {
        let mut chat = Chat::new();
        let newest = Timeline {
            tool_calls: vec![call("a", 2), call("b", 3)],
            ..page(2..4)
        };
        // It may be known before the page is there.
        let turns = [false, false, true, true].map(|r| turn(Some(true), r));
        chat.log.turns(&turns[..3]);
        chat.with(|log, at| log.load(newest, true, 2, at));
        let undone = |chat: &Chat| {
            let rows = chat.shows().into_iter().zip(chat.log.undone());
            let its: Vec<_> = rows.filter(|(_, u)| *u).map(|(row, _)| row).collect();
            its.join(", ")
        };
        assert_eq!(undone(&chat), "2, Ran a, [late]");
        chat.log.turns(&turns);
        assert_eq!(undone(&chat), "2, Ran a, [late], 3, Ran b");
        // What comes in front or after it is not.
        chat.with(|log, at| log.prepend(&page(0..2), false, 0, at));
        chat.hear(vec![say(Role::User, "Again"), start("c", "Bash", "")]);
        assert_eq!(undone(&chat), "2, Ran a, [late], 3, Ran b");
    }

    #[test]
    fn what_a_card_shows_is_not_said_twice() {
        let mut chat = Chat::new();
        let wait = r#"{"thread_id":"late"}"#;
        chat.hear(vec![
            start("one", "mcp__bunshn__spawn_thread", r#"{"title":"late"}"#),
            finish("one", true, r#"{"thread_id":"late"}"#),
            start("two", "mcp__bunshn__wait_thread", wait),
            say(Role::System, "\u{201c}late\u{201d} finished:\n\nIt works."),
            start("three", "TodoWrite", "{}"),
        ]);
        let hidden = [
            "(Started sub-thread late)",
            "(Waiting on \u{201c}late\u{201d})",
            "(Updating the plan)",
        ];
        assert_eq!(chat.shows(), hidden);
        // What went wrong shows, and what has no card.
        chat.log.rows.clear();
        chat.hear(vec![
            start("one", "mcp__bunshn__spawn_thread", r#"{"title":"new"}"#),
            finish("one", false, "too many threads"),
            start("two", "mcp__bunshn__wait_thread", r#"{"thread_id":"far"}"#),
            say(Role::System, "\u{201c}far\u{201d} finished."),
        ]);
        let shown = [
            "Started sub-thread new",
            "Waiting on far",
            "note: \u{201c}far\u{201d} finished.",
        ];
        assert_eq!(chat.shows(), shown);
    }

    #[test]
    fn the_line_of_a_card_follows_the_turn() {
        let mut chat = Chat::new();
        let mut after = |events: Vec<Event>, working| chat.hear(events).log.line(working);
        assert_eq!(after(vec![say(Role::User, "Do it")], true), "Do it");
        // Two steps at once: the one still running counts, not the latest.
        let two = vec![
            start("a", "Bash", ""),
            start("b", "Bash", ""),
            finish("b", true, ""),
        ];
        assert_eq!(after(two, true), "Running a");
        assert_eq!(after(vec![finish("a", true, "")], true), "Ran b");
        let reply = "All **three** pass.\n\n```\nok\n```\n\nShall I push?";
        assert_eq!(
            after(vec![say(Role::Assistant, reply)], true),
            "Shall I push?"
        );
        assert_eq!(after(vec![end(None)], false), "Shall I push?");
        // A turn that broke off in a step says so, and that step does not count later.
        let broken = vec![
            say(Role::User, "More"),
            start("c", "Bash", ""),
            end(Some("no credit")),
        ];
        assert_eq!(after(broken, false), "Turn failed: no credit");
        assert_eq!(after(vec![say(Role::User, "Again")], true), "Again");
    }

    #[test]
    fn how_the_last_turn_ended_is_known_after_a_restart() {
        let [broke, went_well] = [false, true].map(|ok| turn(Some(ok), false));
        let mut chat = Chat::new();
        let mut line = |turns: &[TurnInfo]| {
            chat.with(|log, at| {
                log.load(page(1..2), false, 0, at);
                log.turns(turns);
            });
            chat.log.line(false)
        };
        assert_eq!(line(std::slice::from_ref(&broke)), "Did not finish");
        assert_eq!(line(&[broke.clone(), went_well]), "");
        assert_eq!(line(&[]), "");
        // The reason stays when it is known.
        chat.hear(vec![end(Some("no credit"))]);
        chat.with(|log, at| log.load(page(1..2), false, 0, at));
        chat.log.turns(&[broke]);
        assert_eq!(chat.log.line(false), "Turn failed: no credit");
    }

    #[test]
    fn events_go_on_where_the_page_ends() {
        let mut chat = Chat::new();
        chat.threads.retain(|t| t.id == tid("t"));
        let ask = Approval {
            approval_id: ApprovalId("ap".into()),
            thread_id: tid("t"),
            call_id: None,
            tool_name: "Write".into(),
            input_summary: "f.txt".into(),
            input_json: String::new(),
            questions: vec![],
        };
        let newest = Timeline {
            tool_calls: vec![call("b", 1), call("a", 0)],
            approvals: vec![ask],
            ..page(1..3)
        };
        chat.with(|log, at| log.load(newest, false, 0, at));
        assert_eq!(chat.shows(), ["Ran a", "1", "Ran b", "2"]);
        assert_eq!(chat.log.asks.len(), 1);
        chat.hear(vec![Event::ApprovalResolved {
            approval_id: ApprovalId("ap".into()),
            decision: bunshn_protocol::ApprovalDecision::AllowOnce,
            thread_id: tid("t"),
        }]);
        assert!(chat.log.asks.is_empty());

        // Streaming text shows as one extra row until its message lands.
        for part in ["Hel", "lo"] {
            chat.log.stream("m1".into(), part);
        }
        assert_eq!(chat.log.live_rows(), ["Hello"]);
        chat.hear(vec![Event::MessageAppended {
            thread_id: tid("t"),
            role: Role::Assistant,
            text: "Hello".into(),
            message_id: Some("m1".into()),
        }]);
        assert!(chat.log.live.is_none());
        chat.hear(vec![start("c", "Bash", ""), finish("c", false, "")]);
        assert_eq!(chat.shows()[4..], ["Hello", "Ran c"]);
    }

    #[test]
    fn subagents_and_the_plan_are_tracked_while_running() {
        let mut chat = Chat::new();
        chat.hear(vec![
            start("a job", "Task", ""),
            start("b job", "Bash", ""),
            start("c job", "agent", ""),
        ]);
        assert_eq!(chat.log.subagents(), ["a job", "c job"]);
        chat.hear(vec![finish("a job", true, "")]);
        assert_eq!(chat.log.subagents(), ["c job"]);

        let mut plan = |entries: &[PlanStatus]| {
            let entry = |status: &PlanStatus| PlanEntry {
                content: "x".into(),
                status: *status,
            };
            let entries = entries.iter().map(entry).collect();
            let thread_id = tid("t");
            chat.hear(vec![Event::PlanUpdated { thread_id, entries }]);
            chat.log.open_plan().len()
        };
        assert_eq!(plan(&[PlanStatus::Completed, PlanStatus::InProgress]), 2);
        assert_eq!(plan(&[PlanStatus::Completed]), 0);
    }
}
