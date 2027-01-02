//! What the app shows, built from the server's snapshot, timeline and events. No UI or network
//! code here, so it is tested on its own.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;

use bunshn_client::aloud::{CODE, DIAGRAM, plain, sentences};
use bunshn_client::asks::{Asked, Tree};
use bunshn_client::unsent::Saved;
use bunshn_client::workers::Load;
use bunshn_protocol::{
    ApprovalId, Automation, ChildOf, EphemeralEvent, Event, Goal, HalfAnswer, LimitStop, MessageTo,
    Project, ProjectId, Provider, QueuedPrompt, Snapshot, Thread, ThreadId, ThreadStatus, Unsent,
    VoiceState,
};

use crate::Link;
use crate::around::Around;
use crate::attach::{Staged, Wait};
use crate::git::Git;
use crate::log::{self, Log, Place, Row};
use crate::pads::Pads;
use crate::places::Pointed;
use crate::quick::Aim;
use crate::runs::Commands;
use crate::setup::Offers;
use crate::strip::{Open, Reach};
use crate::watch::{Asks, Unasked};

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

#[derive(Default)]
pub struct State {
    /// The threads whose last turn failed, as far as this phone has heard.
    pub failed: std::collections::HashSet<ThreadId>,
    /// Why, as the computer said on this connection, for chats opened after that.
    pub why_failed: std::collections::HashMap<ThreadId, (bunshn_protocol::TurnId, String)>,
    pub conn: Link,
    /// Of the computer's Bunshn, "" until it was reached.
    pub version: String,
    /// Of the computer's voice, once it said.
    pub voice: Option<VoiceState>,
    pub projects: Vec<Project>,
    pub threads: Vec<Thread>,
    /// The messages that wait for the end of their thread's turn, oldest first.
    pub queued: Vec<QueuedPrompt>,
    pub automations: Vec<Automation>,
    /// Their runs and options, by automation, as the computer last said.
    pub auto_logs: HashMap<String, bunshn_protocol::AutomationLog>,
    /// What the last settle deleted, until Undo or dismissed.
    pub auto_gone: Option<(ThreadId, Vec<Automation>)>,
    /// Those of all threads, as far as the working line needs them (`goal_is`).
    pub goals: HashMap<ThreadId, Goal>,
    /// The usage limits that stop threads.
    pub limits: HashMap<ThreadId, LimitStop>,
    /// Whose chat is on screen: a thread's, or that of one its first message will make.
    pub open: Option<MessageTo>,
    pub helpers: crate::helpers::Helpers,
    pub widgets: crate::widgets::Widgets,
    /// Where what is dictated on the home screen goes, while its sheet is up.
    pub quick: Option<Aim>,
    /// The chats that Back returns to, the last one first to come.
    trail: Vec<ThreadId>,
    /// The chats of the open thread, of those on the trail, and of the sub-threads of all these.
    pub logs: HashMap<ThreadId, Log>,
    /// What the agents of all threads wait for, the oldest first.
    pub asks: HashMap<ThreadId, Asks>,
    /// The threads that wait for the user without a word here of what they ask.
    pub unasked: HashMap<ThreadId, Unasked>,
    /// The computer has sent its list of threads.
    pub listed: bool,
    /// Diagram images, by source.
    pub diagrams: HashMap<String, Diagram>,
    /// What is typed for each thread but not sent, and what the server has of it.
    pub unsent: HashMap<MessageTo, Unsent>,
    pub saved: Saved,
    /// Files picked here, until the message they are for is sent; `store` has them on disk.
    pub staged: Vec<Staged>,
    pub store: PathBuf,
    /// The messages that go once their files are there.
    pub waits: HashMap<MessageTo, Wait>,
    /// Goes up when the open message box gets a text that was not typed in it.
    pub refilled: u32,
    /// Goes up with every change of a note that an agent wrote.
    pub notes: u32,
    /// The last list of skills that came, and its project.
    pub skills: Option<(ProjectId, bunshn_protocol::SkillList)>,
    /// The server of this connection keeps a list of what is allowed.
    pub keeps_allowed: bool,
    pub allowed: Option<Vec<bunshn_protocol::AllowedLine>>,
    /// Goes up when that list is another one.
    pub allowed_news: u32,
    pub git: Git,
    pub commands: Commands,
    pub pads: Pads,
    pub around: Around,
    /// The place that an agent showed last, until the user has opened it or put it away.
    pub pointed: Option<Pointed>,
    /// Goes up when the card of a question gets answers that were not filled in on it.
    pub filled: u32,
    pub offers: Offers,
    /// The first messages of new threads that wait (`waiting`), to be listed.
    pub outgoing: Vec<Unsent>,
    /// The extra mode's switch of the boxes of threads that are still to be made. Kept here only:
    /// after a restart of the app it is off.
    pub switches: HashMap<MessageTo, bool>,
    /// The harness whose models are looked at, for the open thread.
    pub looked_at: Option<Provider>,
    /// The request of a thread further down that is read in a sheet.
    pub reading: Option<Open>,
    /// A notification was tapped: what to open once the threads are here.
    pub wanted: Option<Asked>,
    /// The requests whose answer is on its way.
    pub answering: HashSet<ApprovalId>,
    /// What was said to requests whose answer did not arrive, and why, until they are read again.
    pub unheard: HashMap<ApprovalId, (Vec<HalfAnswer>, String)>,
    /// The sub-threads whose card was opened: their page is needed, not only their last reply.
    pub whole: HashSet<ThreadId>,
    /// Files that sub-threads showed and that were not there when they were to be opened.
    pub gone: HashSet<(ThreadId, String)>,
    /// When the last answer was given, or the sheet was closed.
    pub moved: Option<Instant>,
}

