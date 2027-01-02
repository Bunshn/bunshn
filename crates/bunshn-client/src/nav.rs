//! Which threads the navigation lists and what each row stands for, the same in every Bunshn app.
//!
//! The list has the main threads (`bunshn_protocol::is_main`). All else is below one of them, and is
//! read and answered in its Sub-threads tool. So each thread has exactly one place.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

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

/// The threads of a list, looked at once. Archived threads count for nothing.
pub struct Nav<'a> {
    by: HashMap<&'a ThreadId, &'a Thread>,
    /// The main thread of each thread; its own, if it is one.
    main: HashMap<&'a ThreadId, &'a Thread>,
    /// By the thread above, the newest first: those in the Sub-threads tool.
    below: HashMap<&'a ThreadId, Vec<&'a Thread>>,
    /// The main threads that a project's only main thread, or the orchestrator, started.
    started: HashMap<&'a ThreadId, Vec<&'a Thread>>,
    stands: HashMap<&'a ThreadId, Stand>,
    /// In the order they came.
    mains: Vec<&'a Thread>,
}

fn urgent(s: ThreadStatus) -> u8 {
    match s {
        ThreadStatus::NeedsYou => 2,
        ThreadStatus::Working => 1,
        ThreadStatus::Idle => 0,
    }
}

impl<'a> Nav<'a> {
    pub fn new(threads: impl IntoIterator<Item = &'a Thread>, projects: &[Project]) -> Self {
        let all: Vec<&Thread> = threads.into_iter().filter(|t| !t.archived).collect();
        let by: HashMap<&ThreadId, &Thread> = all.iter().map(|t| (&t.id, *t)).collect();
        let one = one_main(projects);
        let mut main: HashMap<&ThreadId, &Thread> = HashMap::new();
        for t in &all {
            if is_main(t, |id| by.get(id).copied(), &one) {
                main.insert(&t.id, t);
            }
        }
        for t in &all {
            let (mut way, mut at) = (HashSet::new(), *t);
            let top = loop {
                match main.get(&at.id) {
                    Some(top) => break *top,
                    // A server may say anything. What sits in a circle is below nothing.
                    None if !way.insert(&at.id) => break at,
                    None => {}
                }
                match at.parent_id.as_ref().and_then(|up| by.get(up)) {
                    Some(up) => at = up,
                    None => break at,
                }
            };
            main.insert(&top.id, top);
            for id in way {
                main.insert(id, top);
            }
        }
        let mut nav = Self {
            by,
            main,
            below: HashMap::new(),
            started: HashMap::new(),
            stands: HashMap::new(),
            mains: Vec::new(),
        };
        for t in all {
            let main = nav.main[&t.id];
            if main.id == t.id {
                nav.mains.push(t);
            }
            if let Some(up) = &t.parent_id {
                if main.id != t.id {
                    nav.below.entry(up).or_default().push(t);
                } else if t.origin != Some(bunshn_protocol::ThreadOrigin::Fork) {
                    nav.started.entry(up).or_default().push(t);
                }
            }
            let stand = nav.stands.entry(&main.id).or_insert(Stand {
                status: ThreadStatus::Idle,
                asks: 0,
                open: false,
            });
            if urgent(t.status) > urgent(stand.status) {
                stand.status = t.status;
            }
            stand.asks += u32::from(main.id != t.id && waits(t));
            stand.open |= t.settled_at.is_none() || t.status != ThreadStatus::Idle;
        }
        for kids in nav.below.values_mut() {
            kids.sort_by_key(|t| Reverse(t.created_at));
        }
        nav
    }

    pub fn mains(&self) -> &[&'a Thread] {
        &self.mains
    }

    /// The main thread that `id` is, or is below.
    pub fn main(&self, id: &ThreadId) -> Option<&'a Thread> {
        self.main.get(id).copied()
    }

    pub fn is_main(&self, id: &ThreadId) -> bool {
        self.main(id).is_some_and(|t| t.id == *id)
    }

    /// How a main thread stands.
    pub fn stand(&self, main: &ThreadId) -> Option<Stand> {
        self.stands.get(main).copied()
    }

    /// What the Sub-threads tool has beside the chat `top`, each with how deep it is, a thread
    /// before those under it.
    pub fn below(&self, top: &ThreadId) -> Vec<(usize, &'a Thread)> {
        let mut out = Vec::new();
        let mut seen = HashSet::from([top]);
        let mut next: Vec<(usize, &Thread)> = Vec::new();
        let kids = |id: &ThreadId| self.below.get(id).into_iter().flatten().copied().rev();
        next.extend(kids(top).map(|t| (0, t)));
        while let Some((depth, t)) = next.pop() {
            if seen.insert(&t.id) {
                out.push((depth, t));
                next.extend(kids(&t.id).map(|t| (depth + 1, t)));
            }
        }
        out
    }

    /// The threads whose requests the chat `top` shows: those below it that wait for the user.
    /// A project's only main thread and the orchestrator show also those of the threads they
    /// started. A fork of a main thread asks for itself.
    pub fn waiting(&self, top: &ThreadId) -> Vec<&'a Thread> {
        let mut out: Vec<&Thread> = Vec::new();
        let (mut next, mut seen) = (vec![top], HashSet::new());
        while let Some(id) = next.pop() {
            if !seen.insert(id) {
                continue;
            }
            for t in [&self.below, &self.started]
                .into_iter()
                .filter_map(|of| of.get(id))
                .flatten()
            {
                if waits(t) && t.id != *top {
                    out.push(t);
                }
                next.push(&t.id);
            }
        }
        out
    }

    /// Whether the chat `top` shows what the thread `id` asks: the rule of [`Nav::waiting`].
    pub fn hears(&self, top: &ThreadId, id: &ThreadId) -> bool {
        let (mut at, mut way) = (id, HashSet::new());
        while let Some(t) = self.by.get(at).filter(|_| way.insert(at)) {
            let fork = t.origin == Some(bunshn_protocol::ThreadOrigin::Fork);
            match &t.parent_id {
                Some(up) if !(fork && self.is_main(at)) => at = up,
                _ => return false,
            }
            if at == top {
                return self.by.contains_key(top);
            }
        }
        false
    }

    /// How many threads wait of those listed with a project: its main threads, and what is below.
    pub fn asking_in(&self, project: &ProjectId) -> u32 {
        let its = |t: &&&Thread| waits(t) && self.main[&t.id].project_id == *project;
        self.by.values().filter(its).count() as u32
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
                names(nav.mains()),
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
            names(Nav::new(&all, &projects).mains()),
            ["o1", "orchestrator"]
        );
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
        let tools = nav.mains().iter().map(|m| nav.below(&m.id).len());
        assert_eq!(nav.mains().len() + tools.sum::<usize>(), all.len());
        assert!(nav.is_main(&id("d")));
    }
}
