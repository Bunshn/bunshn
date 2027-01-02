//! Which threads the navigation lists and what each row stands for, the same in every Bunshn app.
//!
//! The list has the main threads (`bunshn_protocol::is_main`). All else is below one of them, and is
//! read and answered in its Sub-threads tool. So each thread has exactly one place in the list. The
//! main threads that a project's only main thread, or the orchestrator, started are in its
//! Sub-threads tool too ([`Nav::tool`]).

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use bunshn_protocol::{Project, ProjectId, Thread, ThreadId, ThreadStatus, is_main, one_main};

use crate::asks::waits;

/// How a main thread stands, with all that is in its Sub-threads tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stand {
    /// The most urgent state of all.
    pub status: ThreadStatus,
    /// So many below it wait for the user.
    pub asks: u32,
    /// One of them is not settled, or works or asks all the same: it is in the list.
    pub open: bool,
}

/// How the threads of a list hang together, worked out once for each change of it: places in the
/// list, so that an app can keep it. Archived threads count for nothing.
#[derive(Debug, Default)]
pub struct Shape {
    by: HashMap<ThreadId, usize>,
    /// The main thread of each thread; its own, if it is one. `None`: it counts for nothing.
    main: Vec<Option<usize>>,
    /// Of each thread those right under it, the newest first: those in the Sub-threads tool.
    below: Vec<Vec<usize>>,
    /// The main threads that a project's only main thread, or the orchestrator, started.
    started: Vec<Vec<usize>>,
    /// Of each main thread.
    stands: Vec<Option<Stand>>,
    /// In the order they came.
    mains: Vec<usize>,
    /// Some thread waits for the user.
    waits: bool,
}

/// The threads of a list with their [`Shape`].
#[derive(Clone)]
pub struct Nav<'a> {
    threads: &'a [Thread],
    shape: Rc<Shape>,
}

fn urgent(s: ThreadStatus) -> u8 {
    match s {
        ThreadStatus::NeedsYou => 2,
        ThreadStatus::Working => 1,
        ThreadStatus::Idle => 0,
    }
}

impl Shape {
    /// `hides`: threads that the list is without.
    pub fn new(threads: &[Thread], projects: &[Project], hides: impl Fn(&Thread) -> bool) -> Self {
        let counts = |t: &&Thread| !t.archived && !hides(t);
        let all = || threads.iter().enumerate().filter(|(_, t)| counts(t));
        let by: HashMap<&ThreadId, usize> = all().map(|(at, t)| (&t.id, at)).collect();
        // With one id twice, the last counts.
        let all = || all().filter(|(at, t)| by[&t.id] == *at);
        let up = |at: usize| by.get(threads[at].parent_id.as_ref()?).copied();
        let one = one_main(projects);
        let none = || vec![Vec::new(); threads.len()];
        let mut shape = Self {
            main: vec![None; threads.len()],
            below: none(),
            started: none(),
            stands: vec![None; threads.len()],
            ..Self::default()
        };
        for (at, t) in all() {
            if is_main(t, |id| by.get(id).map(|at| &threads[*at]), &one) {
                shape.main[at] = Some(at);
            }
        }
        for (from, _) in all() {
            let (mut way, mut at) = (Vec::new(), from);
            let top = loop {
                if let Some(top) = shape.main[at] {
                    break top;
                }
                // A server may say anything. What sits in a circle is below nothing.
                if way.contains(&at) {
                    break at;
                }
                way.push(at);
                match up(at) {
                    Some(up) => at = up,
                    None => break at,
                }
            };
            for at in way.into_iter().chain([top]) {
                shape.main[at] = Some(top);
            }
        }
        for (at, t) in all() {
            let main = shape.main[at].unwrap_or(at);
            if main == at {
                shape.mains.push(at);
            }
            if let Some(up) = up(at) {
                if main != at {
                    shape.below[up].push(at);
                } else if t.origin != Some(bunshn_protocol::ThreadOrigin::Fork) {
                    shape.started[up].push(at);
                }
            }
            let stand = shape.stands[main].get_or_insert(Stand {
                status: ThreadStatus::Idle,
                asks: 0,
                open: false,
            });
            if urgent(t.status) > urgent(stand.status) {
                stand.status = t.status;
            }
            stand.asks += u32::from(main != at && waits(t));
            stand.open |= t.settled_at.is_none() || t.status != ThreadStatus::Idle;
            shape.waits |= waits(t);
        }
        for kids in &mut shape.below {
            kids.sort_by_key(|at| Reverse(threads[*at].created_at));
        }
        shape.by = by.into_iter().map(|(id, at)| (id.clone(), at)).collect();
        shape
    }
}