impl State {
    pub fn thread(&self, id: &ThreadId) -> Option<&Thread> {
        self.threads.iter().find(|t| &t.id == id)
    }

    pub fn idle(&self, id: &ThreadId) -> bool {
        self.thread(id)
            .is_some_and(|t| t.status == ThreadStatus::Idle)
    }

    pub fn open_thread(&self) -> Option<&Thread> {
        match self.open.as_ref()? {
            MessageTo::Thread(id) => self.thread(id),
            _ => None,
        }
    }

    /// The open thread's chat.
    pub fn log(&self) -> Option<&Log> {
        self.logs.get(&self.open_thread()?.id)
    }

    /// Put a chat on screen. That of a thread below the open one, or of a new one, opens over it:
    /// Back returns there.
    pub fn show(&mut self, to: MessageTo) {
        self.reading = None;
        let parent = match &to {
            MessageTo::Thread(id) => {
                let above = Tree::new(&self.threads).above(id);
                let open = above.iter().find(|t| self.is_open(&t.id));
                open.or(above.first()).map(|t| t.id.clone())
            }
            MessageTo::Child(_) => to.thread().cloned(),
            MessageTo::New(_) | MessageTo::Answer(..) => None,
        };
        // A new one that is made now takes its own place.
        let made = matches!(&self.open, Some(MessageTo::Child(_)));
        match parent {
            Some(parent) if self.is_open(&parent) => self.trail.push(parent),
            Some(parent) if made && self.trail.last() == Some(&parent) => {}
            _ => self.close(),
        }
        self.looked_at = None;
        self.helpers.close();
        self.open = Some(to);
    }

    /// To the thread list.
    pub fn close(&mut self) {
        self.open = None;
        self.helpers.close();
        self.around.close();
        self.reading = None;
        self.trail.clear();
        self.logs.clear();
        self.whole.clear();
        self.diagrams.clear();
    }

    /// To the chat that this one was opened from, else to the thread list.
    pub fn back(&mut self) {
        self.reading = None;
        self.looked_at = None;
        while let Some(id) = self.trail.pop() {
            if self.thread(&id).is_some() {
                self.open = Some(MessageTo::Thread(id));
                return;
            }
        }
        self.close();
    }

