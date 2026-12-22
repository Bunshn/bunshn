//! What the app shows, built from the server's snapshot, timeline and events. No UI or network
//! code here, so it is tested on its own.

use std::{cmp::Reverse, collections::HashMap};

use bunshn_client::unsent::Saved;
use bunshn_protocol::{
    ApprovalId, ChildOf, Effort, EphemeralEvent, Event, MAX_SPEAK_CHARS, MessageTo,
    ORCHESTRATOR_PROJECT, PermissionMode, PlanEntry, PlanStatus, Project, ProjectId, Provider,
    Role, Snapshot, Thread, ThreadId, Timeline, Unsent,
};

/// One line of the thread list.
#[derive(Debug, PartialEq)]
pub enum ListRow<'a> {
    /// `None` for the orchestrator's threads, which are in no project.
    Project(Option<&'a Project>),
    /// A new thread, written but not sent.
    Unsent(&'a Unsent),
    Thread(&'a Thread),
}

/// One item of the open thread's timeline.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    User(String),
    Assistant(String),
    /// A closed Mermaid or SVG fence of a finished reply; `State::diagrams` has the image.
    Diagram {
        kind: DiagramKind,
        src: String,
    },
    /// A server note or a failed turn.
    Note(String),
    Tool {
        call_id: String,
        name: String,
        summary: String,
        /// `None` while running.
        ok: Option<bool>,
    },
    Approval {
        id: ApprovalId,
        tool: String,
        summary: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DiagramKind {
    Mermaid,
    /// Already an SVG: an `svg` fence, or an `html` fence that is one `<svg>`.
    Svg,
}

/// A diagram's image, keyed by its source in `State::diagrams`.
#[derive(Debug, Clone, PartialEq)]
pub enum Diagram {
    Pending,
    /// PNG bytes.
    Ready(Vec<u8>),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Conn {
    #[default]
    Connecting,
    Online,
    Offline(String),
}

#[derive(Default)]
pub struct State {
    pub conn: Conn,
    pub projects: Vec<Project>,
    pub threads: Vec<Thread>,
    /// Whose chat is on screen: a thread's, or that of one its first message will make.
    pub open: Option<MessageTo>,
    pub rows: Vec<Row>,
    /// The first message of `rows`, when the server has earlier ones.
    pub earlier: Option<i64>,
    /// How many `rows` came in front of those the chat opened with.
    pub prepended: i64,
    /// Assistant text still streaming: provider message id and the text so far.
    pub live: Option<(String, String)>,
    /// Diagram images for the open thread, by source.
    pub diagrams: HashMap<String, Diagram>,
    /// The open thread's plan: the tasks the agent tracks.
    pub plan: Vec<PlanEntry>,
    /// What is typed for each thread but not sent, and what the server has of it.
    pub unsent: HashMap<MessageTo, Unsent>,
    pub saved: Saved,
    /// Goes up when the open message box gets a text that was not typed in it.
    pub refilled: u32,
}

impl State {
    pub fn thread(&self, id: &ThreadId) -> Option<&Thread> {
        self.threads.iter().find(|t| &t.id == id)
    }

    pub fn open_thread(&self) -> Option<&Thread> {
        match self.open.as_ref()? {
            MessageTo::Thread(id) => self.thread(id),
            _ => None,
        }
    }

    pub fn show(&mut self, to: MessageTo) {
        self.open = Some(to);
        self.rows.clear();
        self.earlier = None;
        self.diagrams.clear();
        self.plan.clear();
        self.live = None;
    }

    pub fn title(&self, to: &MessageTo) -> String {
        match to {
            MessageTo::Thread(id) => return self.thread(id).map_or("", |t| &t.title).to_owned(),
            MessageTo::New(_) => "New thread",
            MessageTo::Child(ChildOf::Spawn(_)) => "New sub-thread",
            MessageTo::Child(ChildOf::Fork(..)) => "New fork",
        }
        .to_owned()
    }

    /// Where a new thread goes and what it starts with, in the desktop's words; "" for one that
    /// exists.
    pub fn about(&self, to: &MessageTo) -> String {
        let place = match to {
            MessageTo::Thread(_) => return String::new(),
            MessageTo::New(id) => self.projects.iter().find(|p| p.id == *id).map(|p| &p.name),
            MessageTo::Child(_) => to.thread().and_then(|t| self.thread(t)).map(|t| &t.title),
        };
        let mut words: Vec<&str> = place.map(String::as_str).into_iter().collect();
        let setup = self.setup(to);
        if let Some(s) = &setup {
            let harness = match s.provider {
                Provider::ClaudeCode => "Claude Code",
                Provider::OpenCode => "OpenCode",
                Provider::Codex => "Codex",
                Provider::Grok => "Grok",
            };
            words.push(s.model.as_deref().unwrap_or(harness));
            words.extend(s.effort.map(|e| match e {
                Effort::Low => "Low",
                Effort::Medium => "Medium",
                Effort::High => "High",
                Effort::XHigh => "Extra high",
                Effort::Max => "Max",
            }));
            words.extend(match s.permission_mode {
                PermissionMode::Default => None,
                PermissionMode::AcceptEdits => Some("Accept edits"),
                PermissionMode::Plan => Some("Plan"),
                PermissionMode::BypassPermissions => Some("Bypass"),
            });
            words.extend(s.worktree.then_some("New worktree"));
        }
        words.join(" · ")
    }

    /// The streaming reply as rows, drawn after `rows`.
    pub fn live_rows(&self) -> Vec<String> {
        self.live
            .as_ref()
            .map_or(Vec::new(), |(_, text)| blocks(text))
    }

    /// Subagents of the open thread still running, each by what it was asked to do.
    pub fn subagents(&self) -> Vec<String> {
        self.rows
            .iter()
            .filter_map(|r| match r {
                Row::Tool {
                    name,
                    summary,
                    ok: None,
                    ..
                } if matches!(name.to_ascii_lowercase().as_str(), "task" | "agent") => {
                    Some(summary.clone())
                }
                _ => None,
            })
            .collect()
    }

    /// The plan while some of it is left; a finished plan is not shown.
    pub fn open_plan(&self) -> &[PlanEntry] {
        if self.plan.iter().all(|e| e.status == PlanStatus::Completed) {
            &[]
        } else {
            &self.plan
        }
    }

    pub fn apply_snapshot(&mut self, s: Snapshot) {
        self.projects = s.projects;
        self.threads = s.threads;
        if let Some(to) = &self.open
            && self.project_of(to).is_none()
        {
            self.open = None;
        }
    }

    /// The project of the thread a message box writes to; `None` when that is gone.
    fn project_of(&self, to: &MessageTo) -> Option<&ProjectId> {
        match to {
            MessageTo::New(id) => self.projects.iter().map(|p| &p.id).find(|p| *p == id),
            _ => Some(&self.thread(to.thread()?)?.project_id),
        }
    }

    /// Projects, the one with the latest activity first, each followed by its unfinished new
    /// threads and its threads, newest first. Archived threads are left out.
    pub fn list(&self) -> Vec<ListRow<'_>> {
        let new = |to: &MessageTo| !matches!(to, MessageTo::Thread(_));
        let written = |u: &&Unsent| new(&u.to) && !u.text.is_empty();
        let mut unsent: Vec<&Unsent> = self.unsent.values().filter(written).collect();
        unsent.sort_by_key(|u| format!("{:?}", u.to));
        let mut groups: Vec<_> = self
            .projects
            .iter()
            .map(Some)
            .chain([None])
            .map(|project| {
                let id = project.map_or(ORCHESTRATOR_PROJECT, |p| &p.id.0);
                let its = |t: &&Thread| t.project_id.0 == id && !t.archived;
                let mut threads: Vec<&Thread> = self.threads.iter().filter(its).collect();
                threads.sort_by_key(|t| Reverse(t.updated_at));
                (project, id, threads)
            })
            .filter(|(_, _, threads)| !threads.is_empty())
            .collect();
        groups.sort_by_key(|(_, _, threads)| Reverse(threads[0].updated_at));
        let mut rows = Vec::new();
        for (project, id, threads) in groups {
            let its = |u: &&&Unsent| self.project_of(&u.to).is_some_and(|p| p.0 == id);
            rows.push(ListRow::Project(project));
            rows.extend(unsent.iter().filter(its).map(|u| ListRow::Unsent(u)));
            rows.extend(threads.into_iter().map(ListRow::Thread));
        }
        rows
    }

    /// The newest page of the open thread. `more`: the server has earlier messages.
    pub fn set_timeline(&mut self, t: Timeline, more: bool) {
        self.live = None;
        self.rows = rows(&t);
        self.prepended = 0;
        self.earlier = first(&t, more);
        self.plan = t.plan.unwrap_or_default();
    }

    /// The page before the first message.
    pub fn prepend(&mut self, t: Timeline, more: bool) {
        let rows = rows(&t);
        self.prepended += rows.len() as i64;
        self.rows.splice(0..0, rows);
        self.earlier = first(&t, more);
    }

    /// Something is gone for good: drop what is typed for it, and close its chat.
    fn forget(&mut self, gone: impl Fn(&MessageTo) -> bool) {
        self.unsent.retain(|to, _| !gone(to));
        if self.open.as_ref().is_some_and(gone) {
            self.open = None;
        }
    }

    /// Apply a logged event. Thread and project changes always apply; timeline changes only
    /// for the open thread.
    pub fn apply_event(&mut self, e: Event) {
        match e {
            Event::ProjectAdded(p) | Event::ProjectUpdated(p) => {
                match self.projects.iter_mut().find(|x| x.id == p.id) {
                    Some(x) => *x = p,
                    None => self.projects.push(p),
                }
            }
            Event::ProjectRemoved { project_id } => {
                self.projects.retain(|p| p.id != project_id);
                self.forget(|to| *to == MessageTo::New(project_id.clone()));
            }
            Event::ThreadCreated(t) | Event::ThreadUpdated(t) => {
                match self.threads.iter_mut().find(|x| x.id == t.id) {
                    Some(x) => *x = t,
                    None => self.threads.push(t),
                }
            }
            Event::ThreadDeleted { thread_id } => {
                self.threads.retain(|t| t.id != thread_id);
                self.forget(|to| to.thread() == Some(&thread_id));
            }
            Event::MessageAppended {
                thread_id,
                role,
                text,
                message_id,
            } if self.is_open(&thread_id) => {
                if self.live.as_ref().map(|(id, _)| id) == message_id.as_ref() {
                    self.live = None;
                }
                self.rows.extend(message(role, text));
            }
            Event::ToolCallStarted {
                thread_id,
                call_id,
                name,
                input_summary,
                ..
            } if self.is_open(&thread_id) => self.rows.push(Row::Tool {
                call_id,
                name,
                summary: input_summary,
                ok: None,
            }),
            Event::ToolCallFinished {
                thread_id,
                call_id,
                ok,
                ..
            } if self.is_open(&thread_id) => {
                for r in self.rows.iter_mut().rev() {
                    if let Row::Tool {
                        call_id: id,
                        ok: state,
                        ..
                    } = r
                        && *id == call_id
                    {
                        *state = Some(ok);
                        break;
                    }
                }
            }
            Event::ApprovalRequested {
                thread_id,
                approval_id,
                tool_name,
                input_summary,
                ..
            } if self.is_open(&thread_id) => self.rows.push(Row::Approval {
                id: approval_id,
                tool: tool_name,
                summary: input_summary,
            }),
            Event::ApprovalResolved {
                thread_id,
                approval_id,
                ..
            } if self.is_open(&thread_id) => {
                self.rows
                    .retain(|r| !matches!(r, Row::Approval { id, .. } if *id == approval_id));
            }
            Event::PlanUpdated { thread_id, entries } if self.is_open(&thread_id) => {
                self.plan = entries;
            }
            Event::TurnCompleted {
                thread_id, error, ..
            } if self.is_open(&thread_id) => {
                self.live = None;
                if let Some(e) = error {
                    self.rows.push(Row::Note(e));
                }
            }
            _ => {}
        }
    }

    pub fn apply_ephemeral(&mut self, e: EphemeralEvent) {
        if let EphemeralEvent::TextDelta {
            thread_id,
            message_id,
            text,
        } = e
            && self.is_open(&thread_id)
        {
            match &mut self.live {
                Some((id, so_far)) if *id == message_id => so_far.push_str(&text),
                _ => self.live = Some((message_id, text)),
            }
        }
    }

    pub fn is_open(&self, id: &ThreadId) -> bool {
        matches!(&self.open, Some(MessageTo::Thread(open)) if open == id)
    }
}

/// Messages in order, each followed by the tool calls made after it, then the approvals still
/// waiting.
fn rows(t: &Timeline) -> Vec<Row> {
    let tools = |after: i64| {
        let its = t
            .tool_calls
            .iter()
            .filter(move |c| c.after_message_id == after);
        its.map(|c| Row::Tool {
            call_id: c.call_id.clone(),
            name: c.name.clone(),
            summary: c.input_summary.clone(),
            ok: c.ok,
        })
    };
    let mut rows: Vec<Row> = tools(0).collect();
    for m in &t.messages {
        rows.extend(message(m.role, m.text.clone()));
        rows.extend(tools(m.id));
    }
    rows.extend(t.approvals.iter().map(|a| Row::Approval {
        id: a.approval_id.clone(),
        tool: a.tool_name.clone(),
        summary: a.input_summary.clone(),
    }));
    rows
}

/// Where the page before `t` ends, if there is one.
fn first(t: &Timeline, more: bool) -> Option<i64> {
    t.messages.first().map(|m| m.id).filter(|_| more)
}

fn message(role: Role, text: String) -> Vec<Row> {
    match role {
        Role::User => vec![Row::User(text)],
        Role::Assistant => blocks(&text)
            .into_iter()
            .map(|b| match diagram(&b) {
                Some((kind, src)) => Row::Diagram {
                    kind,
                    src: src.to_owned(),
                },
                None => Row::Assistant(b),
            })
            .collect(),
        Role::System => vec![Row::Note(text)],
    }
}

/// A reply as one row per paragraph (split at blank lines outside code fences). The list can
/// only follow its end row by row, so one tall row would hide the newest text.
pub fn blocks(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut block = String::new();
    let mut fenced = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        if !fenced && line.trim().is_empty() {
            if !block.is_empty() {
                out.push(table(&std::mem::take(&mut block)));
            }
            continue;
        }
        if !block.is_empty() {
            block.push('\n');
        }
        block.push_str(line);
    }
    if !block.is_empty() {
        out.push(table(&block));
    }
    out
}

/// A markdown table as a list, one item per row: "**first cell**: header: cell; …". A phone is
/// too narrow for most tables. Other blocks pass through.
fn table(block: &str) -> String {
    let cells = |line: &str| -> Vec<String> {
        line.trim()
            .trim_matches('|')
            .split('|')
            .map(|c| c.trim().to_owned())
            .collect()
    };
    let lines: Vec<&str> = block.lines().collect();
    let is_table = lines.len() >= 2
        && lines.iter().all(|l| l.trim_start().starts_with('|'))
        && cells(lines[1])
            .iter()
            .all(|c| !c.is_empty() && c.chars().all(|ch| matches!(ch, '-' | ':' | ' ')));
    if !is_table {
        return block.to_owned();
    }
    let head = cells(lines[0]);
    lines[2..]
        .iter()
        .map(|line| {
            let row = cells(line);
            let rest: Vec<String> = row
                .iter()
                .zip(&head)
                .skip(1)
                .filter(|(c, _)| !c.is_empty())
                .map(|(c, h)| format!("{h}: {c}"))
                .collect();
            format!(
                "- **{}**: {}",
                row.first().map_or("", |c| c),
                rest.join("; ")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The language and source of a block that is one closed code fence.
fn fence(block: &str) -> Option<(&str, &str)> {
    let (first, rest) = block.strip_prefix("```")?.split_once('\n')?;
    Some((first.trim(), rest.trim_end().strip_suffix("```")?))
}

/// The kind and source of a block that is one closed Mermaid or SVG fence.
pub fn diagram(block: &str) -> Option<(DiagramKind, &str)> {
    let (lang, src) = fence(block)?;
    let one_svg = src.trim().starts_with("<svg") && src.trim().ends_with("</svg>");
    let kind = match lang {
        "mermaid" => DiagramKind::Mermaid,
        "svg" => DiagramKind::Svg,
        "html" if one_svg => DiagramKind::Svg,
        _ => return None,
    };
    Some((kind, src))
}

/// The page of a block that is one closed `html` fence.
pub fn html(block: &str) -> Option<&str> {
    fence(block)
        .filter(|(lang, _)| *lang == "html")
        .map(|(_, src)| src)
}

const IMAGE_EXT: [&str; 7] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg"];

/// What a reply paragraph points to on the server or the web.
#[derive(Debug, Default, PartialEq)]
pub struct Refs {
    /// The paragraph without its markdown images (they are in `images`).
    pub text: String,
    /// Image paths and web addresses.
    pub images: Vec<String>,
    /// Other file paths, without a `:line` suffix.
    pub files: Vec<String>,
}

/// The images and files `block` names: markdown images, and words that look like a path.
// shortcut: a path needs a `/` or `\` and no spaces, so bare names (`README.md`) are missed;
// upgrade by asking the server which words are files.
pub fn refs(block: &str) -> Refs {
    let mut out = Refs::default();
    if block.starts_with("```") {
        out.text = block.to_owned();
        return out;
    }
    let mut rest = block;
    while let Some(i) = rest.find("![") {
        let after = &rest[i..];
        let target = after.find("](").and_then(|open| {
            let close = after[open..].find(')')?;
            Some((&after[open + 2..open + close], open + close + 1))
        });
        out.text.push_str(&rest[..i]);
        match target {
            Some((src, end)) => {
                // A title may follow the address.
                if let Some(src) = src.split_whitespace().next() {
                    out.images.push(src.to_owned());
                }
                rest = &after[end..];
            }
            None => {
                out.text.push_str("![");
                rest = &after[2..];
            }
        }
    }
    out.text.push_str(rest);
    let breaks = |c: char| c.is_whitespace() || "`()[]\"'<>,;*".contains(c);
    for token in out.text.split(breaks) {
        let Some((path, image)) = path_of(token) else {
            continue;
        };
        let list = if image {
            &mut out.images
        } else {
            &mut out.files
        };
        if !list.iter().any(|p| p == path) {
            list.push(path.to_owned());
        }
    }
    out
}

/// `token` as a path, and whether it names an image.
fn path_of(token: &str) -> Option<(&str, bool)> {
    let web = token.starts_with("http://") || token.starts_with("https://");
    let path = strip_line(token.trim_end_matches(['.', ':']));
    let name = path.rsplit(['/', '\\']).next()?;
    let (stem, ext) = name.rsplit_once('.')?;
    let image = IMAGE_EXT.iter().any(|e| ext.eq_ignore_ascii_case(e));
    let ok = if web {
        image
    } else {
        !path.contains("://")
            && name.len() < path.len()
            && !stem.is_empty()
            && ext.len() <= 8
            && ext.bytes().all(|b| b.is_ascii_alphanumeric())
            && ext.bytes().any(|b| b.is_ascii_alphabetic())
    };
    ok.then_some((path, image))
}

/// `path` without a `:line`, `:line:column` or `#L` suffix.
fn strip_line(mut path: &str) -> &str {
    for _ in 0..2 {
        if let Some((head, tail)) = path.rsplit_once(':')
            && !tail.is_empty()
            && tail.bytes().all(|b| b.is_ascii_digit())
        {
            path = head;
        }
    }
    path.split("#L").next().unwrap_or(path)
}

/// `path` as the server wants it: forward slashes, no line suffix, and relative to the
/// workspace `root` when it lies inside it.
pub fn relative(path: &str, root: &str) -> String {
    let path = strip_line(path).replace('\\', "/");
    // A link target like `/C:/work/a.rs`.
    let path = match path.as_bytes() {
        [b'/', drive, b':', ..] if drive.is_ascii_alphabetic() => &path[1..],
        _ => &path,
    };
    let root = root.replace('\\', "/");
    let root = root.trim_end_matches('/');
    match path.get(..root.len()) {
        Some(head)
            if !root.is_empty()
                && head.eq_ignore_ascii_case(root)
                && path[root.len()..].starts_with('/') =>
        {
            path[root.len() + 1..].to_owned()
        }
        _ => path.trim_start_matches("./").to_owned(),
    }
}

/// `text` cut to `max` characters, with an ellipsis if anything was cut. Used where a line
/// must not wrap (Makepad's own ellipsis wrap does nothing at this version).
pub fn clip(text: &str, max: usize) -> String {
    if text.chars().count() > max {
        text.chars().take(max).chain(['…']).collect()
    } else {
        text.to_owned()
    }
}

/// For each row, whether it is the agent's work rather than its answer: a tool call, or what
/// the agent wrote before the last tool call of the turn.
pub fn work(rows: &[Row]) -> Vec<bool> {
    let mut tool_follows = false;
    let mut out: Vec<bool> = rows
        .iter()
        .rev()
        .map(|row| match row {
            Row::User(_) => {
                tool_follows = false;
                false
            }
            Row::Tool { .. } => {
                tool_follows = true;
                true
            }
            Row::Assistant(_) | Row::Diagram { .. } => tool_follows,
            Row::Note(_) | Row::Approval { .. } => false,
        })
        .collect();
    out.reverse();
    out
}

/// What to read aloud for the last turn: the paragraphs of its answer (what follows the last
/// tool call) as plain text, one entry per
/// request to the server. Code blocks and diagrams are named, not read.
pub fn speakable(rows: &[Row]) -> Vec<String> {
    let turn = rows
        .iter()
        .rposition(|r| matches!(r, Row::User(_)))
        .map_or(rows, |i| &rows[i + 1..]);
    let answer = turn
        .iter()
        .rposition(|r| matches!(r, Row::Tool { .. }))
        .map_or(0, |i| i + 1);
    let turn = &turn[answer..];
    let mut out = Vec::new();
    for row in turn {
        let text = match row {
            Row::Diagram { .. } => "There is a diagram here.".to_owned(),
            Row::Assistant(t) if t.starts_with("```") => "There is a code block here.".to_owned(),
            Row::Assistant(t) => plain(t),
            _ => continue,
        };
        // Two skipped blocks in a row say so once.
        if !text.trim().is_empty() && out.last() != Some(&text) {
            out.push(text.chars().take(MAX_SPEAK_CHARS).collect());
        }
    }
    out
}

/// Markdown without its marks: emphasis, code ticks, heading and quote prefixes, bullets,
/// and links (the label stays, the address goes).
fn plain(markdown: &str) -> String {
    let mut out = String::new();
    for line in markdown.lines() {
        let line = line.trim_start().trim_start_matches(['#', '>', ' ']);
        let line = line.strip_prefix("- ").unwrap_or(line);
        let mut rest = line;
        while let Some(c) = rest.chars().next() {
            rest = &rest[c.len_utf8()..];
            match c {
                '*' | '`' | '\\' | '[' => {}
                // "](address)" ends a link.
                ']' if rest.starts_with('(') => {
                    rest = rest.find(')').map_or("", |i| &rest[i + 1..]);
                }
                _ => out.push(c),
            }
        }
        out.push('\n');
    }
    out.trim().to_owned()
}

/// One line for a tool call: a path shows as its file name, a command as its first 60
/// characters. The approval card keeps the full text; this row is only a trace.
pub fn tool_line(name: &str, summary: &str, ok: Option<bool>) -> String {
    let first = summary.lines().next().unwrap_or("");
    let is_path = !first.contains(' ') && first.contains(['/', '\\']);
    let short: String = if is_path {
        first.rsplit(['/', '\\']).next().unwrap_or(first).to_owned()
    } else {
        clip(first, 60)
    };
    let state = match ok {
        None => " …",
        Some(true) => "",
        Some(false) => " · failed",
    };
    format!("{name}  {short}{state}")
}

#[cfg(test)]
pub mod tests {
    use super::*;

    #[test]
    fn replies_name_their_images_and_files() {
        let r = refs(
            "Saved ![shot](C:\\tmp\\a.png) and `docs/screens/b.PNG`. See \
             [lib.rs:42](/src/lib.rs:42), core/src/model.rs:10:2 and https://x.dev/a/b.html, \
             e.g. v0.2.0 and/or https://x.dev/c.png.",
        );
        assert_eq!(
            r.images,
            [
                "C:\\tmp\\a.png",
                "docs/screens/b.PNG",
                "https://x.dev/c.png"
            ]
        );
        assert_eq!(r.files, ["/src/lib.rs", "core/src/model.rs"]);
        assert!(!r.text.contains("!["));
        assert!(refs("```\na/b.rs\n```").files.is_empty());
        assert_eq!(
            relative("C:\\Work\\app\\src\\a.rs:3", "c:/work/app"),
            "src/a.rs"
        );
        assert_eq!(relative("/C:/tmp/a.png", ""), "C:/tmp/a.png");
        assert_eq!(
            diagram("```html\n<svg></svg>\n```").map(|d| d.0),
            Some(DiagramKind::Svg)
        );
        assert_eq!(html("```html\n<p>hi</p>\n```"), Some("<p>hi</p>\n"));
    }

    #[test]
    fn the_answer_is_what_follows_the_last_tool_call() {
        let tool = || Row::Tool {
            call_id: "c".into(),
            name: "Bash".into(),
            summary: "ls".into(),
            ok: Some(true),
        };
        let say = |t: &str| Row::Assistant(t.into());
        let rows = [
            Row::User("a".into()),
            say("first answer"),
            Row::User("b".into()),
            say("I will look."),
            tool(),
            say("Found it."),
            say("It is fine."),
        ];
        assert_eq!(work(&rows), [false, false, false, true, true, false, false]);
        assert_eq!(speakable(&rows), ["Found it.", "It is fine."]);
    }
    use bunshn_protocol::{Approval, Message, ThreadStatus, ToolCall, Workspace};

    pub fn tid(s: &str) -> ThreadId {
        ThreadId(s.into())
    }

    pub fn thread(id: &str, project: &str, updated_at: i64) -> Thread {
        Thread {
            id: tid(id),
            project_id: ProjectId(project.into()),
            title: id.into(),
            pinned_at: None,
            created_at: 0,
            updated_at,
            status: ThreadStatus::Idle,
            provider: Provider::ClaudeCode,
            model: None,
            permission_mode: PermissionMode::Default,
            parent_id: None,
            origin: None,
            workspace: Workspace::Main,
            branch: None,
            pr: None,
            agent: None,
            agent_access: None,
            auto_continue: false,
            archived: false,
            settled_at: None,
            effort: None,
        }
    }

    pub fn project(id: &str, name: &str) -> Project {
        Project {
            id: ProjectId(id.into()),
            path: format!("/{name}"),
            name: name.into(),
            default_thread_id: tid("d"),
            single_thread: false,
        }
    }

    pub fn msg(id: i64, role: Role, text: &str) -> Message {
        Message {
            id,
            thread_id: tid("t"),
            role,
            text: text.into(),
            created_at: 0,
            message_id: None,
        }
    }

    #[test]
    fn list_puts_the_busiest_project_and_newest_threads_first_without_archived() {
        let mut s = State::default();
        let mut gone = thread("gone", "p1", 9);
        gone.archived = true;
        s.apply_snapshot(Snapshot {
            projects: vec![
                project("p2", "zeta"),
                project("p1", "Alpha"),
                project("p3", "empty"),
            ],
            threads: vec![
                thread("old", "p1", 1),
                thread("new", "p1", 2),
                gone,
                thread("z", "p2", 3),
            ],
            automations: vec![],
            queued: vec![],
        });
        assert_eq!(names(&s), ["[zeta]", "z", "[Alpha]", "new", "old"]);
    }

    fn names(s: &State) -> Vec<String> {
        let name = |row| match row {
            ListRow::Project(p) => format!("[{}]", p.map_or("-", |p| &p.name)),
            ListRow::Unsent(u) => format!("({})", u.text),
            ListRow::Thread(t) => t.title.clone(),
        };
        s.list().into_iter().map(name).collect()
    }

    #[test]
    fn unfinished_new_threads_are_listed_in_their_project() {
        let mut s = State::default();
        s.apply_snapshot(Snapshot {
            projects: vec![project("p1", "Alpha"), project("p2", "zeta")],
            threads: vec![thread("a", "p1", 1), thread("z", "p2", 2)],
            ..Default::default()
        });
        let write = |to: MessageTo, text: &str| Unsent {
            text: text.into(),
            ..Unsent::nothing(to)
        };
        let spawn = |id| MessageTo::Child(ChildOf::Spawn(tid(id)));
        for u in [
            write(MessageTo::New(ProjectId("p1".into())), "new"),
            write(spawn("z"), "sub"),
            // Shown in its own thread, not here.
            write(MessageTo::Thread(tid("a")), "more"),
            // Sent or cleared, and of a thread that is gone.
            write(spawn("a"), ""),
            write(spawn("gone"), "lost"),
        ] {
            s.put(u);
        }
        assert_eq!(names(&s), ["[zeta]", "(sub)", "z", "[Alpha]", "(new)", "a"]);
        s.apply_event(Event::ThreadDeleted {
            thread_id: tid("z"),
        });
        assert_eq!(names(&s), ["[Alpha]", "(new)", "a"]);
    }

    #[test]
    fn what_is_gone_closes_its_chat() {
        let fresh = || {
            let mut s = State::default();
            s.apply_snapshot(Snapshot {
                projects: vec![project("p", "P")],
                threads: vec![thread("t", "p", 1)],
                ..Default::default()
            });
            s
        };
        let new = MessageTo::New(ProjectId("p".into()));
        let fork = MessageTo::Child(ChildOf::Fork(tid("t"), Some(1)));
        for to in [MessageTo::Thread(tid("t")), fork] {
            let mut s = fresh();
            s.show(to.clone());
            s.type_text(to, "half".into());
            s.apply_event(Event::ThreadDeleted {
                thread_id: tid("other"),
            });
            assert!(s.open.is_some() && s.unsent.len() == 1);
            s.apply_event(Event::ThreadDeleted {
                thread_id: tid("t"),
            });
            assert!(s.open.is_none() && s.unsent.is_empty());
        }
        let mut s = fresh();
        s.show(new.clone());
        s.apply_event(Event::ProjectRemoved {
            project_id: ProjectId("p".into()),
        });
        assert!(s.open.is_none() && s.projects.is_empty());
        // Also when it went while the phone was away.
        let mut s = fresh();
        s.show(new);
        s.apply_snapshot(Snapshot::default());
        assert!(s.open.is_none());
    }

    #[test]
    fn a_long_chat_comes_in_pages() {
        let page = |ids: std::ops::Range<i64>| Timeline {
            messages: ids.map(|id| msg(id, Role::User, &id.to_string())).collect(),
            ..Default::default()
        };
        let mut s = State::default();
        s.set_timeline(page(3..5), true);
        assert_eq!(s.earlier, Some(3));
        s.prepend(page(1..3), false);
        let all: Vec<Row> = (1..5).map(|id| Row::User(id.to_string())).collect();
        assert_eq!((s.rows, s.earlier), (all, None));
    }

    #[test]
    fn timeline_orders_tools_after_their_message_and_events_extend_it() {
        let mut s = State {
            open: Some(MessageTo::Thread(tid("t"))),
            ..Default::default()
        };
        let call = |id: &str, after| ToolCall {
            thread_id: tid("t"),
            call_id: id.into(),
            name: "Bash".into(),
            input_summary: id.into(),
            input_json: String::new(),
            ok: Some(true),
            output_excerpt: None,
            after_message_id: after,
            started_at: 0,
            finished_at: None,
        };
        let timeline = Timeline {
            messages: vec![msg(1, Role::User, "hi"), msg(2, Role::Assistant, "done")],
            tool_calls: vec![call("b", 1), call("a", 0)],
            approvals: vec![Approval {
                approval_id: ApprovalId("ap".into()),
                thread_id: tid("t"),
                call_id: None,
                tool_name: "Write".into(),
                input_summary: "f.txt".into(),
                input_json: String::new(),
                questions: vec![],
            }],
            plan: None,
            plan_after_message_id: None,
        };
        s.set_timeline(timeline, false);
        let kinds: Vec<&str> = s
            .rows
            .iter()
            .map(|r| match r {
                Row::User(_) => "user",
                Row::Assistant(_) => "assistant",
                Row::Note(_) => "note",
                Row::Diagram { .. } => "diagram",
                Row::Tool { summary, .. } => summary,
                Row::Approval { .. } => "approval",
            })
            .collect();
        assert_eq!(kinds, ["a", "user", "b", "assistant", "approval"]);

        // Another thread's events leave the open timeline alone.
        s.apply_event(Event::MessageAppended {
            thread_id: tid("other"),
            role: Role::User,
            text: "x".into(),
            message_id: None,
        });
        assert_eq!(s.rows.len(), 5);

        s.apply_event(Event::ApprovalResolved {
            approval_id: ApprovalId("ap".into()),
            decision: bunshn_protocol::ApprovalDecision::AllowOnce,
            thread_id: tid("t"),
        });
        assert_eq!(s.rows.len(), 4);

        // Streaming text shows as one extra row until its message lands.
        for part in ["Hel", "lo"] {
            s.apply_ephemeral(EphemeralEvent::TextDelta {
                thread_id: tid("t"),
                message_id: "m1".into(),
                text: part.into(),
            });
        }
        assert_eq!(s.live.as_ref().unwrap().1, "Hello");
        assert_eq!(s.rows.len() + s.live_rows().len(), 5);
        s.apply_event(Event::MessageAppended {
            thread_id: tid("t"),
            role: Role::Assistant,
            text: "Hello".into(),
            message_id: Some("m1".into()),
        });
        assert_eq!(s.live, None);
        assert_eq!(s.rows.last(), Some(&Row::Assistant("Hello".into())));

        s.apply_event(Event::ToolCallStarted {
            thread_id: tid("t"),
            call_id: "c".into(),
            name: "Bash".into(),
            input_summary: "ls".into(),
            input_json: String::new(),
        });
        s.apply_event(Event::ToolCallFinished {
            thread_id: tid("t"),
            call_id: "c".into(),
            ok: false,
            output_excerpt: String::new(),
        });
        assert!(matches!(
            s.rows.last(),
            Some(Row::Tool {
                ok: Some(false),
                ..
            })
        ));
    }

    #[test]
    fn subagents_and_the_plan_are_tracked_while_running() {
        let mut s = State {
            open: Some(MessageTo::Thread(tid("t"))),
            ..Default::default()
        };
        let start = |id: &str, name: &str| Event::ToolCallStarted {
            thread_id: tid("t"),
            call_id: id.into(),
            name: name.into(),
            input_summary: format!("{id} job"),
            input_json: String::new(),
        };
        s.apply_event(start("a", "Task"));
        s.apply_event(start("b", "Bash"));
        s.apply_event(start("c", "agent"));
        assert_eq!(s.subagents(), ["a job", "c job"]);
        s.apply_event(Event::ToolCallFinished {
            thread_id: tid("t"),
            call_id: "a".into(),
            ok: true,
            output_excerpt: String::new(),
        });
        assert_eq!(s.subagents(), ["c job"]);

        let entry = |status| PlanEntry {
            content: "x".into(),
            status,
        };
        s.apply_event(Event::PlanUpdated {
            thread_id: tid("other"),
            entries: vec![entry(PlanStatus::Pending)],
        });
        assert!(s.open_plan().is_empty());
        s.apply_event(Event::PlanUpdated {
            thread_id: tid("t"),
            entries: vec![entry(PlanStatus::Completed), entry(PlanStatus::InProgress)],
        });
        assert_eq!(s.open_plan().len(), 2);
        s.apply_event(Event::PlanUpdated {
            thread_id: tid("t"),
            entries: vec![entry(PlanStatus::Completed)],
        });
        assert!(s.open_plan().is_empty());
    }

    #[test]
    fn replies_split_into_paragraph_rows() {
        let text = "One\nstill one\n\n```\na\n\nb\n```\n\n2. two\n";
        assert_eq!(
            blocks(text),
            ["One\nstill one", "```\na\n\nb\n```", "2. two"]
        );
        assert!(blocks("  \n").is_empty());
        assert_eq!(
            blocks("| Name | Size | Note |\n|---|--:|---|\n| a.rs | 3 | |\n| b.rs | 4 | big |"),
            ["- **a.rs**: Size: 3\n- **b.rs**: Size: 4; Note: big"]
        );
        assert_eq!(
            diagram("```mermaid\ngraph TD\nA-->B\n```"),
            Some((DiagramKind::Mermaid, "graph TD\nA-->B\n"))
        );
        assert_eq!(diagram("```rust\nfn a() {}\n```"), None);
        assert_eq!(diagram("```mermaid\ngraph TD"), None);
    }

    #[test]
    fn only_the_last_reply_is_read_and_without_markdown() {
        let rows = vec![
            Row::Assistant("old".into()),
            Row::User("go".into()),
            Row::Tool {
                call_id: "c".into(),
                name: "Bash".into(),
                summary: "ls".into(),
                ok: Some(true),
            },
            Row::Assistant("## Done\n- **Two** tests in `a.rs`, see [the log](http://x/y).".into()),
            Row::Assistant("```rust\nfn a() {}\n```".into()),
            Row::Diagram {
                kind: DiagramKind::Mermaid,
                src: "graph TD".into(),
            },
            Row::Assistant("1. Next".into()),
        ];
        assert_eq!(
            speakable(&rows),
            [
                "Done\nTwo tests in a.rs, see the log.",
                "There is a code block here.",
                "There is a diagram here.",
                "1. Next"
            ]
        );
    }

    #[test]
    fn tool_lines_are_short() {
        assert_eq!(
            tool_line("Write", "C:\\a\\b\\notes.txt", Some(true)),
            "Write  notes.txt"
        );
        assert_eq!(
            tool_line("Read", "/a/b.rs", Some(false)),
            "Read  b.rs · failed"
        );
        assert_eq!(
            tool_line("Bash", "ls -la /tmp\nmore", None),
            "Bash  ls -la /tmp …"
        );
        let long = tool_line("Bash", &"x".repeat(80), Some(true));
        assert_eq!(long.chars().count(), "Bash  ".len() + 61);
    }
}
