//! What is settled along with a thread, the same for the server and every app.

use std::collections::HashSet;

use crate::{Thread, ThreadId, ThreadOrigin};

/// `top` and the threads below it that are settled with it: all but the forks of a main thread,
/// which are main threads themselves, and what is below those. A main thread has no parent, was
/// started by a project's main thread, or is a fork of a main thread. `default`: whether a thread
/// is a project's main thread.
pub fn settled_with<'a>(
    threads: &'a [Thread],
    default: impl Fn(&ThreadId) -> bool,
    top: &ThreadId,
) -> Vec<&'a Thread> {
    let by = |id: &ThreadId| -> Option<&'a Thread> { threads.iter().find(|t| &t.id == id) };
    let main = |mut t: &'a Thread| {
        // A server may say anything, also a circle.
        for _ in 0..16 {
            let Some(up) = &t.parent_id else {
                return true;
            };
            // The orchestrator is no project's, so no app has it as one's main thread.
            let orchestrator = || by(up).is_some_and(|p| p.projectless() && p.parent_id.is_none());
            if (default(up) || orchestrator()) && t.origin != Some(ThreadOrigin::Side) {
                return true;
            }
            match by(up).filter(|_| t.origin == Some(ThreadOrigin::Fork)) {
                Some(original) => t = original,
                None => break,
            }
        }
        false
    };
    let mut all: Vec<&Thread> = by(top).into_iter().collect();
    let mut seen: HashSet<&ThreadId> = all.iter().map(|t| &t.id).collect();
    let mut next = 0;
    while let Some(&above) = all.get(next) {
        next += 1;
        let forks_stay = main(above);
        for k in threads {
            if k.parent_id.as_ref() == Some(&above.id)
                && !(forks_stay && k.origin == Some(ThreadOrigin::Fork))
                && seen.insert(&k.id)
            {
                all.push(k);
            }
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PermissionMode, ProjectId, Provider, Workspace};

    fn thread(id: &str, up: &str, origin: Option<ThreadOrigin>) -> Thread {
        Thread {
            id: ThreadId(id.into()),
            project_id: ProjectId("p".into()),
            title: id.into(),
            pinned_at: None,
            unread_at: None,
            created_at: 0,
            updated_at: 0,
            status: crate::ThreadStatus::Idle,
            provider: Provider::ClaudeCode,
            model: None,
            permission_mode: PermissionMode::Default,
            parent_id: (!up.is_empty()).then(|| ThreadId(up.into())),
            origin,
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

    #[test]
    fn the_forks_of_a_main_thread_are_left_alone() {
        use ThreadOrigin::{Agent, Fork, Side};
        let all = [
            thread("main", "", None),
            thread("a", "main", Some(Agent)),
            thread("a-fork", "a", Some(Fork)),
            thread("a-fork-kid", "a-fork", Some(Agent)),
            thread("a-fork-fork", "a-fork", Some(Fork)),
            thread("side", "a", Some(Side)),
            thread("sub", "a", Some(Agent)),
            thread("sub-fork", "sub", Some(Fork)),
            thread("top", "", None),
            thread("top-fork", "top", Some(Fork)),
        ];
        let with = |top: &str| {
            let default = |id: &ThreadId| id.0 == "main";
            let mut ids: Vec<&str> = settled_with(&all, default, &ThreadId(top.into()))
                .iter()
                .map(|t| t.id.0.as_str())
                .collect();
            ids.sort();
            ids
        };
        assert_eq!(with("a"), ["a", "side", "sub", "sub-fork"]);
        assert_eq!(with("top"), ["top"]);
        // The fork itself, with what is below it.
        assert_eq!(with("a-fork"), ["a-fork", "a-fork-kid"]);
        assert_eq!(with("sub"), ["sub", "sub-fork"]);
    }

    #[test]
    fn what_the_orchestrator_starts_is_a_main_thread() {
        let mut all = vec![
            thread("o", "", None),
            thread("x", "o", Some(ThreadOrigin::Agent)),
            thread("x-fork", "x", Some(ThreadOrigin::Fork)),
        ];
        all[0].project_id = ProjectId(crate::ORCHESTRATOR_PROJECT.into());
        let with = settled_with(&all, |_| false, &ThreadId("x".into()));
        assert_eq!(with.len(), 1);
    }
}
