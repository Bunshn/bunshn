//! The thread list. Which threads it has, and how each stands, is `bunshn_client::nav`, as on the
//! desktop.

use std::cmp::Reverse;
use std::collections::HashSet;

use bunshn_client::nav::{Nav, Stand};
use bunshn_client::words::deleted_with;
use bunshn_protocol::{MessageTo, Project, ProjectId, Thread, ThreadId, ThreadStatus, Unsent};

use crate::model::State;

/// One line of the thread list.
#[derive(Debug, PartialEq)]
pub enum ListRow<'a> {
    /// Heads the threads of a project.
    Project(&'a Project),
    /// A new thread, written but not sent.
    Unsent(&'a Unsent),
    /// A main thread, and how it stands with all that is below it; or an archived one.
    Thread(&'a Thread, Stand),
    /// Heads the settled threads, which come after the rest.
    Settled,
    /// Heads the archived threads, which end the list.
    Archived,
}

/// What can be done to a thread of the list, besides opening and renaming it.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Menu {
    /// Whether it is pinned. Only a thread that sits under none can be, else `None`.
    pub pinned: Option<bool>,
    /// Whether it is settled. The main thread of a project never is, and for an archived one that
    /// is past: `None`.
    pub settled: Option<bool>,
    /// Whether it is archived. `None`: it stays, or is busy.
    pub archived: Option<bool>,
    /// What goes with it when it is deleted. `None`: it stays, or is busy.
    pub delete: Option<String>,
    /// It can have a new sub-thread, and be forked.
    pub branch: bool,
}

/// When it was pinned. An archived thread has no place to keep.
pub fn pin(t: &Thread) -> Option<i64> {
    t.pinned_at.filter(|_| !t.archived)
}

/// In the order of the list.
fn sort(mut all: Vec<(&Thread, Stand)>) -> Vec<(&Thread, Stand)> {
    all.sort_by_key(|(t, _)| {
        let pin = (pin(t).is_none(), pin(t));
        (!t.projectless(), pin, Reverse(t.updated_at))
    });
    all
}

impl State {
    /// The orchestrator, then the pinned ones, the oldest pin first, then the new ones that are not
    /// sent yet, then the rest by their last change. With `by_project`, all of that for each
    /// project that has threads. Those that are settled with all below them, and then the archived
    /// ones, come last, only with `settled` and `archived`: without it, their heading says that
    /// there are any.
    pub fn list(&self, by_project: bool, settled: bool, archived: bool) -> Vec<ListRow<'_>> {
        let nav = Nav::new(&self.threads, &self.projects);
        let mains = nav
            .mains()
            .iter()
            .filter_map(|t| Some((*t, nav.stand(&t.id)?)));
        let (kept, done): (Vec<_>, Vec<_>) = mains.partition(|(_, s)| s.open);
        let roots = sort(kept);
        let new = |u: &&Unsent| {
            !matches!(u.to, MessageTo::Thread(_) | MessageTo::Answer(..))
                && !(u.text.trim().is_empty() && self.attached(&u.to).is_empty())
        };
        let mut unsent: Vec<&Unsent> = self.unsent.values().filter(new).collect();
        let waits = self.outgoing.iter();
        let waits: Vec<_> = waits
            .filter(|w| !unsent.iter().any(|u| u.to == w.to))
            .collect();
        unsent.extend(waits);
        // Always in the same order.
        unsent.sort_by_cached_key(|u| format!("{:?}", u.to));
        let part = |project: Option<&Project>| {
            let its = |id: &ProjectId| project.is_none_or(|p| p.id == *id);
            // A project's main thread leads its group.
            let main = |t: &Thread| project.is_some_and(|p| p.default_thread_id == t.id);
            let mut first: Vec<(&Thread, Stand)> = roots.clone();
            first.retain(|(t, _)| its(&t.project_id));
            first.sort_by_key(|(t, _)| !main(t));
            let stays =
                |(t, _): &&(&Thread, Stand)| main(t) || t.projectless() || t.pinned_at.is_some();
            let rest = first.split_off(first.iter().take_while(stays).count());
            let thread = |(t, s)| ListRow::Thread(t, s);
            let mut rows: Vec<ListRow> = first.into_iter().map(thread).collect();
            let mine = |u: &&&Unsent| self.project_of(&u.to).is_some_and(its);
            rows.extend(unsent.iter().filter(mine).map(|u| ListRow::Unsent(u)));
            rows.extend(rest.into_iter().map(thread));
            rows
        };
        let mut rows = Vec::new();
        if by_project {
            let global = roots.iter().filter(|(t, _)| t.projectless());
            rows.extend(global.map(|(t, s)| ListRow::Thread(t, *s)));
            for p in &self.projects {
                let its = part(Some(p));
                if !its.is_empty() {
                    rows.push(ListRow::Project(p));
                    rows.extend(its);
                }
            }
        } else {
            rows = part(None);
        }
        // Each has a row of its own, also one that was below another.
        let old = self.threads.iter().filter(|t| t.archived);
        let alone = Stand {
            status: ThreadStatus::Idle,
            asks: 0,
            open: false,
        };
        let old = old.map(|t| (t, alone)).collect();
        let ends = [
            (ListRow::Settled, done, settled),
            (ListRow::Archived, old, archived),
        ];
        for (head, its, shown) in ends {
            if its.is_empty() {
                continue;
            }
            rows.push(head);
            if shown {
                rows.extend(sort(its).into_iter().map(|(t, s)| ListRow::Thread(t, s)));
            }
        }
        rows
    }

    /// `id` and what is settled and archived with it.
    fn with(&self, id: &ThreadId) -> Vec<&Thread> {
        let one = bunshn_protocol::one_main(&self.projects);
        bunshn_protocol::settled_with(&self.threads, one, id)
    }

    /// The threads that work among `id` and what is settled with it.
    pub fn working_with(&self, id: &ThreadId) -> Vec<ThreadId> {
        let all = self.with(id).into_iter();
        all.filter(|t| !t.archived && t.status == ThreadStatus::Working)
            .map(|t| t.id.clone())
            .collect()
    }

    /// It or one under it works, or waits for the user.
    fn busy(&self, id: &ThreadId) -> bool {
        let (mut next, mut seen) = (vec![id], HashSet::new());
        while let Some(id) = next.pop() {
            if !seen.insert(id) {
                continue;
            }
            if self
                .thread(id)
                .is_some_and(|t| t.status != ThreadStatus::Idle)
            {
                return true;
            }
            let kids = self
                .threads
                .iter()
                .filter(|k| k.parent_id.as_ref() == Some(id));
            next.extend(kids.map(|k| &k.id));
        }
        false
    }

    /// What the desktop offers for a thread when the mouse is over it.
    pub fn menu(&self, id: &ThreadId) -> Option<Menu> {
        let t = self.thread(id)?;
        let root = Nav::new(&self.threads, &self.projects).is_main(id);
        let project = self.projects.iter().find(|p| p.default_thread_id == *id);
        let main = project.is_some() || t.projectless() && t.parent_id.is_none();
        // Archived ones go too.
        let goes = !main && !self.busy(id);
        // The fork of a main thread stays.
        let idle = |t: &&Thread| t.status == ThreadStatus::Idle;
        let rests = !main && self.with(id).iter().all(idle);
        Some(Menu {
            pinned: root.then_some(t.pinned_at.is_some()),
            settled: (!main && !t.archived).then_some(t.settled_at.is_some()),
            archived: (t.archived || rests).then_some(t.archived),
            delete: goes.then(|| deleted_with(&self.threads, id)),
            branch: !t.archived,
        })
    }

    /// The project with this id; without one, the project last worked in.
    pub fn project_for_new(&self, id: Option<&str>) -> Option<&Project> {
        let find = |id: &str| self.projects.iter().find(|p| p.id.0 == id);
        if let Some(id) = id {
            return find(id);
        }
        let its = self.threads.iter().filter(|t| !t.archived);
        let last = its
            .filter(|t| !t.projectless())
            .max_by_key(|t| t.updated_at);
        last.and_then(|t| find(&t.project_id.0))
            .or(self.projects.first())
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{
        ChildOf, Event, ORCHESTRATOR_PROJECT, Snapshot, ThreadOrigin, Workspace,
    };

    use super::*;
    use crate::model::tests::{project, thread, tid};

    /// "[project]", "(unsent)", and threads as "title (asking)".
    fn lines(s: &State, by_project: bool) -> Vec<String> {
        words(s.list(by_project, false, false))
    }

    fn words(rows: Vec<ListRow>) -> Vec<String> {
        let line = |row| match row {
            ListRow::Project(p) => format!("[{}]", p.name),
            ListRow::Unsent(u) => format!("({})", u.text),
            ListRow::Settled => "[settled]".to_owned(),
            ListRow::Archived => "[archived]".to_owned(),
            ListRow::Thread(thread, s) => match s.asks {
                0 => thread.title.clone(),
                n => format!("{} ({n})", thread.title),
            },
        };
        rows.into_iter().map(line).collect()
    }

    fn state(projects: Vec<Project>, threads: Vec<Thread>) -> State {
        let mut s = State::default();
        s.apply_snapshot(Snapshot {
            projects,
            threads,
            ..Default::default()
        });
        s
    }

    fn write(s: &mut State, to: MessageTo, text: &str) {
        s.put(Unsent {
            text: text.into(),
            ..Unsent::nothing(to)
        });
    }

    fn pinned(id: &str, project: &str, updated_at: i64, pinned_at: i64) -> Thread {
        let pinned_at = Some(pinned_at);
        Thread {
            pinned_at,
            ..thread(id, project, updated_at)
        }
    }

    /// One that an agent started.
    fn under(parent: &str, t: Thread) -> Thread {
        let parent_id = Some(tid(parent));
        let origin = Some(ThreadOrigin::Agent);
        Thread {
            parent_id,
            origin,
            ..t
        }
    }

    #[test]
    fn pins_stay_on_top_and_what_is_not_sent_comes_next() {
        let gone = Thread {
            archived: true,
            ..thread("gone", "p1", 9)
        };
        let mut main = project("p1", "Alpha");
        main.default_thread_id = tid("old");
        let mut s = state(
            vec![main, project("p2", "zeta"), project("p3", "empty")],
            vec![
                thread("old", "p1", 1),
                thread("new", "p1", 5),
                gone,
                thread("z", "p2", 6),
                pinned("late", "p2", 8, 20),
                pinned("early", "p1", 2, 10),
                thread("orchestrator", ORCHESTRATOR_PROJECT, 3),
            ],
        );
        let spawn = |id| MessageTo::Child(ChildOf::Spawn(tid(id)));
        write(&mut s, MessageTo::New(ProjectId("p1".into())), "first");
        write(&mut s, spawn("z"), "sub");
        // Shown in its own thread, sent, and of a thread that is not there.
        write(&mut s, MessageTo::Thread(tid("z")), "more");
        write(&mut s, spawn("new"), " ");
        write(&mut s, spawn("lost"), "lost");
        let new = |id| s.project_for_new(id).map(|p| &*p.name);
        assert_eq!([new(None), new(Some("p3"))], [Some("zeta"), Some("empty")]);
        // The first thread of all can be started here too.
        let fresh = state(vec![project("p1", "Alpha")], vec![]);
        assert!(lines(&fresh, false).is_empty() && fresh.project_for_new(None).is_some());
        let top = ["orchestrator", "early", "late"];
        let flat = lines(&s, false);
        assert_eq!(flat[..3], top);
        let rest = ["(sub)", "(first)", "z", "new", "old", "[archived]"];
        assert_eq!(flat[3..], rest);
        assert_eq!(
            lines(&s, true),
            [
                "orchestrator",
                "[Alpha]",
                "old",
                "early",
                "(first)",
                "new",
                "[zeta]",
                "late",
                "(sub)",
                "z",
                "[archived]"
            ]
        );
        s.apply_event(Event::ThreadDeleted {
            thread_id: tid("z"),
        });
        assert!(!lines(&s, false).contains(&"(sub)".to_owned()));
    }

    #[test]
    fn only_main_threads_are_listed_with_what_is_below_them() {
        let asks = |t| Thread {
            status: ThreadStatus::NeedsYou,
            ..t
        };
        let mut one = project("one", "One");
        (one.single_thread, one.default_thread_id) = (true, tid("main"));
        let mut s = state(
            vec![one, project("p", "P")],
            vec![
                thread("a", "p", 9),
                under("a", thread("a1", "p", 2)),
                asks(under("a1", thread("deep", "p", 1))),
                thread("main", "one", 8),
                under("main", thread("work", "one", 7)),
                under("work", thread("part", "one", 6)),
            ],
        );
        let all = ["[One]", "main", "work", "[P]", "a (1)"];
        assert_eq!(lines(&s, true), all);
        // A settled one stays while one below it is not, and nothing else is listed for it.
        for id in ["a", "a1"] {
            let t = s.thread(&tid(id)).unwrap().clone();
            s.apply_event(Event::ThreadUpdated(settled(t)));
        }
        assert_eq!(lines(&s, true), all);
        s.apply_event(Event::ThreadDeleted {
            thread_id: tid("deep"),
        });
        assert_eq!(lines(&s, true), ["[One]", "main", "work", "[settled]"]);
    }

    /// As the desktop's list: no thread is lost, and none that waits is quiet.
    #[test]
    fn every_thread_is_reached_from_one_row() {
        for seed in 0..400 {
            let (threads, projects) = bunshn_client::nav::many(seed);
            let s = state(projects, threads);
            let nav = Nav::new(&s.threads, &s.projects);
            for by_project in [false, true] {
                let rows = s.list(by_project, false, false);
                for t in s.threads.iter().filter(|t| !t.archived) {
                    let main = nav.main(&t.id).unwrap();
                    let its = rows.iter().filter_map(|r| match r {
                        ListRow::Thread(r, stand) if r.id == main.id => Some(stand),
                        _ => None,
                    });
                    let its: Vec<_> = its.collect();
                    let waits = bunshn_client::asks::waits(t);
                    let listed = t.settled_at.is_none() || waits;
                    assert!(
                        its.len() == 1 || !listed && its.is_empty(),
                        "{seed} {}",
                        t.id.0
                    );
                    if waits {
                        assert_eq!(its[0].status, ThreadStatus::NeedsYou);
                        assert!(main.id == t.id || its[0].asks > 0, "{seed} {}", t.id.0);
                    }
                }
            }
        }
    }

    #[test]
    fn archived_threads_end_the_list() {
        let archived = |t| Thread {
            archived: true,
            ..t
        };
        let mut s = state(
            vec![project("p", "P")],
            vec![
                // Its pin counts again when it is restored.
                archived(pinned("old", "p", 5, 1)),
                archived(under("old", thread("kid", "p", 4))),
                archived(under("here", thread("done", "p", 6))),
                thread("here", "p", 1),
            ],
        );
        let all = |s: &State| words(s.list(false, false, true));
        assert_eq!(lines(&s, false), ["here", "[archived]"]);
        assert_eq!(all(&s), ["here", "[archived]", "done", "old", "kid"]);
        let gone = ["old", "kid", "done"].map(|id| Event::ThreadDeleted { thread_id: tid(id) });
        gone.into_iter().for_each(|e| s.apply_event(e));
        assert_eq!(all(&s), ["here"]);
    }

    fn settled(t: Thread) -> Thread {
        let settled_at = Some(3);
        Thread { settled_at, ..t }
    }

    #[test]
    fn settled_threads_leave_the_list_and_can_be_viewed() {
        let mut s = state(
            vec![project("p", "P"), project("q", "Q")],
            vec![
                thread("here", "p", 9),
                settled(pinned("done", "p", 8, 1)),
                settled(under("here", thread("kid", "p", 7))),
                settled(thread("only", "q", 6)),
                Thread {
                    archived: true,
                    ..settled(thread("old", "p", 5))
                },
            ],
        );
        let all = |s: &State| words(s.list(false, true, false));
        assert_eq!(lines(&s, false), ["here", "[settled]", "[archived]"]);
        // A project with only settled threads has no heading.
        let grouped = ["[P]", "here", "[settled]", "[archived]"];
        assert_eq!(lines(&s, true), grouped);
        let viewed = ["here", "[settled]", "done", "only", "[archived]"];
        assert_eq!(all(&s), viewed);
        // Reopened.
        s.apply_event(Event::ThreadUpdated(thread("only", "q", 6)));
        assert_eq!(
            lines(&s, false),
            ["here", "only", "[settled]", "[archived]"]
        );
    }

    #[test]
    fn a_settled_fork_has_its_place_at_the_end() {
        let mut fork = settled(under("a", thread("fork", "p", 2)));
        fork.origin = Some(ThreadOrigin::Fork);
        let kid = settled(under("fork", thread("kid", "p", 1)));
        let s = state(
            vec![project("p", "P")],
            vec![thread("a", "p", 9), fork, kid],
        );
        let all = words(s.list(false, true, false));
        assert_eq!(all, ["a", "[settled]", "fork"]);
    }

    #[test]
    fn a_thread_offers_what_the_desktop_does() {
        let mut p = project("p", "P");
        p.default_thread_id = tid("main");
        let mut done = pinned("done", "p", 5, 1);
        done.settled_at = Some(3);
        let mut tree = under("done", thread("tree", "p", 4));
        tree.archived = true;
        tree.workspace = Workspace::Worktree {
            path: "w".into(),
            branch: "b".into(),
        };
        let mut busy = under("top", thread("busy", "p", 2));
        busy.status = ThreadStatus::Working;
        let threads = vec![
            thread("main", "p", 9),
            thread("orchestrator", ORCHESTRATOR_PROJECT, 8),
            done,
            tree,
            thread("top", "p", 3),
            busy,
        ];
        let s = state(vec![p], threads);
        let menu = |id| {
            let m = s.menu(&tid(id)).unwrap();
            (m.pinned, m.settled, m.archived, m.delete.is_some())
        };
        let (yes, no) = (Some(true), Some(false));
        assert_eq!(menu("main"), (no, None, None, false));
        assert_eq!(menu("orchestrator"), (no, None, None, false));
        assert_eq!(menu("done"), (yes, yes, no, true));
        assert_eq!(menu("tree"), (None, None, yes, true));
        // One under it works.
        assert_eq!(menu("top"), (no, no, None, false));
        assert_eq!(menu("busy"), (None, no, None, false));
        let lost = s.menu(&tid("done")).unwrap().delete.unwrap();
        assert!(lost.contains("its 1 sub-thread are") && lost.contains("worktree and branch"));
        assert_eq!(s.menu(&tid("gone")), None);
    }
}