impl<'a> Nav<'a> {
    pub fn new(threads: &'a [Thread], projects: &[Project]) -> Self {
        Self::with(threads, Rc::new(Shape::new(threads, projects, |_| false)))
    }

    /// `shape`: that of just these `threads`.
    pub fn with(threads: &'a [Thread], shape: Rc<Shape>) -> Self {
        debug_assert_eq!(threads.len(), shape.main.len());
        Self { threads, shape }
    }

    fn at(&self, id: &ThreadId) -> Option<usize> {
        self.shape.by.get(id).copied()
    }

    pub fn mains(&self) -> Vec<&'a Thread> {
        let mains = self.shape.mains.iter();
        mains.map(|at| &self.threads[*at]).collect()
    }

    /// The main thread that `id` is, or is below.
    pub fn main(&self, id: &ThreadId) -> Option<&'a Thread> {
        Some(&self.threads[self.shape.main[self.at(id)?]?])
    }

    pub fn is_main(&self, id: &ThreadId) -> bool {
        self.main(id).is_some_and(|t| t.id == *id)
    }

    /// How a main thread stands.
    pub fn stand(&self, main: &ThreadId) -> Option<Stand> {
        self.shape.stands[self.at(main)?]
    }

    /// What is below the chat `top`, each with how deep it is, a thread before those under it.
    pub fn below(&self, top: &ThreadId) -> Vec<(usize, &'a Thread)> {
        self.tree(top, false)
    }

    /// What the Sub-threads tool has beside the chat `top`: [`Nav::below`], and the threads with
    /// rows of their own that `top` started, with what is below those.
    pub fn tool(&self, top: &ThreadId) -> Vec<(usize, &'a Thread)> {
        self.tree(top, true)
    }

    fn tree(&self, top: &ThreadId, started: bool) -> Vec<(usize, &'a Thread)> {
        let Some(top) = self.at(top) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut seen = HashSet::from([top]);
        let kids = |at: usize| self.shape.below[at].iter().copied().rev();
        let mut first: Vec<usize> = kids(top).collect();
        if started {
            first.extend(&self.shape.started[top]);
            // The oldest first, as the others.
            first.sort_by_key(|at| self.threads[*at].created_at);
        }
        let mut next: Vec<(usize, usize)> = first.into_iter().map(|at| (0, at)).collect();
        while let Some((depth, at)) = next.pop() {
            if seen.insert(at) {
                out.push((depth, &self.threads[at]));
                next.extend(kids(at).map(|at| (depth + 1, at)));
            }
        }
        out
    }

    /// Whose marks (a failed turn, a limit, a goal that waits) the row of `id` has: its own, and
    /// those of what is below it and not put away.
    pub fn marked(&self, id: &ThreadId) -> Vec<&'a Thread> {
        // An archived one is in no place, and has its own mark still.
        let own = self.at(id).map(|at| &self.threads[at]);
        let own = own.or_else(|| self.threads.iter().find(|t| t.id == *id));
        let below = self.below(id).into_iter().map(|(_, t)| t);
        let below = below.filter(|t| t.settled_at.is_none());
        own.into_iter().chain(below).collect()
    }

    /// Some thread of the list waits for the user.
    pub fn any_waits(&self) -> bool {
        self.shape.waits
    }

    /// The threads whose requests the chat `top` shows: those below it that wait for the user.
    /// A project's only main thread and the orchestrator show also those of the threads they
    /// started. A fork of a main thread asks for itself.
    pub fn waiting(&self, top: &ThreadId) -> Vec<&'a Thread> {
        let mut out: Vec<&Thread> = Vec::new();
        let Some(top) = self.at(top).filter(|_| self.shape.waits) else {
            return out;
        };
        let (mut next, mut seen) = (vec![top], HashSet::new());
        while let Some(from) = next.pop() {
            if !seen.insert(from) {
                continue;
            }
            for of in [&self.shape.below, &self.shape.started] {
                for at in &of[from] {
                    let t = &self.threads[*at];
                    if waits(t) && *at != top {
                        out.push(t);
                    }
                    next.push(*at);
                }
            }
        }
        out
    }

    /// Whether the chat `top` shows what the thread `id` asks: the rule of [`Nav::waiting`].
    pub fn hears(&self, top: &ThreadId, id: &ThreadId) -> bool {
        let (mut at, mut way) = (id, HashSet::new());
        while let Some(t) = self.at(at).filter(|_| way.insert(at)) {
            let t = &self.threads[t];
            let fork = t.origin == Some(bunshn_protocol::ThreadOrigin::Fork);
            match &t.parent_id {
                Some(up) if !(fork && self.is_main(at)) => at = up,
                _ => return false,
            }
            if at == top {
                return self.at(top).is_some();
            }
        }
        false
    }

    /// How many threads wait of those listed with a project: its main threads, and what is below.
    pub fn asking_in(&self, project: &ProjectId) -> u32 {
        let all = self.threads.iter().zip(&self.shape.main);
        let its = |main: usize| self.threads[main].project_id == *project;
        all.filter(|(t, main)| waits(t) && main.is_some_and(its))
            .count() as u32
    }
}

