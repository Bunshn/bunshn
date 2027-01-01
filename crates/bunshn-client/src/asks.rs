//! What waits for the user below a thread: requests (approvals, questions and tools that ask for
//! keys) of its sub-threads show in every thread above them, and can be answered there. The rules
//! are the same in both apps.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use bunshn_protocol::{
    Approval, ApprovalDecision, ApprovalId, Event, Project, ProjectId, Role, Thread, ThreadId,
    ThreadOrigin, ThreadStatus,
};

use crate::aloud;
use crate::words::one_line;

/// How long the buttons of the next request are off after an answer: a second press must not
/// approve what nobody has read.
pub const QUIET: Duration = Duration::from_secs(1);

/// The tool named on a request that holds questions asked as a turn ended: it outlives that turn,
/// and the ones the agent begins by itself.
pub const ASKED_AFTER: &str = "ask_user";

pub fn waits(t: &Thread) -> bool {
    t.status == ThreadStatus::NeedsYou
}

/// Whether the latest turn of a thread still runs. `asked`: the tools of what it asks. Questions
/// from after the turn (`ASKED_AFTER`) leave it over.
pub fn turn_goes_on<'a>(status: ThreadStatus, asked: impl IntoIterator<Item = &'a str>) -> bool {
    match status {
        ThreadStatus::Idle => false,
        ThreadStatus::Working => true,
        ThreadStatus::NeedsYou => !asked.into_iter().any(|tool| tool == ASKED_AFTER),
    }
}

/// The threads of a server, by what sits under what.
pub struct Tree<'a>(HashMap<&'a ThreadId, &'a Thread>);

impl<'a> Tree<'a> {
    pub fn new(threads: impl IntoIterator<Item = &'a Thread>) -> Self {
        Self(threads.into_iter().map(|t| (&t.id, t)).collect())
    }

    /// The threads above one, its parent first.
    pub fn above(&self, id: &ThreadId) -> Vec<&'a Thread> {
        let mut out: Vec<&Thread> = Vec::new();
        let mut at = self.0.get(id);
        while let Some(t) = at.and_then(|t| self.0.get(t.parent_id.as_ref()?)) {
            // A server may say anything.
            if t.id == *id || out.iter().any(|seen| seen.id == t.id) {
                break;
            }
            out.push(t);
            at = Some(t);
        }
        out
    }

    /// The highest thread above one, or itself.
    pub fn top(&self, id: &ThreadId) -> Option<&'a Thread> {
        self.above(id).last().copied().or(self.0.get(id).copied())
    }

    /// The threads below `id` that wait for the user. Those of the projects in `off` show in no
    /// thread above them.
    pub fn waiting_below(&self, id: &ThreadId, off: &HashSet<ProjectId>) -> Vec<&'a Thread> {
        let its = |t: &&Thread| {
            waits(t)
                && !off.contains(&t.project_id)
                && self.above(&t.id).iter().any(|a| a.id == *id)
        };
        self.0.values().copied().filter(its).collect()
    }

    /// How many threads wait below each thread that has any.
    pub fn marks(&self) -> HashMap<&'a ThreadId, u32> {
        let mut out = HashMap::new();
        for t in self.0.values().filter(|t| waits(t)) {
            for above in self.above(&t.id) {
                *out.entry(&above.id).or_default() += 1;
            }
        }
        out
    }

    /// How many threads wait of those listed with a project: its own, and what is below them.
    pub fn asking_in(&self, project: &ProjectId) -> u32 {
        let its = |t: &&&Thread| {
            waits(t)
                && self
                    .top(&t.id)
                    .is_some_and(|top| top.project_id == *project)
        };
        self.0.values().filter(its).count() as u32
    }

    /// The names from the top to `id`, itself last; only those below `from`, if it is one of them.
    /// A thread in another project than the one above it has that project's name before its own.
    pub fn path(
        &self,
        id: &ThreadId,
        from: Option<&ThreadId>,
        projects: &[Project],
    ) -> Vec<String> {
        let Some(t) = self.0.get(id) else {
            return Vec::new();
        };
        let mut all = self.above(id);
        all.reverse();
        all.push(t);
        let name = |id: &ProjectId| projects.iter().find(|p| p.id == *id).map(|p| &p.name);
        let below = from.and_then(|from| all.iter().position(|t| t.id == *from));
        let mut out: Vec<String> = Vec::new();
        for (i, t) in all.iter().enumerate() {
            if below.is_some_and(|at| i <= at) {
                continue;
            }
            let above = i.checked_sub(1).map(|i| &all[i].project_id);
            let title = self::name(t);
            if above != Some(&t.project_id) {
                // The main thread of a project is often called like it.
                out.extend(
                    name(&t.project_id)
                        .filter(|n| **n != title && !n.is_empty())
                        .cloned(),
                );
            }
            out.push(title);
        }
        out
    }
}

