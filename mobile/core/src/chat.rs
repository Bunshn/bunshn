//! What the chat screen draws.

use bunshn_client::words::{Permit, Text, TextKind, error_text, fmt_secs, permit, shorten};
use bunshn_protocol::{Approval, MessageTo, PlanStatus, QueuedPrompt, Secret, ThreadId, Workspace};

use crate::log::{Log, Place, Row};
use crate::model::{self, State};
use crate::setup::{Runs, Setup};
use crate::{Hold, Inner, Status, key, now_ms};

/// One item of the open thread.
#[derive(uniffi::Enum, Debug, Clone, PartialEq)]
pub enum Item {
    User {
        text: String,
    },
    /// Markdown, and what it points to: `Core::image` loads an image that is not a web
    /// address, `Core::file` a file.
    Assistant {
        text: String,
        images: Vec<String>,
        files: Vec<String>,
    },
    /// An HTML page the agent wrote.
    Html {
        src: String,
    },
    /// A Mermaid or SVG drawing; `Core::picture(src)` has its image.
    Diagram {
        src: String,
    },
    Note {
        text: String,
    },
    /// "Ran", "cargo test".
    Step {
        verb: String,
        target: String,
        failed: bool,
    },
    SubThread {
        card: Card,
    },
    Asks {
        ask: Ask,
    },
    /// The last turn did not end well.
    Failed {
        why: String,
    },
}

/// A sub-thread, where it was started. `Core::open` opens its chat.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Card {
    pub thread_id: String,
    pub title: String,
    pub status: Status,
    /// Its last turn did not end well.
    pub failed: bool,
    /// What it does or last said, "" if nothing yet.
    pub line: String,
    pub ask: Option<Ask>,
}