    /// "" for a new thread that is not under another one.
    pub fn title(&self, to: &MessageTo) -> String {
        let title = to.thread().and_then(|id| self.thread(id));
        let title = title.map_or("", |t| &t.title);
        match to {
            MessageTo::Child(ChildOf::Spawn(_)) => format!("New sub-thread of {title}"),
            MessageTo::Child(ChildOf::Fork(..)) => format!("Fork of {title}"),
            MessageTo::Child(ChildOf::Side(_)) => format!("Side chat about {title}"),
            _ => title.to_owned(),
        }
    }

    pub fn apply_snapshot(&mut self, s: Snapshot) {
        self.projects = s.projects;
        self.threads = s.threads;
        self.queued = s.queued;
        self.automations = s.automations;
        self.goals.clear();
        for g in s.goals {
            self.goal_is(&g.thread_id.clone(), Some(g));
        }
        self.limits.clear();
        for l in s.limited {
            self.limit_is(&l.thread_id.clone(), Some(l));
        }
        if let Some(to) = &self.open
            && self.project_of(to).is_none()
        {
            self.close();
        }
        let threads = &self.threads;
        self.helpers.keep(|id| threads.iter().any(|t| t.id == *id));
    }

    /// The project of the thread a message box writes to; `None` when that is gone.
    pub fn project_of(&self, to: &MessageTo) -> Option<&ProjectId> {
        match to {
            MessageTo::New(id) => self.projects.iter().map(|p| &p.id).find(|p| *p == id),
            _ => Some(&self.thread(to.thread()?)?.project_id),
        }
    }

    /// Change the chat of a thread, if it is loaded.
    pub fn on_log(&mut self, id: &ThreadId, change: impl FnOnce(&mut Log, &Place)) {
        let at = Place {
            id,
            projects: &self.projects,
            threads: &self.threads,
        };
        if let Some(log) = self.logs.get_mut(id) {
            change(log, &at);
        }
    }

    /// Put each sub-thread's card where its latest turn began, as far as that is known.
    pub fn place_cards(&mut self) {
        for t in &self.threads {
            let Some(parent) = &t.parent_id else { continue };
            let moved = || self.logs.get(&t.id).and_then(Log::moved_to);
            // One that asks stands where it did so, near the end.
            let when = self.asked_when(t).or_else(moved);
            if let Some(when) = when
                && let Some(log) = self.logs.get_mut(parent)
            {
                log.place(&t.id, when.max(t.created_at));
            }
        }
    }

    /// How much of its chat is needed.
    pub fn load(&self, id: &ThreadId) -> Load {
        let open = self.is_open(id) || self.whole.contains(id);
        self.thread(id).map_or(Load::Page, |t| Load::of(t, open))
    }

    /// A thread among the others.
    pub fn place<'a>(&'a self, id: &'a ThreadId) -> Place<'a> {
        Place {
            id,
            projects: &self.projects,
            threads: &self.threads,
        }
    }

    /// Something is gone for good: drop what is typed for it, and close its chat.
    fn forget(&mut self, gone: impl Fn(&MessageTo) -> bool) {
        self.unsent.retain(|to, _| !gone(to));
        self.waits.retain(|to, _| !gone(to));
        if self.open.as_ref().is_some_and(gone) {
            self.close();
        }
    }

