//! A new thread whose extra switch is not what the server would give it: `StartThread` cannot say
//! it, so its steps are taken here one by one, as the desktop does, with the switch before the
//! first prompt. A step that fails deletes the thread.

use std::collections::VecDeque;

use bunshn_client::review::brief;
use bunshn_client::unsent::message_request;
use bunshn_protocol::{ChildOf, MessageTo, Request, Response, Thread, ThreadSetup, Unsent};

use crate::{Inner, Pending, Reply};

pub struct Starting {
    /// The message, as it was taken out of its box.
    pub u: Unsent,
    setup: ThreadSetup,
    extra: bool,
    /// The branch of the parent: what its worktree starts from if none was chosen.
    base: Option<String>,
    made: Option<Thread>,
    left: VecDeque<Request>,
}

/// The title of a thread that begins with `text`, as the server makes it.
fn title(text: &str) -> String {
    let text = brief(text);
    let line = text.lines().map(str::trim).find(|l| !l.is_empty());
    let line = line.unwrap_or("Attached files");
    match line.char_indices().nth(60) {
        Some((i, _)) => format!("{}\u{2026}", &line[..i]),
        None => line.to_owned(),
    }
}

impl Starting {
    /// What is left to do once the thread `t` is made.
    fn steps(&self, t: &Thread) -> VecDeque<Request> {
        let setup = &self.setup;
        let thread_id = || t.id.clone();
        let mut steps = VecDeque::new();
        let other = t.provider != setup.provider;
        if other {
            steps.push_back(Request::SetThreadProvider {
                thread_id: thread_id(),
                provider: setup.provider,
                model: setup.model.clone(),
            });
        }
        if t.model != setup.model || t.permission_mode != setup.permission_mode {
            steps.push_back(Request::SetThreadOptions {
                thread_id: thread_id(),
                model: setup.model.clone(),
                permission_mode: setup.permission_mode,
            });
        }
        // A switch of harness cleared it.
        if t.effort != setup.effort || other {
            steps.push_back(Request::SetThreadEffort {
                thread_id: thread_id(),
                effort: setup.effort,
            });
        }
        steps.push_back(Request::SetThreadExtra {
            thread_id: thread_id(),
            on: self.extra,
        });
        // `SpawnThread` made its own.
        if setup.worktree && !matches!(self.u.to, MessageTo::Child(ChildOf::Spawn(_))) {
            steps.push_back(Request::CreateWorktree {
                thread_id: thread_id(),
                base: setup.base.clone().or_else(|| self.base.clone()),
            });
        }
        let message = Unsent {
            to: MessageTo::Thread(thread_id()),
            setup: None,
            ..self.u.clone()
        };
        steps.push_back(message_request(&message, false));
        steps
    }
}

impl Inner {
    /// Send the first message of a new thread step by step, if its switch needs that. False:
    /// `StartThread` will do.
    pub(crate) fn start_in_steps(&mut self, u: &Unsent) -> bool {
        let Some(first) = self.first_step(u) else {
            return false;
        };
        let (first, starting) = first;
        self.request(first, Pending::Starting(Box::new(starting)));
        true
    }

    fn first_step(&self, u: &Unsent) -> Option<(Request, Starting)> {
        let state = &self.state;
        state.offers.runs.get()?;
        let setup = u.setup.clone()?;
        let parent = match &u.to {
            MessageTo::New(_) => None,
            MessageTo::Child(ChildOf::Spawn(id) | ChildOf::Fork(id, _)) => Some(state.thread(id)?),
            _ => return None,
        };
        let extra = state.extra_on(&u.to);
        let inherited =
            parent.is_some_and(|p| p.provider == setup.provider && state.thread_extra(&p.id));
        if extra == inherited {
            return None;
        }
        let title = title(u.text.trim());
        let first = match &u.to {
            MessageTo::New(project_id) => Request::CreateThread {
                project_id: project_id.clone(),
                title,
                provider: setup.provider,
                model: setup.model.clone(),
                permission_mode: setup.permission_mode,
            },
            MessageTo::Child(ChildOf::Spawn(parent_id)) => Request::SpawnThread {
                parent_id: parent_id.clone(),
                title,
                worktree: setup.worktree,
                base: setup.base.clone(),
            },
            MessageTo::Child(ChildOf::Fork(thread_id, before)) => Request::ForkThread {
                thread_id: thread_id.clone(),
                before_user_message: *before,
                title,
            },
            _ => return None,
        };
        let starting = Starting {
            base: parent.and_then(|p| p.branch.clone()),
            u: u.clone(),
            setup,
            extra,
            made: None,
            left: VecDeque::new(),
        };
        Some((first, starting))
    }

    /// The server answered a step.
    pub(crate) fn stepped(&mut self, mut s: Starting, reply: Reply) {
        match reply {
            Ok(answer) => {
                if s.made.is_none() {
                    let Response::Thread(t) = answer else {
                        return self.sent(s.u, None);
                    };
                    s.left = s.steps(&t);
                    s.made = Some(t);
                }
                match s.left.pop_front() {
                    Some(next) => self.request(next, Pending::Starting(Box::new(s))),
                    None => {
                        let made = s.made.map(|t| Ok(Response::Thread(t)));
                        self.sent(s.u, made);
                    }
                }
            }
            Err(e) => {
                // No half-made thread.
                if let Some(t) = s.made {
                    let delete = Request::DeleteThread { thread_id: t.id };
                    self.request(delete, Pending::Other);
                }
                self.sent(s.u, Some(Err(e)));
            }
        }
    }
}