/// What an agent asks before it goes on: a permission (`Core::answer`), or the answers to its
/// questions (`Core::reply`).
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Ask {
    pub id: String,
    /// "" where `questions` say it.
    pub title: String,
    /// All that the permission allows: the user says yes to every line.
    /// shortcut: read again with each change of the chat, about 50 ms for the longest one (1 MB); a
    /// call of its own once such long ones are common.
    pub lines: Vec<AskLine>,
    /// The names of the keys that the user enters with a yes (`Core::allow_with_keys`).
    pub keys: Vec<String>,
    pub questions: Vec<Question>,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct AskLine {
    pub text: String,
    pub kind: LineKind,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum LineKind {
    /// Says what the lines below it are: a file, an argument, the folder of a command.
    Name,
    Prose,
    Code,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Question {
    pub text: String,
    /// Empty: it wants free text.
    pub options: Vec<Choice>,
    /// More than one may be picked.
    pub multi: bool,
    /// An answer of one's own is allowed.
    pub other: bool,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Choice {
    pub label: String,
    pub about: String,
}

/// `key` stays with its item while others come in before and after it, so that they do not move
/// what is being read.
/// shortcut: a new connection numbers the items afresh, so what came in meanwhile moves the page;
/// use message ids once `MessageAppended` has them.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Shown {
    pub key: String,
    pub item: Item,
    /// Its turn was rewound: what it did to the files is undone.
    pub undone: bool,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Chat {
    /// Tells chats apart, also those of threads that are still to be made.
    pub key: String,
    /// "" until the first message has made the thread.
    pub thread_id: String,
    /// "" for a new thread that is not under another one.
    pub title: String,
    /// What it will start with, while that can be changed.
    pub setup: Option<Setup>,
    /// What it runs on, once it is made.
    pub runs: Option<Runs>,
    /// The project it is in, and the branch it works on; no branch while it is still to be made.
    pub project: String,
    pub branch: String,
    pub status: Status,
    /// Goes up when the message box gets a text that was not typed in it: read `Core::text`.
    pub refilled: u32,
    /// The first message here, when the server has earlier ones: `Core::earlier` gets them.
    pub first: Option<i64>,
    /// Oldest first, the reply still streaming included.
    pub items: Vec<Shown>,
    /// The last request that failed, "" if none.
    pub error: String,
    /// What was said, in any chat, waits for this.
    pub hold: Option<Hold>,
    /// Subagents still running, each by what it was asked to do.
    pub agents: Vec<String>,
    /// The agent's plan while some of it is left.
    pub tasks: Vec<Task>,
    /// Messages that wait for the end of the turn, oldest first.
    pub queued: Vec<Queued>,
}

/// A message that waits. `Core::unqueue` takes it back.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Queued {
    pub id: i64,
    pub text: String,
}

/// One task of the agent's plan.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Task {
    pub text: String,
    pub state: TaskState,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum TaskState {
    Pending,
    Active,
    Done,
}

impl Inner {
    /// The open chat. Without `show_work`, steps and what the agent wrote before the last one of a
    /// turn are left out: each turn is the prompt and its answer.
    pub fn chat(&self, show_work: bool) -> Option<Chat> {
        let to = self.state.open.as_ref()?;
        let t = self.state.open_thread();
        if t.is_none() && matches!(to, MessageTo::Thread(_)) {
            return None;
        }
        let nothing = Log::default();
        let log = self.state.log().unwrap_or(&nothing);
        let starting = self.starting(to);
        let status = match (t, starting) {
            (Some(t), _) => t.status.into(),
            (None, Some(_)) => Status::Working,
            (None, None) => Status::Idle,
        };
        let mut items = Vec::new();
        let mut number = -log.prepended;
        let mut add = |item: Option<Item>, undone: bool| {
            if let Some(item) = item {
                let key = match &item {
                    Item::SubThread { card } => format!("thread {}", card.thread_id),
                    Item::Asks { ask } => format!("ask {}", ask.id),
                    _ => number.to_string(),
                };
                items.push(Shown { key, item, undone });
            }
            number += 1;
        };
        let marks = model::work(&log.rows).into_iter().zip(log.undone());
        for (row, (work, undone)) in log.rows.iter().zip(marks) {
            let item = if work && !show_work {
                None
            } else {
                self.state.item(row, log)
            };
            add(item, undone);
        }
        let mut last = |item| add(Some(item), false);
        if let Some(u) = starting {
            let text = u.text.clone();
            last(Item::User { text });
        }
        for text in log.live_rows() {
            last(Item::Assistant {
                text,
                images: Vec::new(),
                files: Vec::new(),
            });
        }
        if let Some(e) = &log.failed {
            let why = error_text(e);
            last(Item::Failed { why });
        }
        for a in &log.asks {
            let ask = Ask::new(a, &self.state.place(&a.thread_id));
            last(Item::Asks { ask });
        }
        let project = self.state.project_of(to);
        let mut projects = self.state.projects.iter();
        let project = projects.find(|p| Some(&p.id) == project);
        let branch = t.and_then(|t| match &t.workspace {
            Workspace::Worktree { branch, .. } => t.branch.as_ref().or(Some(branch)),
            Workspace::Main | Workspace::Folder { .. } => t.branch.as_ref(),
        });
        let waits = |p: &&QueuedPrompt| t.is_some_and(|t| t.id == p.thread_id);
        let queued = |p: &QueuedPrompt| Queued {
            id: p.id,
            text: p.text.clone(),
        };
        let task = |e: &bunshn_protocol::PlanEntry| Task {
            text: e.content.clone(),
            state: match e.status {
                PlanStatus::Pending => TaskState::Pending,
                PlanStatus::InProgress => TaskState::Active,
                PlanStatus::Completed => TaskState::Done,
            },
        };
        Some(Chat {
            key: key(to),
            thread_id: t.map_or(String::new(), |t| t.id.0.clone()),
            title: self.state.title(to),
            setup: match starting {
                Some(_) => None,
                None => self.state.shown_setup(),
            },
            runs: self.state.runs(),
            project: project.map_or(String::new(), |p| p.name.clone()),
            branch: branch.cloned().unwrap_or_default(),
            status,
            refilled: self.state.refilled,
            first: log.earlier,
            items,
            error: self.error.clone(),
            hold: self.hold.clone(),
            // A turn cut short leaves its calls unfinished: no subagent outlives the turn.
            agents: if status == Status::Idle {
                Vec::new()
            } else {
                log.subagents()
            },
            tasks: log.open_plan().iter().map(task).collect(),
            queued: self.state.queued.iter().filter(waits).map(queued).collect(),
        })
    }

    /// How long the open thread has worked on the last message, "" when it does not work.
    pub fn working(&self) -> String {
        let status = self.state.open_thread().map(|t| t.status.into());
        match self.state.log().map_or(0, |log| log.since) {
            _ if status != Some(Status::Working) => String::new(),
            0 => "Working".to_owned(),
            since => format!("Working for {}", fmt_secs((now_ms() - since).max(0) / 1000)),
        }
    }
}

impl State {
    /// A row of the open chat, unless something else on screen shows it.
    fn item(&self, row: &Row, log: &Log) -> Option<Item> {
        Some(match row {
            Row::User(text) => Item::User { text: text.clone() },
            Row::Assistant(text) => match model::html(text) {
                Some(src) => Item::Html {
                    src: src.to_owned(),
                },
                None => {
                    let r = model::refs(text);
                    Item::Assistant {
                        text: r.text,
                        images: r.images,
                        files: r.files,
                    }
                }
            },
            Row::Diagram { src, .. } => Item::Diagram { src: src.clone() },
            Row::Note(text) => Item::Note { text: text.clone() },
            Row::Step(s) => {
                let asked = |a: &Approval| a.call_id.as_ref() == Some(&s.call_id);
                if s.on_card || log.asks.iter().any(asked) {
                    return None;
                }
                Item::Step {
                    verb: s.verb().to_owned(),
                    target: s.target.clone(),
                    failed: s.ok == Some(false),
                }
            }
            Row::Kid(id) => Item::SubThread {
                card: self.card(id)?,
            },
        })
    }

    fn card(&self, id: &ThreadId) -> Option<Card> {
        let t = self.thread(id)?;
        let log = self.logs.get(id);
        let status: Status = t.status.into();
        let ask = log.and_then(|log| log.asks.last());
        let ask = ask.filter(|_| status == Status::NeedsYou);
        Some(Card {
            thread_id: id.0.clone(),
            title: t.title.clone(),
            status,
            failed: status == Status::Idle && log.is_some_and(|log| log.failed.is_some()),
            line: match log {
                Some(log) if status != Status::NeedsYou => log.line(status == Status::Working),
                _ => String::new(),
            },
            ask: ask.map(|a| Ask::new(a, &self.place(id))),
        })
    }
}

impl Ask {
    fn new(a: &Approval, at: &Place) -> Self {
        let label = |id: &str| at.label(id);
        let permit = match a.questions.is_empty() {
            true => permit(&a.tool_name, &a.input_summary, &a.input_json, &label),
            // They say what they ask.
            false => Permit::default(),
        };
        let question = |q: &bunshn_protocol::Question| Question {
            text: q.question.clone(),
            options: q.options.iter().map(choice).collect(),
            multi: q.multi_select,
            other: q.allow_other || q.options.is_empty(),
        };
        Ask {
            id: a.approval_id.0.clone(),
            lines: lines(&permit, at.root()),
            title: permit.title,
            keys: permit.keys,
            questions: a.questions.iter().map(question).collect(),
        }
    }
}

fn choice(o: &bunshn_protocol::QuestionOption) -> Choice {
    Choice {
        label: o.label.clone(),
        about: o.description.clone(),
    }
}

/// The keys typed for a permission, each with its name; those left empty stay out.
pub fn keys(a: &Approval, typed: Vec<String>) -> Vec<(String, Secret)> {
    let names = permit(&a.tool_name, "", &a.input_json, &str::to_owned).keys;
    let typed = typed.iter().map(|t| Secret(t.trim().to_owned()));
    let all = names.into_iter().zip(typed);
    all.filter(|(_, key)| !key.0.is_empty()).collect()
}

/// What a permission allows, line by line. What is short comes first, so that no long text
/// pushes it out of sight.
fn lines(p: &Permit, root: &str) -> Vec<AskLine> {
    /// Characters in a line: a longer one goes on in the next, so that none is slow to draw.
    const MOST: usize = 2000;
    let mut out = Vec::new();
    let mut add = |kind, text: &str| {
        let mut rest = text;
        while let Some((end, _)) = rest.char_indices().nth(MOST) {
            let text = rest[..end].to_owned();
            out.push(AskLine { text, kind });
            rest = &rest[end..];
        }
        let text = rest.to_owned();
        out.push(AskLine { text, kind });
    };
    // A prompt without a title gives its first line as one.
    let same = |t: &Text| t.lines.first().is_some_and(|(_, l)| *l == p.target);
    if !p.target.is_empty() && !p.texts.iter().any(same) {
        add(LineKind::Prose, &p.target);
    }
    for (name, value) in &p.short {
        add(LineKind::Prose, &format!("{name}: {value}"));
    }
    let folder = p.cwd.as_deref().unwrap_or(root);
    if p.glyph == "terminal" && !folder.is_empty() {
        add(LineKind::Name, folder);
    }
    for t in &p.texts {
        let (name, kind) = match t.kind {
            TextKind::Prose => (t.name.clone(), LineKind::Prose),
            TextKind::Code => (t.name.clone(), LineKind::Code),
            TextKind::File => (shorten(&t.name, root), LineKind::Code),
        };
        if !name.is_empty() {
            add(LineKind::Name, &name);
        }
        let marked = t.lines.iter().any(|(mark, _)| *mark != ' ');
        for (mark, line) in &t.lines {
            match marked {
                true => add(kind, &format!("{mark} {line}")),
                false => add(kind, line),
            }
        }
    }
    out
}

/// The answers to an agent's questions: for each what was picked, and the text typed instead of a
/// pick or, where more than one may be picked, added to them.
pub fn answers(a: &Approval, picked: Vec<Vec<String>>, typed: &[String]) -> Vec<Vec<String>> {
    let mut out = picked;
    out.resize(a.questions.len(), Vec::new());
    for ((q, its), text) in a.questions.iter().zip(&mut out).zip(typed) {
        if !text.trim().is_empty() {
            if !q.multi_select {
                its.clear();
            }
            its.push(text.trim().to_owned());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::tests::{project, thread, tid};
    use bunshn_protocol::ApprovalId;
    use serde_json::{Value, json};

    fn ask(tool: &str, summary: &str, input: Value) -> Ask {
        let a = Approval {
            approval_id: ApprovalId("ap".into()),
            thread_id: tid("t"),
            call_id: None,
            tool_name: tool.into(),
            input_summary: summary.into(),
            input_json: input.to_string(),
            questions: vec![],
        };
        let at = Place {
            id: &tid("t"),
            projects: &[project("p", "shop")],
            threads: &[thread("t", "p", 0)],
        };
        Ask::new(&a, &at)
    }

    /// The title and the lines, names in brackets.
    fn said(ask: Ask) -> Vec<String> {
        let line = |l: AskLine| match l.kind {
            LineKind::Name => format!("[{}]", l.text),
            _ => l.text,
        };
        let lines = ask.lines.into_iter().map(line);
        std::iter::once(ask.title).chain(lines).collect()
    }

    #[test]
    fn a_permission_says_all_that_it_allows() {
        // A command as it runs, with its folder and what does not show.
        let command = json!({"command": "cd /shop && make\n\nrm -r /shop-old \u{202e}x"});
        let shown = [
            "Run command?",
            "[/shop]",
            "$ cd /shop && make",
            "  ",
            "  rm -r /shop-old \\u{202e}x",
        ];
        assert_eq!(said(ask("Bash", "cd /shop …", command)), shown);
        let there = json!({"command": "ls", "cwd": "/tmp", "description": "Look"});
        let shown = ["Run command?", "description: Look", "[/tmp]", "$ ls"];
        assert_eq!(said(ask("Bash", "ls", there)), shown);
        let edit = json!({
            "file_path": "/shop/src/a.rs", "old_string": "a", "new_string": "b\n++ c",
        });
        let shown = ["Edit file?", "[src/a.rs]", "- a", "+ b", "+ ++ c"];
        assert_eq!(said(ask("Edit", "/shop/src/a.rs", edit)), shown);
        let spawn = json!({"prompt": "Do it\nnow", "harness": "codex"});
        let shown = [
            "Start a sub-thread?",
            "Harness: codex",
            "[Prompt]",
            "Do it",
            "now",
        ];
        assert_eq!(said(ask("bunshn__spawn_thread", "", spawn)), shown);
        assert_eq!(said(ask("Zoom", "in", Value::Null)), ["Use Zoom?", "in"]);
    }

    #[test]
    fn a_long_permission_is_not_cut() {
        let many = "x\n".repeat(5000);
        let lines = ask("Write", "", json!({"content": many})).lines;
        assert_eq!(lines.len(), 5000);
        // One long line goes on in the next ones.
        let wide = "é".repeat(4000) + "end";
        let lines = ask("Zoom", "", json!({"level": wide})).lines;
        let (name, parts) = lines.split_first().unwrap();
        assert_eq!((&*name.text, parts.len()), ("level", 3));
        let parts: String = parts.iter().map(|l| &*l.text).collect();
        assert_eq!(parts, wide);
    }
}