    /// Apply a logged event. Thread and project changes always apply; what happens in a thread only
    /// if its chat is loaded.
    pub fn apply_event(&mut self, e: Event) {
        if let Some(open) = &mut self.reading {
            open.read.hear(&e);
        }
        self.keep_said();
        if let Event::NoteChanged { thread_id, card } = &e {
            self.notes += 1;
            self.part_note(thread_id, card);
        }
        if let Event::ApprovalResolved { approval_id, .. } = &e {
            self.answering.remove(approval_id);
            self.unheard.remove(approval_id);
        }
        match e {
            Event::ProjectAdded(p) | Event::ProjectUpdated(p) => {
                match self.projects.iter_mut().find(|x| x.id == p.id) {
                    Some(x) => *x = p,
                    None => self.projects.push(p),
                }
            }
            Event::AutomationSaved(a) => self.automation_saved(a),
            Event::AutomationDeleted { id } => self.automations.retain(|a| a.id != id),
            Event::ProjectRemoved { project_id } => {
                self.projects.retain(|p| p.id != project_id);
                self.automations.retain(|a| a.project_id != project_id);
                self.forget(|to| *to == MessageTo::New(project_id.clone()));
            }
            Event::ThreadCreated(t) | Event::ThreadUpdated(t) => {
                match self.threads.iter_mut().find(|x| x.id == t.id) {
                    Some(x) => *x = t,
                    None => {
                        let parent = t.parent_id.as_ref();
                        if let Some(log) = parent.and_then(|p| self.logs.get_mut(p)) {
                            log.rows.push(Row::Kid(t.id.clone()));
                        }
                        self.threads.push(t);
                    }
                }
            }
            Event::ThreadDeleted { thread_id } => {
                self.threads.retain(|t| t.id != thread_id);
                self.asks.remove(&thread_id);
                self.goals.remove(&thread_id);
                self.limits.remove(&thread_id);
                self.unasked.remove(&thread_id);
                self.helpers.known.forget(&thread_id);
                self.helpers.keep(|id| *id != thread_id);
                self.forget_pads();
                self.forget(|to| to.thread() == Some(&thread_id));
            }
            Event::GoalChanged { thread_id, goal } => self.goal_is(&thread_id, goal),
            Event::GoalRound {
                thread_id, round, ..
            } => {
                if let Some(mut goal) = self.goals.remove(&thread_id) {
                    goal.rounds = vec![round];
                    self.goal_is(&thread_id, Some(goal));
                }
            }
            Event::LimitStopChanged { thread_id, stop } => self.limit_is(&thread_id, stop),
            Event::QueueChanged { thread_id, prompts } => {
                self.queued.retain(|p| p.thread_id != thread_id);
                self.queued.extend(prompts);
            }
            e => {
                if let Event::TurnStarted { thread_id, .. }
                | Event::QuestionAsked { thread_id, .. } = &e
                {
                    let parent = self.thread(thread_id).and_then(|t| t.parent_id.clone());
                    if let Some(log) = parent.and_then(|p| self.logs.get_mut(&p)) {
                        log.moved_here(thread_id);
                    }
                }
                if let Event::ApprovalResolved {
                    thread_id,
                    approval_id,
                    ..
                } = &e
                {
                    let begun = MessageTo::Answer(thread_id.clone(), approval_id.clone());
                    self.unsent.remove(&begun);
                }
                if let Some(id) = log::of(&e).cloned() {
                    self.note_ask(&id, &e);
                    self.on_log(&id, |log, at| log.apply(e, at));
                }
            }
        }
    }

    /// Apply what is not logged. True if the open chat shows it.
    pub fn apply_ephemeral(&mut self, e: EphemeralEvent) -> bool {
        match e {
            EphemeralEvent::TextDelta {
                thread_id,
                message_id,
                text,
            } => {
                self.on_log(&thread_id, |log, _| log.stream(message_id, &text));
                self.is_open(&thread_id)
            }
            // No card shows it.
            EphemeralEvent::ReasoningDelta {
                thread_id, text, ..
            } if self.is_open(&thread_id) => {
                self.on_log(&thread_id, |log, _| log.think(&text));
                true
            }
            EphemeralEvent::VoiceProgress(s) => {
                self.voice = Some(s);
                true
            }
            _ => false,
        }
    }

    /// The open chat shows what this thread asks.
    pub fn on_screen(&self, id: &ThreadId) -> bool {
        self.reach(id) != Reach::Notify
    }

    pub fn is_open(&self, id: &ThreadId) -> bool {
        matches!(&self.open, Some(MessageTo::Thread(open)) if open == id)
    }
}