/// What a thread is called where it asks.
pub fn name(t: &Thread) -> String {
    match t.origin {
        Some(ThreadOrigin::Side) => "Side chat".to_owned(),
        _ => t.title.clone(),
    }
}

/// What the agent wrote last before it asked for a permission: the last sentence of its prose in
/// this turn, without Markdown (with the one before it if that is very short). It is the agent's word for why, not Bunshn's: show it as such.
/// `messages`: those before the request, in order. Call it only for a request without questions.
pub fn said<'a>(messages: impl DoubleEndedIterator<Item = (Role, &'a str)>) -> Option<String> {
    let mut own = messages
        .rev()
        .take_while(|(role, _)| *role == Role::Assistant);
    let last = own.find_map(|(_, text)| {
        let all = aloud::paragraphs(text, |_| false);
        let prose = |say: &String| ![aloud::CODE, aloud::DIAGRAM].contains(&say.as_str());
        (all.iter().rev()).find_map(|p| p.say.iter().rfind(|s| prose(s)).cloned())
    })?;
    let last = one_line(&last);
    Some(match last.char_indices().nth(SAID) {
        Some((at, _)) => format!("{}\u{2026}", last[..at].trim_end()),
        None => last,
    })
    .filter(|s| !s.is_empty())
}

/// The longest that [`said`] gives, in characters.
const SAID: usize = 300;

/// When a request was made, in Unix milliseconds: its id says so (`docs/PROTOCOL.md`).
pub fn asked_at(id: &ApprovalId) -> Option<i64> {
    let (time, rest) = id.0.split_at_checked(13)?;
    let time = time.replacen('-', "", 1);
    (rest.starts_with("-7") && time.len() == 12)
        .then(|| i64::from_str_radix(&time, 16).ok())
        .flatten()
}

/// How long ago that was: "48s", "4m", "2h".
pub fn waited(id: &ApprovalId, now_ms: i64) -> Option<String> {
    let s = ((now_ms - asked_at(id)?) / 1000).max(0);
    Some(match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m", s / 60),
        3600..=86_399 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    })
}

/// A request in line: whose, and which if that is known.
pub type Asked = (ThreadId, Option<ApprovalId>);

/// Put requests in line: the oldest first, those that are not known yet last.
pub fn line_up(asks: &mut [Asked]) {
    asks.sort_by(|(a, x), (b, y)| {
        (x.is_none(), x.as_ref().map(|x| &x.0), &a.0).cmp(&(
            y.is_none(),
            y.as_ref().map(|y| &y.0),
            &b.0,
        ))
    });
}

/// How a request ended without the user of this app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Over {
    Allowed,
    Denied,
    Answered,
    /// Its turn ended, or its thread is gone.
    Moot,
}

impl Over {
    pub fn words(self) -> &'static str {
        match self {
            Over::Allowed => "Allowed elsewhere",
            Over::Denied => "Denied elsewhere",
            Over::Answered => "Answered elsewhere",
            Over::Moot => "No longer needed",
        }
    }
}

/// The request of a sub-thread that the user reads in a thread above it. Only an answer or the
/// user puts another one in its place.
#[derive(Debug)]
pub struct Reading {
    pub thread: ThreadId,
    /// `None`: what the thread asks first, once that is known.
    pub id: Option<ApprovalId>,
    /// In full. Nothing can be answered before it is here.
    pub ask: Option<Approval>,
    pub over: Option<Over>,
    /// Why the answer to it did not arrive, or it did not load.
    pub why: String,
    /// `ask` is what the server has, on this connection.
    fresh: bool,
    /// Its buttons are off until then: a press may still be meant for what was in their place.
    quiet: Instant,
}

impl Reading {
    pub fn new((thread, id): Asked, now: Instant) -> Self {
        Self {
            thread,
            id,
            ask: None,
            over: None,
            why: String::new(),
            fresh: false,
            quiet: now + QUIET,
        }
    }

    /// How long its buttons still stay off.
    pub fn quiet(&self, now: Instant) -> Option<Duration> {
        let left = self.quiet.saturating_duration_since(now);
        (!left.is_zero()).then_some(left)
    }

