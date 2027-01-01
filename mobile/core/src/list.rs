//! The thread list, by the rules of the desktop's sidebar (`bunshn-desktop` `sidebar.rs`): keep
//! the two the same. Which sub-threads show is `bunshn_client::listed`.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use bunshn_client::asks::waits;
use bunshn_client::listed::{Listed, has_row};
use bunshn_client::words::deleted_with;
use bunshn_client::workers::is_worker;
use bunshn_protocol::{MessageTo, Project, ProjectId, Thread, ThreadId, ThreadStatus, Unsent};

use crate::model::State;

/// One line of the thread list.
#[derive(Debug, PartialEq)]
pub enum ListRow<'a> {
    /// Heads the threads of a project.
    Project(&'a Project),
    /// A new thread, written but not sent.
    Unsent(&'a Unsent),
    Thread {
        thread: &'a Thread,
        /// How many threads it sits under.
        depth: u32,
        /// Threads under it that are left out, as none of them has news.
        folded: u32,
    },
    /// Under the threads that a thread `of` has listed: how many more are finished.
    Finished {
        of: &'a Thread,
        depth: u32,
        count: u32,
    },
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
    /// The project it is the main thread of, for `Core::show_above`.
    pub project: Option<String>,
}

/// When it was pinned. An archived thread has no place to keep.
pub fn pin(t: &Thread) -> Option<i64> {
    t.pinned_at.filter(|_| !t.archived)
}

/// Some threads, by what sits under what.
struct Forest<'a>(Vec<&'a Thread>);

impl<'a> Forest<'a> {
    fn under(&self, t: &Thread) -> Vec<&'a Thread> {
        let its = |k: &&&Thread| k.parent_id.as_ref() == Some(&t.id);
        let mut kids: Vec<_> = self.0.iter().filter(its).copied().collect();
        kids.sort_by_key(|k| Reverse(k.updated_at));
        kids
    }

    /// Threads that sit under none, in the order of the list: the orchestrator, then the pinned
    /// ones, the oldest pin first, then the rest by their last change.
    fn roots(&self) -> Vec<&'a Thread> {
        let listed = |id| self.0.iter().any(|t| Some(&t.id) == id);
        let mut roots = self.0.clone();
        roots.retain(|t| !listed(t.parent_id.as_ref()));
        roots.sort_by_key(|t| {
            let pin = (pin(t).is_none(), pin(t));
            (!t.projectless(), pin, Reverse(t.updated_at))
        });
        roots
    }

    /// All that sits under it.
    fn desc(&self, t: &Thread) -> Vec<&'a Thread> {
        let kids = self.under(t).into_iter();
        kids.flat_map(|k| std::iter::once(k).chain(self.desc(k)))
            .collect()
    }

    fn busy(&self, t: &Thread) -> bool {
        t.status != ThreadStatus::Idle || self.under(t).into_iter().any(|k| self.busy(k))
    }

    fn below(&self, t: &Thread) -> u32 {
        self.under(t).into_iter().map(|k| 1 + self.below(k)).sum()
    }

    /// `listed`: what shows under a thread. Without it, all do while one of them is busy.
    fn tree(
        &self,
        thread: &'a Thread,
        depth: u32,
        listed: Option<&Listed>,
        out: &mut Vec<ListRow<'a>>,
    ) {
        let mut kids = self.under(thread);
        let open = match listed {
            Some(l) => {
                kids.retain(|k| l.shows(k));
                !kids.is_empty()
            }
            None => kids.iter().any(|k| self.busy(k)),
        };
        let folded = if open { 0 } else { self.below(thread) };
        out.push(ListRow::Thread {
            thread,
            depth,
            folded,
        });
        if open {
            let kids = kids.into_iter();
            kids.for_each(|k| self.tree(k, depth + 1, listed, out));
        }
        let listed = listed.filter(|_| open && has_row(thread, depth == 0));
        let count = listed.map_or(0, |l| l.finished(&thread.id) as u32);
        if count > 0 {
            let (of, depth) = (thread, depth + 1);
            out.push(ListRow::Finished { of, depth, count });
        }
    }
}

