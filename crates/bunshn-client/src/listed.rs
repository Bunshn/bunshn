//! Which sub-threads the thread list shows, the same in every Bunshn app: what goes on, and what
//! the user may have missed. The others are behind one row, which opens the Work list.

use std::collections::{HashMap, HashSet};

use bunshn_protocol::{Thread, ThreadId, ThreadOrigin, ThreadStatus};

use crate::workers::is_worker;

/// The threads of a list, looked at once.
pub struct Listed<'a> {
    /// The sub-threads that show.
    shows: HashSet<&'a ThreadId>,
    kids: HashMap<&'a ThreadId, Vec<&'a Thread>>,
}

/// Whether a sub-thread has a reason of its own to be listed.
fn matters(t: &Thread, open: Option<&ThreadId>) -> bool {
    // The user may be talking to one that is not an agent's.
    let own = t.origin != Some(ThreadOrigin::Agent);
    t.status != ThreadStatus::Idle
        || open == Some(&t.id)
        || t.settled_at.is_none() && (own || t.unread_at.is_some())
}

impl<'a> Listed<'a> {
    /// `open`: the thread on screen. Archived threads count for nothing.
    pub fn new(threads: impl IntoIterator<Item = &'a Thread>, open: Option<&ThreadId>) -> Self {
        let by: HashMap<_, _> = (threads.into_iter())
            .filter(|t| !t.archived)
            .map(|t| (&t.id, t))
            .collect();
        let (mut shows, mut kids) = (HashSet::new(), HashMap::<_, Vec<_>>::new());
        for t in by.values() {
            if let Some(up) = &t.parent_id {
                kids.entry(up).or_default().push(*t);
            }
            // With all that is above it. A server may say anything, also a circle.
            let mut at = matters(t, open).then_some(*t);
            while let Some(t) = at.filter(|t| shows.insert(&t.id)) {
                at = t.parent_id.as_ref().and_then(|up| by.get(up).copied());
            }
        }
        Self { shows, kids }
    }

    /// Whether the sub-thread `t` shows under the thread above it.
    pub fn shows(&self, t: &Thread) -> bool {
        self.shows.contains(&t.id)
    }

    /// How many sub-threads below `top` do not show, at any depth: the row "139 finished". The Work
    /// list of `top` has them all.
    pub fn finished(&self, top: &ThreadId) -> usize {
        let mut seen = HashSet::from([top]);
        let (mut next, mut n) = (vec![top], 0);
        while let Some(up) = next.pop() {
            for t in self.kids.get(up).into_iter().flatten() {
                if is_worker(t) && seen.insert(&t.id) {
                    n += usize::from(!self.shows(t));
                    next.push(&t.id);
                }
            }
        }
        n
    }
}

/// "139 finished".
pub fn row(finished: usize) -> String {
    format!("{finished} finished")
}

/// Whether the row of the finished ones is under `t`: they are in the Work list of the thread they
/// work for, and of the threads that one works for. `root`: nothing is listed above it.
pub fn has_row(t: &Thread, root: bool) -> bool {
    root || !is_worker(t)
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{PermissionMode, ProjectId, Provider, Workspace};

    use super::*;

    /// A sub-thread of `up` that an agent started: finished, read and not settled.
    fn kid(id: &str, up: &str) -> Thread {
        Thread {
            id: ThreadId(id.into()),
            project_id: ProjectId("p".into()),
            title: id.into(),
            pinned_at: None,
            unread_at: None,
            created_at: 0,
            updated_at: 0,
            status: ThreadStatus::Idle,
            provider: Provider::ClaudeCode,
            model: None,
            permission_mode: PermissionMode::Default,
            parent_id: (!up.is_empty()).then(|| ThreadId(up.into())),
            origin: (!up.is_empty()).then_some(ThreadOrigin::Agent),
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

    /// Which of the sub-threads show, and how many are behind the row of "main".
    fn list(mut all: Vec<Thread>, open: Option<&str>) -> (Vec<String>, usize) {
        all.insert(0, kid("main", ""));
        let open = open.map(|id| ThreadId(id.into()));
        let listed = Listed::new(&all, open.as_ref());
        let shown = all[1..].iter().filter(|t| listed.shows(t));
        let shown = shown.map(|t| t.id.0.clone()).collect();
        (shown, listed.finished(&all[0].id))
    }

    fn one(change: impl Fn(&mut Thread)) -> bool {
        let mut t = kid("a", "main");
        change(&mut t);
        let (shown, finished) = list(vec![t], None);
        // Nothing is ever in neither place.
        assert!(shown.len() + finished == 1);
        !shown.is_empty()
    }

    #[test]
    fn what_works_needs_the_user_or_is_new_shows() {
        assert!(!one(|_| {}));
        assert!(one(|t| t.unread_at = Some(1)));
        for status in [ThreadStatus::Working, ThreadStatus::NeedsYou] {
            assert!(one(|t| t.status = status));
            // A new turn brings a settled one back, and so does a question after the turn.
            assert!(one(|t| (t.status, t.settled_at) = (status, Some(1))));
        }
    }

    #[test]
    fn a_settled_one_leaves_unread() {
        assert!(!one(|t| (t.unread_at, t.settled_at) = (Some(1), Some(2))));
    }

    #[test]
    fn what_the_user_may_be_talking_to_stays_until_it_is_settled() {
        assert!(one(|t| t.origin = Some(ThreadOrigin::Spawn)));
        let settled = Some(1);
        assert!(!one(
            |t| (t.origin, t.settled_at) = (Some(ThreadOrigin::Spawn), settled)
        ));
        for origin in [ThreadOrigin::Fork, ThreadOrigin::Side] {
            let mut t = kid("a", "main");
            t.origin = Some(origin);
            assert_eq!(list(vec![t.clone()], None), (vec!["a".into()], 0));
            // The Work list has none of these: the row must not promise it.
            t.settled_at = settled;
            assert_eq!(list(vec![t], None), (vec![], 0));
        }
    }

    #[test]
    fn the_open_one_and_what_is_above_something_shown_stay() {
        let all = || vec![kid("a", "main"), kid("b", "a"), kid("c", "main")];
        assert_eq!(list(all(), None), (vec![], 3));
        assert_eq!(list(all(), Some("b")), (vec!["a".into(), "b".into()], 1));
        let mut works = all();
        works[1].status = ThreadStatus::Working;
        assert_eq!(list(works, None), (vec!["a".into(), "b".into()], 1));
    }

    #[test]
    fn archived_ones_and_a_circle_do_no_harm() {
        let mut gone = kid("gone", "main");
        gone.archived = true;
        assert_eq!(list(vec![gone], None), (vec![], 0));
        let mut circle = vec![kid("a", "b"), kid("b", "a")];
        circle[0].status = ThreadStatus::Working;
        assert_eq!(list(circle, None).0, ["a", "b"]);
    }

    #[test]
    fn the_row_stands_under_the_thread_whose_work_list_has_them() {
        let mut fork = kid("fork", "main");
        assert!(!has_row(&fork, false) && has_row(&fork, true));
        fork.origin = Some(ThreadOrigin::Fork);
        assert!(has_row(&fork, false));
    }
}