/// A reply as one row per paragraph (split at blank lines outside code fences, and around
/// tables). The list can only follow its end row by row, so one tall row would hide the newest
/// text.
pub fn blocks(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut block = String::new();
    let mut fenced = false;
    let in_table = |line: &str| line.trim_start().starts_with('|');
    for line in text.lines() {
        let last = block.lines().last();
        if !fenced && last.is_some_and(|l| in_table(l) != in_table(line)) {
            out.push(table(&std::mem::take(&mut block)));
        }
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
pub fn table(block: &str) -> String {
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
            let rest = rest.join("; ");
            match row.first().filter(|c| !c.is_empty()) {
                Some(first) => format!("- **{first}**: {rest}"),
                None => format!("- {rest}"),
            }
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

/// What to read aloud for the last turn: the paragraphs of its answer (what follows the last
/// tool call) as plain text, one sentence per
/// request to the server. Code blocks and diagrams are named, not read.
pub fn speakable(rows: &[Row]) -> Vec<String> {
    let turn = rows
        .iter()
        .rposition(|r| matches!(r, Row::User(_)))
        .map_or(rows, |i| &rows[i + 1..]);
    let answer = turn
        .iter()
        .rposition(|r| matches!(r, Row::Step(_)))
        .map_or(0, |i| i + 1);
    let turn = &turn[answer..];
    let mut out = Vec::new();
    for row in turn {
        let text = match row {
            Row::Diagram { .. } => DIAGRAM.to_owned(),
            Row::Assistant(t) if t.starts_with("```") => CODE.to_owned(),
            Row::Assistant(t) => plain(t),
            _ => continue,
        };
        // Two skipped blocks in a row say so once.
        let named = text == CODE || text == DIAGRAM;
        if !named || out.last() != Some(&text) {
            out.extend(sentences(&text, out.is_empty()));
        }
    }
    out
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
        // Another folder of the project: the server wants its full path.
        assert_eq!(
            relative("C:\\Work\\app-web\\a.css:3", "C:/Work/app"),
            "C:/Work/app-web/a.css"
        );
        assert_eq!(
            diagram("```html\n<svg></svg>\n```").map(|d| d.0),
            Some(DiagramKind::Svg)
        );
        assert_eq!(html("```html\n<p>hi</p>\n```"), Some("<p>hi</p>\n"));
    }

    #[test]
    fn the_answer_is_what_follows_the_last_tool_call() {
        let say = |t: &str| Row::Assistant(t.into());
        let rows = [
            Row::User("a".into()),
            say("first answer"),
            Row::User("b".into()),
            say("I will look."),
            a_step(),
            say("Found it."),
            say("It is fine."),
        ];
        assert_eq!(speakable(&rows), ["Found it.", "It is fine."]);
    }
    use bunshn_protocol::{Message, PermissionMode, Role, ThreadStatus, Workspace};

    fn a_step() -> Row {
        let mut log = Log::default();
        let at = Place {
            id: &tid("t"),
            projects: &[],
            threads: &[],
        };
        log.apply(log::tests::start("ls", "Bash", ""), &at);
        log.rows.remove(0)
    }

    pub fn tid(s: &str) -> ThreadId {
        ThreadId(s.into())
    }

    pub fn thread(id: &str, project: &str, updated_at: i64) -> Thread {
        Thread {
            id: tid(id),
            project_id: ProjectId(project.into()),
            title: id.into(),
            pinned_at: None,
            unread_at: None,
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
            tools: None,
            handoff: None,
        }
    }

    pub fn project(id: &str, name: &str) -> Project {
        Project {
            id: ProjectId(id.into()),
            path: format!("/{name}"),
            name: name.into(),
            default_thread_id: tid("d"),
            single_thread: false,
            folders: Vec::new(),
            steering: String::new(),
            actions: Vec::new(),
            setup: Default::default(),
            update_method: Default::default(),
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
    fn a_table_is_a_list_also_right_under_a_heading() {
        assert_eq!(
            blocks("## Cost\n| Part | Days |\n|---|---|\n| UI | 2 |\n| | 3 in all |\nThat is it."),
            [
                "## Cost",
                "- **UI**: Days: 2\n- Days: 3 in all",
                "That is it."
            ]
        );
        let code = "```\nls\n| wc\n```";
        assert_eq!(blocks(code), [code]);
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
            a_step(),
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
}