    /// The request, if it can be answered now: all of it is here, and it still waits.
    pub fn open(&self, now: Instant) -> Option<&Approval> {
        let ready = self.fresh && self.over.is_none() && self.quiet(now).is_none();
        self.ask.as_ref().filter(|_| ready)
    }

    /// All that its thread asks, from the server.
    pub fn loaded(&mut self, all: &[Approval], now: Instant) {
        if self.over.is_some() {
            return;
        }
        let ask = match &self.id {
            Some(id) => all.iter().find(|a| a.approval_id == *id),
            None => all.iter().min_by_key(|a| &a.approval_id.0),
        };
        match ask {
            Some(a) => {
                if self.ask.as_ref() != Some(a) {
                    self.quiet = now + QUIET;
                }
                self.id = Some(a.approval_id.clone());
                self.ask = Some(a.clone());
                self.fresh = true;
            }
            None => self.over = Some(Over::Moot),
        }
    }

    /// The connection is gone: what it says is to be loaded again.
    pub fn stale(&mut self) {
        self.fresh = false;
    }

    /// Whether the server is to say (again) what it asks.
    pub fn unread(&self) -> bool {
        !self.fresh && self.over.is_none()
    }

    /// Its thread is gone.
    pub fn moot(&mut self) {
        self.over.get_or_insert(Over::Moot);
    }