/// Many trees of threads, for the tests of both apps: every state, forks, settled, archived and
/// pinned ones, side chats, projects with one main thread and with many, and the orchestrator.
#[doc(hidden)]
pub fn many(seed: u64) -> (Vec<Thread>, Vec<Project>) {
    use bunshn_protocol::{
        ORCHESTRATOR_PROJECT, PermissionMode, Provider, ThreadOrigin, Workspace,
    };
    let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut roll = move |n: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x % n
    };
    let thread = |id: String, project: &str| Thread {
        title: id.clone(),
        id: ThreadId(id),
        project_id: ProjectId(project.into()),
        pinned_at: None,
        unread_at: None,
        created_at: 0,
        updated_at: 0,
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
    };
    let projects = ["one", "many"].map(|id| Project {
        id: ProjectId(id.into()),
        path: format!("/{id}"),
        name: id.into(),
        default_thread_id: ThreadId(format!("main-{id}")),
        single_thread: id == "one",
        folders: Vec::new(),
        steering: String::new(),
        actions: Vec::new(),
        setup: Default::default(),
        update_method: Default::default(),
    });
    let mut all = vec![
        thread("main-one".into(), "one"),
        thread("main-many".into(), "many"),
        thread("orchestrator".into(), ORCHESTRATOR_PROJECT),
    ];
    for n in 0..4 + roll(28) {
        let project = ["one", "many"][roll(2) as usize];
        let mut t = thread(format!("n{n}"), project);
        t.created_at = n as i64 + 1;
        t.updated_at = roll(1000) as i64;
        if roll(5) > 0 {
            let up = &all[roll(all.len() as u64) as usize];
            t.parent_id = Some(up.id.clone());
            t.origin = Some(match roll(6) {
                0 | 1 => ThreadOrigin::Fork,
                2 => ThreadOrigin::Side,
                3 => ThreadOrigin::Spawn,
                _ => ThreadOrigin::Agent,
            });
            if !up.projectless() {
                t.project_id = up.project_id.clone();
            }
        }
        t.status = match roll(5) {
            0 => ThreadStatus::NeedsYou,
            1 => ThreadStatus::Working,
            _ => ThreadStatus::Idle,
        };
        t.settled_at = (roll(3) == 0).then_some(5);
        t.pinned_at = (roll(8) == 0).then_some(roll(50) as i64);
        t.archived = roll(10) == 0;
        all.push(t);
    }
    (all, projects.into())
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{ThreadOrigin, settled_with};

    use super::*;

    fn id(s: &str) -> ThreadId {
        ThreadId(s.into())
    }

    /// The threads of `many`, as "name < parent origin"; all in the project `one`.
    fn tree(project: usize, lines: &[(&str, &str, Option<ThreadOrigin>)]) -> Vec<Thread> {
        let (all, projects) = many(0);
        let of = |(name, up, origin): &(&str, &str, Option<ThreadOrigin>)| Thread {
            id: id(name),
            project_id: projects[project].id.clone(),
            parent_id: (!up.is_empty()).then(|| id(up)),
            origin: *origin,
            ..all[0].clone()
        };
        let mut out = vec![all[2].clone()];
        out.extend(lines.iter().map(of));
        out
    }

    fn names(list: &[&Thread]) -> Vec<String> {
        let mut out: Vec<_> = list.iter().map(|t| t.id.0.clone()).collect();
        out.sort();
        out
    }

    /// An archived thread has a row with what was below it gone, and its own mark.
    #[test]
    fn a_row_has_its_own_mark_and_those_below_that_are_not_put_away() {
        let (_, projects) = many(0);
        let mut all = tree(0, &[("a", "", None), ("b", "a", None), ("c", "b", None)]);
        let marks = |all: &[Thread]| names(&Nav::new(all, &projects).marked(&id("a")));
        assert_eq!(marks(&all), ["a", "b", "c"]);
        all.iter_mut().find(|t| t.id == id("b")).unwrap().settled_at = Some(1);
        assert_eq!(marks(&all), ["a", "c"]);
        all.iter_mut().for_each(|t| t.archived = true);
        assert_eq!(marks(&all), ["a"]);
    }

    /// No thread is lost, and none that waits is quiet.
    #[test]
    fn every_thread_has_one_place_and_what_asks_raises_its_main_thread() {
        for seed in 0..1000 {
            let (all, projects) = many(seed);
            let nav = Nav::new(&all, &projects);
            let tools: Vec<_> = nav.mains().iter().map(|m| nav.below(&m.id)).collect();
            for t in all.iter().filter(|t| !t.archived) {
                let listed = nav.mains().iter().filter(|m| m.id == t.id).count();
                let inside = tools.iter().flatten().filter(|(_, k)| k.id == t.id).count();
                assert_eq!(listed + inside, 1, "{seed}: {}", t.id.0);
                let main = nav.main(&t.id).unwrap();
                let stand = nav.stand(&main.id).unwrap();
                if t.settled_at.is_none() {
                    assert!(stand.open, "{seed}: {}", t.id.0);
                }
                if waits(t) {
                    assert!(stand.open, "{seed}: {}", t.id.0);
                    assert_eq!(stand.status, ThreadStatus::NeedsYou, "{seed}: {}", t.id.0);
                    let said =
                        main.id == t.id || nav.waiting(&main.id).iter().any(|w| w.id == t.id);
                    assert!(said, "{seed}: {}", t.id.0);
                }
                for top in all.iter().filter(|top| !top.archived && top.id != t.id) {
                    let shown = nav.waiting(&top.id).iter().any(|w| w.id == t.id);
                    let at = format!("{seed}: {} in {}", t.id.0, top.id.0);
                    assert_eq!(shown, waits(t) && nav.hears(&top.id, &t.id), "{at}");
                }
                // A fork stays at the level of its original.
                let up = t.parent_id.as_ref().and_then(|up| nav.main(up));
                if let Some(up) = up.filter(|_| t.origin == Some(ThreadOrigin::Fork)) {
                    let original = t.parent_id.as_ref().unwrap();
                    assert!(match nav.is_main(original) {
                        true => main.id == t.id,
                        false => main.id == up.id,
                    });
                }
            }
            // Settling one takes what its tool has, and no other main thread.
            for m in nav.mains() {
                let orchestrates = m.projectless() && m.parent_id.is_none();
                if orchestrates || one_main(&projects)(&m.id) {
                    continue;
                }
                let mut with = settled_with(&all, one_main(&projects), &m.id);
                with.retain(|t| !t.archived && t.id != m.id);
                // What is below an archived one stands by itself, and is settled along all the same.
                with.retain(|t| nav.main(&t.id).unwrap().id == m.id);
                let tool: Vec<_> = nav.below(&m.id).into_iter().map(|(_, t)| t).collect();
                assert_eq!(names(&with), names(&tool), "{seed}: {}", m.id.0);
            }
        }
    }

    #[test]
    fn what_the_only_main_thread_starts_is_listed_and_no_deeper() {
        use ThreadOrigin::{Agent, Fork, Side};
        let lines = |main| {
            [
                (main, "", None),
                ("work", main, Some(Agent)),
                ("part", "work", Some(Agent)),
                ("part-fork", "part", Some(Fork)),
                ("work-fork", "work", Some(Fork)),
                ("side", main, Some(Side)),
            ]
        };
        let (_, projects) = many(0);
        let of = |project, main| {
            let all = tree(project, &lines(main));
            let nav = Nav::new(&all, &projects);
            (
                names(&nav.mains()),
                nav.below(&id("work"))
                    .iter()
                    .map(|(d, t)| format!("{d} {}", t.id.0))
                    .collect::<Vec<_>>(),
            )
        };
        let (mains, below) = of(0, "main-one");
        assert_eq!(mains, ["main-one", "orchestrator", "work", "work-fork"]);
        assert_eq!(below, ["0 part", "1 part-fork"]);
        // Where a project has many, only they are.
        assert_eq!(of(1, "main-many").0, ["main-many", "orchestrator"]);
        // The orchestrator starts main threads too.
        assert!(of(1, "x").0.contains(&"x".to_owned()));
        let all = tree(
            1,
            &[
                ("o1", "orchestrator", Some(Agent)),
                ("o2", "o1", Some(Agent)),
            ],
        );
        assert_eq!(
            names(&Nav::new(&all, &projects).mains()),
            ["o1", "orchestrator"]
        );
    }

    #[test]
    fn the_tool_also_has_what_the_chat_started() {
        use ThreadOrigin::{Agent, Fork};
        let (_, projects) = many(0);
        let of = |project: usize, main| {
            let mut all = tree(
                project,
                &[
                    (main, "", None),
                    ("work", main, Some(Agent)),
                    ("part", "work", Some(Agent)),
                    ("fork", main, Some(Fork)),
                ],
            );
            all.iter_mut()
                .for_each(|t| t.archived = t.id == id("orchestrator"));
            let nav = Nav::new(&all, &projects);
            let list = nav.tool(&id(main)).into_iter();
            list.map(|(d, t)| format!("{d} {}", t.id.0))
                .collect::<Vec<_>>()
        };
        assert_eq!(of(0, "main-one"), ["0 work", "1 part"]);
        // An ordinary thread: what is below it, its fork having a row of its own.
        assert_eq!(of(1, "main-many"), ["0 work", "1 part"]);
    }

    #[test]
    fn a_settled_thread_is_not_kept_by_its_unsettled_fork() {
        use ThreadOrigin::{Agent, Fork};
        let mut all = tree(
            1,
            &[
                ("a", "", None),
                ("fork", "a", Some(Fork)),
                ("sub", "a", Some(Agent)),
            ],
        );
        let (_, projects) = many(0);
        let open = |all: &[Thread], of: &str| Nav::new(all, &projects).stand(&id(of)).unwrap().open;
        all[1].settled_at = Some(1);
        all[3].settled_at = Some(1);
        assert!(!open(&all, "a") && open(&all, "fork"));
        // A sub-thread that is not settled has no other place.
        all[3].settled_at = None;
        assert!(open(&all, "a"));
    }

    #[test]
    fn a_request_shows_up_to_the_thread_that_started_the_work() {
        use ThreadOrigin::{Agent, Fork};
        let mut all = tree(
            0,
            &[
                ("main-one", "", None),
                ("work", "main-one", Some(Agent)),
                ("part", "work", Some(Agent)),
                ("fork", "work", Some(Fork)),
            ],
        );
        all[3].status = ThreadStatus::NeedsYou;
        all[4].status = ThreadStatus::NeedsYou;
        let (_, projects) = many(0);
        let nav = Nav::new(&all, &projects);
        assert_eq!(names(&nav.waiting(&id("main-one"))), ["part"]);
        assert_eq!(names(&nav.waiting(&id("work"))), ["part"]);
        assert_eq!(nav.stand(&id("work")).unwrap().asks, 1);
        // The row that it has itself is the one that moves.
        assert_eq!(
            nav.stand(&id("main-one")).unwrap().status,
            ThreadStatus::Idle
        );
        assert_eq!(nav.asking_in(&projects[0].id), 2);
    }

    #[test]
    fn a_circle_and_a_lost_parent_hide_nothing() {
        use ThreadOrigin::Agent;
        let all = tree(
            1,
            &[
                ("a", "b", Some(Agent)),
                ("b", "a", Some(Agent)),
                ("c", "b", Some(Agent)),
                ("d", "gone", Some(Agent)),
            ],
        );
        let nav = Nav::new(&all, &[]);
        let tools = nav.mains().into_iter().map(|m| nav.below(&m.id).len());
        assert_eq!(nav.mains().len() + tools.sum::<usize>(), all.len());
        assert!(nav.is_main(&id("d")));
    }
}