impl State {
    /// The threads that keep their place at the top, the new ones that are not sent yet, then the
    /// rest, newest first. Under a thread are the sub-threads that `Listed` shows and how many more are
    /// finished; without any that shows, they are only counted. With `by_project`, all of that for each project that has threads.
    /// Settled threads leave the list, unless they or one under them ask something, or one under
    /// them is not settled. They, but for those under a thread that is listed, and then the
    /// archived ones come last, only with `settled` and `archived`: without it, their heading says
    /// that there are any.
    pub fn list(&self, by_project: bool, settled: bool, archived: bool) -> Vec<ListRow<'_>> {
        let all = self.listed();
        let open = |t: &&Thread| {
            // One that asks something is not done, whatever the user said before.
            let stays = |t: &Thread| t.settled_at.is_none() || waits(t);
            stays(t) || all.desc(t).into_iter().any(stays)
        };
        let (kept, done): (Vec<_>, Vec<_>) = all.0.iter().copied().partition(open);
        let listed = Listed::new(&self.threads, self.open_thread().map(|t| &t.id));
        // Those that work for a thread of the list are in its Work list, or show while they are open.
        let mut kids = HashMap::<_, Vec<&Thread>>::new();
        for t in done.iter().filter(|t| is_worker(t)) {
            kids.entry(t.parent_id.as_ref()).or_default().push(t);
        }
        let mut next: Vec<&ThreadId> = kept.iter().map(|t| &t.id).collect();
        let mut below = HashSet::new();
        while let Some(up) = next.pop() {
            let its = kids.remove(&Some(up)).unwrap_or_default();
            next.extend(its.iter().map(|t| &t.id));
            below.extend(its.iter().map(|t| &t.id));
        }
        let (back, done): (Vec<_>, Vec<_>) =
            (done.into_iter()).partition(|t| below.contains(&t.id));
        let shown = back.into_iter().filter(|t| listed.shows(t));
        let forest = Forest(kept.into_iter().chain(shown).collect());
        let listed = Some(&listed);
        let roots = forest.roots();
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
            let mut first: Vec<&Thread> = roots.clone();
            first.retain(|t| its(&t.project_id));
            first.sort_by_key(|t| !main(t));
            let stays = |t: &&&Thread| main(t) || t.projectless() || t.pinned_at.is_some();
            let rest = first.split_off(first.iter().take_while(stays).count());
            let mut rows = Vec::new();
            first
                .iter()
                .for_each(|t| forest.tree(t, 0, listed, &mut rows));
            let mine = |u: &&&Unsent| self.project_of(&u.to).is_some_and(its);
            rows.extend(unsent.iter().filter(mine).map(|u| ListRow::Unsent(u)));
            rest.iter()
                .for_each(|t| forest.tree(t, 0, listed, &mut rows));
            rows
        };
        let mut rows = Vec::new();
        if by_project {
            let global = roots.iter().filter(|t| t.projectless());
            global.for_each(|t| forest.tree(t, 0, listed, &mut rows));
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
        let old = Forest(self.threads.iter().filter(|t| t.archived).collect());
        let ends = [
            (ListRow::Settled, Forest(done), settled),
            (ListRow::Archived, old, archived),
        ];
        for (head, its, shown) in ends {
            if its.0.is_empty() {
                continue;
            }
            rows.push(head);
            if shown {
                let roots = its.roots().into_iter();
                roots.for_each(|t| its.tree(t, 0, None, &mut rows));
            }
        }
        rows
    }

    fn listed(&self) -> Forest<'_> {
        Forest(self.threads.iter().filter(|t| !t.archived).collect())
    }

    /// The threads that work among `id` and what is settled with it.
    pub fn working_with(&self, id: &ThreadId) -> Vec<ThreadId> {
        let default = |id: &ThreadId| self.projects.iter().any(|p| &p.default_thread_id == id);
        let all = bunshn_protocol::settled_with(&self.threads, default, id).into_iter();
        all.filter(|t| !t.archived && t.status == ThreadStatus::Working)
            .map(|t| t.id.clone())
            .collect()
    }

    /// What the desktop offers for a thread when the mouse is over it.
    pub fn menu(&self, id: &ThreadId) -> Option<Menu> {
        let t = self.thread(id)?;
        let root = self.listed().roots().iter().any(|r| r.id == *id);
        let project = self.projects.iter().find(|p| p.default_thread_id == *id);
        let main = project.is_some() || t.projectless() && t.parent_id.is_none();
        // Archived ones go too.
        let all = Forest(self.threads.iter().collect());
        let goes = !main && !all.busy(t);
        Some(Menu {
            pinned: root.then_some(t.pinned_at.is_some()),
            settled: (!main && !t.archived).then_some(t.settled_at.is_some()),
            archived: (t.archived || goes).then_some(t.archived),
            delete: goes.then(|| deleted_with(&self.threads, id)),
            branch: !t.archived,
            project: project.map(|p| p.id.0.clone()),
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

    /// "[project]", "(unsent)", and threads as "  title +folded".
    fn lines(s: &State, by_project: bool) -> Vec<String> {
        words(s.list(by_project, false, false))
    }

    fn words(rows: Vec<ListRow>) -> Vec<String> {
        let line = |row| match row {
            ListRow::Project(p) => format!("[{}]", p.name),
            ListRow::Unsent(u) => format!("({})", u.text),
            ListRow::Settled => "[settled]".to_owned(),
            ListRow::Archived => "[archived]".to_owned(),
            ListRow::Finished { depth, count, .. } => {
                format!("{}{count} finished", "  ".repeat(depth as usize))
            }
            ListRow::Thread {
                thread,
                depth,
                folded,
            } => {
                let more = match folded {
                    0 => String::new(),
                    n => format!(" +{n}"),
                };
                format!("{}{}{more}", "  ".repeat(depth as usize), thread.title)
            }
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
    fn sub_threads_are_listed_until_they_are_settled() {
        let threads = vec![
            thread("a", "p", 9),
            under("a", thread("a1", "p", 2)),
            under("a", thread("a2", "p", 3)),
            under("a1", thread("deep", "p", 1)),
            // Its parent is archived: it stands on its own.
            Thread {
                archived: true,
                ..thread("old", "p", 8)
            },
            under("old", thread("left", "p", 7)),
        ];
        let mut s = state(vec![project("p", "P")], threads);
        let all = ["a", "  a2", "  a1", "    deep", "left", "[archived]"];
        assert_eq!(lines(&s, false), all);
        // A settled one is counted.
        let done = settled(under("a", thread("a2", "p", 3)));
        s.apply_event(Event::ThreadUpdated(done));
        let open = [
            "a",
            "  a1",
            "    deep",
            "  1 finished",
            "left",
            "[archived]",
        ];
        assert_eq!(lines(&s, false), open);
        // Its place is that row, not the settled ones at the end.
        assert_eq!(words(s.list(false, true, false)), open);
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
        assert_eq!(all(&s), ["here", "[archived]", "done", "old +1"]);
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
    fn a_settled_parent_stays_while_one_under_it_is_not() {
        let s = state(
            vec![project("p", "P")],
            vec![
                settled(thread("a", "p", 9)),
                settled(under("a", thread("a1", "p", 2))),
                under("a1", thread("deep", "p", 1)),
                settled(under("a", thread("a2", "p", 3))),
            ],
        );
        let shown = ["a", "  a1", "    deep", "  1 finished"];
        assert_eq!(lines(&s, false), shown);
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
        assert_eq!(all, ["a", "[settled]", "fork +1"]);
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
        // Only the main thread of a project has the project's switch.
        let project = |id| s.menu(&tid(id)).unwrap().project;
        assert_eq!(project("main").as_deref(), Some("p"));
        assert_eq!((project("orchestrator"), project("top")), (None, None));
    }
}