    /// Something happened. True if that changes what it shows.
    pub fn hear(&mut self, e: &Event) -> bool {
        let was = self.over;
        match e {
            Event::ApprovalResolved {
                approval_id,
                decision,
                ..
            } if self.id.as_ref() == Some(approval_id) && was.is_none() => {
                let asks = self.ask.as_ref().is_some_and(|a| !a.questions.is_empty());
                self.over = Some(match decision {
                    ApprovalDecision::Deny => Over::Denied,
                    _ if asks => Over::Answered,
                    _ => Over::Allowed,
                });
            }
            // A turn that is stopped denies what it still asks first.
            Event::TurnCompleted { thread_id, ok, .. }
                if *thread_id == self.thread
                    && (self.ask.as_ref()).is_none_or(|a| a.tool_name != ASKED_AFTER)
                    && (was.is_none() || was == Some(Over::Denied) && !ok) =>
            {
                self.over = Some(Over::Moot);
            }
            Event::ThreadDeleted { thread_id } if *thread_id == self.thread => self.moot(),
            _ => {}
        }
        self.over != was
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{PermissionMode, Provider, Question, TurnId, Workspace};

    use super::*;

    fn thread(id: &str, parent: Option<&str>, project: &str, waits: bool) -> Thread {
        Thread {
            id: ThreadId(id.into()),
            project_id: ProjectId(project.into()),
            title: id.into(),
            pinned_at: None,
            unread_at: None,
            created_at: 0,
            updated_at: 0,
            status: match waits {
                true => ThreadStatus::NeedsYou,
                false => ThreadStatus::Idle,
            },
            provider: Provider::ClaudeCode,
            model: None,
            permission_mode: PermissionMode::Default,
            parent_id: parent.map(|p| ThreadId(p.into())),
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

    fn id(s: &str) -> ThreadId {
        ThreadId(s.into())
    }

    fn project(id: &str, name: &str) -> Project {
        Project {
            id: ProjectId(id.into()),
            path: String::new(),
            name: name.into(),
            default_thread_id: ThreadId("main".into()),
            single_thread: true,
            folders: Vec::new(),
            steering: String::new(),
            actions: Vec::new(),
            setup: Default::default(),
            update_method: Default::default(),
        }
    }

    /// main > build > emulator, which asks; so does a side chat about it, one level lower.
    fn family() -> Vec<Thread> {
        let mut side = thread("side", Some("emulator"), "p", true);
        side.origin = Some(ThreadOrigin::Side);
        vec![
            thread("main", None, "p", false),
            thread("build", Some("main"), "p", false),
            thread("emulator", Some("build"), "p", true),
            side,
            thread("other", None, "p", true),
        ]
    }

    fn below(threads: &[Thread], of: &str, off: &[&str]) -> Vec<String> {
        let off = off.iter().map(|p| ProjectId((*p).into())).collect();
        let tree = Tree::new(threads);
        let mut out: Vec<_> = tree
            .waiting_below(&id(of), &off)
            .iter()
            .map(|t| t.id.0.clone())
            .collect();
        out.sort();
        out
    }

    #[test]
    fn a_request_has_the_last_sentence_of_its_agent() {
        use Role::{Assistant, User};
        let of = |list: &[(Role, &str)]| said(list.iter().copied());
        let why = "The tests need a **fresh** folder, and this one is not. I will now delete `old/build`, which they fill again.";
        let said = Some("I will now delete old/build, which they fill again.".to_owned());
        assert_eq!(of(&[(User, "go"), (Assistant, why)]), said);
        // What is no sentence is passed over, and so is an empty message.
        let code = format!("{why}\n\n```sh\nrm -r old/build\n```");
        assert_eq!(of(&[(Assistant, &code), (Assistant, " ")]), said);
        // Words of an earlier turn, or of the user, are not about this request.
        assert_eq!(of(&[(Assistant, why), (User, "go on")]), None);
        assert_eq!(of(&[]), None);
        let long = "word ".repeat(80);
        assert!(of(&[(Assistant, &long)]).unwrap().chars().count() <= SAID + 1);
    }

    #[test]
    fn questions_after_the_turn_leave_it_over() {
        use ThreadStatus::{Idle, NeedsYou, Working};
        assert!(turn_goes_on(Working, []) && !turn_goes_on(Idle, []));
        // A permission in the middle of it, or one that is not known here yet.
        assert!(turn_goes_on(NeedsYou, ["Bash"]) && turn_goes_on(NeedsYou, []));
        assert!(!turn_goes_on(NeedsYou, [ASKED_AFTER]));
    }

    #[test]
    fn a_request_reaches_every_thread_above() {
        let mut all = family();
        // Settled or not, it waits.
        all[2].settled_at = Some(1);
        assert_eq!(below(&all, "main", &[]), ["emulator", "side"]);
        assert_eq!(below(&all, "build", &[]), ["emulator", "side"]);
        assert_eq!(below(&all, "emulator", &[]), ["side"]);
        assert_eq!(below(&all, "other", &[]), [""; 0]);
        let tree = Tree::new(&all);
        let marks = tree.marks();
        assert_eq!(marks[&id("main")], 2);
        assert_eq!(marks[&id("emulator")], 1);
        assert!(!marks.contains_key(&id("other")));
        assert_eq!(tree.asking_in(&ProjectId("p".into())), 3);
        assert_eq!(tree.top(&id("side")).unwrap().id, id("main"));
        assert_eq!(tree.top(&id("other")).unwrap().id, id("other"));
    }

    /// The project of the thread that asks has the switch, and the marks do not care.
    #[test]
    fn a_project_can_keep_its_requests() {
        let mut all = family();
        all[3].project_id = ProjectId("q".into());
        assert_eq!(below(&all, "main", &["p"]), ["side"]);
        assert_eq!(Tree::new(&all).marks()[&id("main")], 2);
    }

    #[test]
    fn threads_in_a_ring_or_without_their_parent() {
        let ring = [
            thread("a", Some("b"), "p", true),
            thread("b", Some("a"), "p", false),
        ];
        assert_eq!(below(&ring, "b", &[]), ["a"]);
        assert_eq!(below(&ring, "a", &[]), [""; 0]);
        let lost = family().split_off(2);
        let tree = Tree::new(&lost);
        assert_eq!(tree.top(&id("side")).unwrap().id, id("emulator"));
        assert_eq!(tree.path(&id("side"), None, &[]), ["emulator", "Side chat"]);
    }

    #[test]
    fn the_path_names_the_way_down() {
        let mut all = family();
        let projects = [project("p", "main"), project("q", "docs-site")];
        let path = |all: &[Thread], of: &str, from: Option<&str>| {
            let from = from.map(id);
            Tree::new(all)
                .path(&id(of), from.as_ref(), &projects)
                .join(" > ")
        };
        assert_eq!(path(&all, "emulator", None), "main > build > emulator");
        assert_eq!(path(&all, "emulator", Some("main")), "build > emulator");
        assert_eq!(path(&all, "other", None), "main > other");
        all[2].project_id = ProjectId("q".into());
        assert_eq!(
            path(&all, "emulator", Some("build")),
            "docs-site > emulator"
        );
    }

    const OLD: &str = "019b5b2f-3c00-7000-8000-000000000000";
    const NEW: &str = "019b5b2f-3fe8-7000-8000-000000000000";

    #[test]
    fn the_oldest_request_is_first() {
        let ask = |t: &str, a: Option<&str>| (id(t), a.map(|a| ApprovalId(a.into())));
        let mut all = [ask("a", None), ask("b", Some(NEW)), ask("c", Some(OLD))];
        line_up(&mut all);
        assert_eq!(all.map(|(t, _)| t.0), ["c", "b", "a"]);
        let (old, new) = (ApprovalId(OLD.into()), ApprovalId(NEW.into()));
        let at = asked_at(&old).unwrap();
        assert_eq!(asked_at(&new), Some(at + 1000));
        assert_eq!(waited(&old, at + 48_999).as_deref(), Some("48s"));
        assert_eq!(waited(&old, at + 250_000).as_deref(), Some("4m"));
        for bad in ["", "é", "a1", "019b5b2f-3c00-4000-8000-000000000000"] {
            assert_eq!(asked_at(&ApprovalId(bad.into())), None, "{bad}");
        }
    }

    fn ask(a: &str) -> Approval {
        Approval {
            approval_id: ApprovalId(a.into()),
            thread_id: id("t"),
            call_id: None,
            tool_name: "Bash".into(),
            input_summary: String::new(),
            input_json: "{}".into(),
            questions: Vec::new(),
        }
    }

    fn resolved(a: &str, decision: ApprovalDecision) -> Event {
        Event::ApprovalResolved {
            approval_id: ApprovalId(a.into()),
            decision,
            thread_id: id("t"),
        }
    }

    fn ended(ok: bool) -> Event {
        Event::TurnCompleted {
            thread_id: id("t"),
            turn_id: TurnId("1".into()),
            ok,
            error: None,
            usage: None,
        }
    }

    /// The agent begins a turn by itself while its questions wait: they are not over with it.
    #[test]
    fn questions_outlive_the_turns_after_them() {
        for (tool, over) in [("Bash", true), (ASKED_AFTER, false)] {
            let mut r = Reading::new((id("t"), Some(ApprovalId(OLD.into()))), Instant::now());
            let mut asked = ask(OLD);
            asked.tool_name = tool.into();
            r.loaded(&[asked], Instant::now());
            assert_eq!(r.hear(&ended(true)), over, "{tool}");
        }
    }

    #[test]
    fn nothing_is_answered_unread() {
        let now = Instant::now();
        let mut r = Reading::new((id("t"), Some(ApprovalId(OLD.into()))), now);
        let later = now + QUIET;
        assert!(r.open(later).is_none(), "not loaded");
        r.loaded(&[ask(NEW), ask(OLD)], now);
        assert!(r.open(now).is_none(), "a second press");
        assert_eq!(r.open(later).unwrap().approval_id.0, OLD);
        r.stale();
        assert!(r.open(later).is_none() && r.unread(), "no connection");
        r.loaded(&[ask(OLD)], later);
        assert!(r.open(later).is_some(), "the same as before");
        let mut other = ask(OLD);
        other.input_summary = "something else".into();
        r.loaded(&[other], later);
        assert!(r.open(later).is_none(), "it says something else now");
        r.loaded(&[ask(NEW)], later);
        assert_eq!(r.over, Some(Over::Moot), "never the next one instead");
        let mut first = Reading::new((id("t"), None), now);
        // It took a while.
        first.loaded(&[ask(NEW), ask(OLD)], later);
        assert!(first.open(later).is_none(), "it has just come up");
        assert_eq!(first.open(later + QUIET).unwrap().approval_id.0, OLD);
    }

    #[test]
    fn it_says_what_became_of_it_elsewhere() {
        let read = || {
            let mut r = Reading::new((id("t"), None), Instant::now());
            r.loaded(&[ask(OLD)], Instant::now());
            r
        };
        let after = |events: &[Event]| {
            let mut r = read();
            for e in events {
                r.hear(e);
            }
            assert!(events.is_empty() || r.over.is_none() || r.open(Instant::now()).is_none());
            r.over
        };
        use ApprovalDecision::*;
        assert_eq!(after(&[resolved(NEW, AllowOnce)]), None);
        assert_eq!(after(&[resolved(OLD, AllowAlways)]), Some(Over::Allowed));
        assert_eq!(after(&[resolved(OLD, Deny)]), Some(Over::Denied));
        assert_eq!(
            after(&[resolved(OLD, Deny), ended(true)]),
            Some(Over::Denied)
        );
        assert_eq!(
            after(&[resolved(OLD, Deny), ended(false)]),
            Some(Over::Moot)
        );
        assert_eq!(after(&[ended(true)]), Some(Over::Moot));
        let mut r = read();
        let ask = r.ask.as_mut().unwrap();
        ask.questions.push(Question {
            header: String::new(),
            question: "Which?".into(),
            options: Vec::new(),
            multi_select: false,
            allow_other: true,
        });
        assert!(r.hear(&resolved(OLD, AllowOnce)));
        assert_eq!(r.over.map(Over::words), Some("Answered elsewhere"));
    }
}
