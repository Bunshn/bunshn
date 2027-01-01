//! What a thread runs with beside its model: effort and the harness's extra mode, the lists of
//! models that say which of them a model has, the defaults new threads start with, and what was
//! pasted into a message box.

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use async_channel::{Receiver, Sender};
use bunshn_client::choices::{effort_label, effort_parts, harness_key};
use bunshn_protocol::{
    ChildOf, ExtraMode, HarnessModel, MessageTo, ProjectId, Provider, Request, Response, RunsWith,
    Thread, ThreadId, Unsent,
};
use gpui_kit::{AppContext as _, Context};

use crate::BunshnApp;
use crate::env::Env;
use crate::msgbox::Seat;
use crate::net::{Cmd, Reply};

/// How long a list that did not come is not asked for again.
const RETRY: Duration = Duration::from_secs(30);

/// What one `NotTyped` takes: so many texts, and so many bytes in all.
pub(crate) const MAX_PASTED: (usize, usize) = (64, 1 << 20);

/// Nothing is cut or put together: a part that is lost would count as typed. Over the limit the
/// server refuses, so one text more than it takes says all.
fn keep_bounded(texts: &mut Vec<String>) {
    texts.retain(|t| !t.trim().is_empty());
    let over = texts.len().saturating_sub(MAX_PASTED.0 + 1);
    texts.drain(..over);
}

impl Env {
    /// The harness's models as that server listed them.
    pub(crate) fn list(&self, p: Provider) -> Option<&[HarnessModel]> {
        let (_, list) = self.lists.iter().find(|(x, _)| *x == p)?;
        list.as_deref()
    }

    /// Forget the lists that did not come a while ago, so that they are asked for again.
    pub(crate) fn retry_lists(&mut self) {
        let lists = &mut self.lists;
        self.failed.retain(|(p, when)| {
            let wait = when.elapsed() < RETRY;
            if !wait {
                lists.retain(|(x, _)| x != p);
            }
            wait
        });
    }

    /// What is known of a model; `None` for `id` is the harness's default one.
    pub(crate) fn model(&self, p: Provider, id: Option<&str>) -> Option<&HarnessModel> {
        let default = || {
            let (_, model, _) = self.defaults.iter().find(|(x, ..)| *x == p)?;
            model.as_ref().map(|m| m.id.as_str())
        };
        let id = id.or_else(default)?;
        self.list(p)?.iter().find(|m| m.id == id)
    }

    /// What the selector says after the model: the effort that will run, and the extra mode.
    pub(crate) fn run_parts(
        &self,
        p: Provider,
        model: Option<&str>,
        effort: Option<bunshn_protocol::Effort>,
        extra: bool,
    ) -> Vec<String> {
        if let Some(m) = self.model(p, model) {
            return effort_parts(Some(m), effort, extra);
        }
        // Not listed: what the harness runs says nothing of another model, but an older server
        // never says more.
        let default = model.is_none() || self.runs.get().is_none();
        let its = || self.default_effort(p).filter(|_| default);
        let effort = effort.map(|e| effort_label(Some(e)).to_owned());
        effort.or_else(its).into_iter().collect()
    }
}

/// Send `req` on one connection and wait for its answer; `None` if that is lost.
async fn ask(cmds: &Sender<Cmd>, req: Request) -> Option<Reply> {
    let (reply, rx) = async_channel::bounded(1);
    cmds.try_send(Cmd { req, reply }).ok()?;
    rx.recv().await.ok()
}

/// The title of a thread that begins with `text`, as the server makes it.
fn title(text: &str) -> String {
    let text = bunshn_client::review::brief(text);
    let line = text.lines().map(str::trim).find(|l| !l.is_empty());
    let line = line.unwrap_or("Attached files");
    match line.char_indices().nth(60) {
        Some((i, _)) => format!("{}\u{2026}", &line[..i]),
        None => line.to_owned(),
    }
}

impl BunshnApp {
    /// [`Self::fetch_list`] after this frame.
    pub(crate) fn ask_list(&self, env_id: &str, p: Provider, cx: &mut Context<Self>) {
        let Some(e) = self.env(env_id) else { return };
        if e.runs.get().is_none() || e.lists.iter().any(|(x, _)| *x == p) {
            return;
        }
        let env_id = env_id.to_owned();
        let this = cx.entity();
        cx.defer(move |cx| this.update(cx, |app, cx| app.fetch_list(&env_id, p, cx)));
    }

    /// Ask that computer for the harness's models, once per connection.
    pub(crate) fn fetch_list(&mut self, env: &str, p: Provider, cx: &mut Context<Self>) {
        let env_id = env.to_owned();
        let Some(e) = self.env_mut(&env_id) else {
            return;
        };
        let asked = e.lists.iter().any(|(x, _)| *x == p);
        if asked || !e.connected() || e.runs.get().is_none() || e.has(p) != Some(true) {
            return;
        }
        let Some(rx) = e.dispatch(Request::HarnessModels { provider: p }) else {
            return;
        };
        e.lists.push((p, None));
        cx.spawn(async move |this, cx| {
            let answer = rx.recv().await;
            this.update(cx, |app, cx| {
                let Some(e) = app.env_mut(&env_id) else {
                    return;
                };
                let Ok(Ok(Response::HarnessModels(list))) = answer else {
                    e.failed.push((p, Instant::now()));
                    return;
                };
                if let Some(slot) = e.lists.iter_mut().find(|(x, _)| *x == p) {
                    slot.1 = Some(list);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Your defaults for new threads of a harness, from Settings.
    pub(crate) fn user_runs(&self, provider: Provider) -> RunsWith {
        let key = harness_key(provider);
        RunsWith {
            provider,
            model: self.settings.default_models.get(key).cloned(),
            effort: self.settings.default_efforts.get(key).copied(),
            extra: self.settings.default_extras.contains(key),
        }
    }

    /// What the project's settings say its new threads run on.
    pub(crate) fn project_runs(&self, project: &ProjectId) -> Option<&RunsWith> {
        let runs = self.env_of_project(project).runs.get()?;
        let its = runs.projects.iter().find(|(p, _)| p == project)?;
        Some(&its.1)
    }

    /// What a new thread of `project` starts with: its default, else yours for the harness used
    /// last.
    pub(crate) fn fresh_runs(&self, project: &ProjectId) -> RunsWith {
        let offered = self.enabled_providers(None);
        let has = |p| offered.iter().any(|(_, x)| *x == p);
        if let Some(runs) = self.project_runs(project).filter(|r| has(r.provider)) {
            return runs.clone();
        }
        let last = self.last_provider;
        let first = offered.first().map(|(_, p)| *p);
        self.user_runs(if has(last) {
            last
        } else {
            first.unwrap_or(last)
        })
    }

    /// Whether the extra mode is on in the thread's own setting.
    pub(crate) fn thread_extra(&self, t: &Thread) -> bool {
        let runs = self.env_of_project(&t.project_id).runs.get();
        runs.is_some_and(|r| r.extra.contains(&t.id))
    }

    /// The switch of the draft or the open thread.
    pub(crate) fn extra_now(&self, seat: &Seat) -> bool {
        match &self.draft {
            Some(d) if *seat == Seat::Main => d.extra,
            _ => self.seat_thread(seat).is_some_and(|t| self.thread_extra(t)),
        }
    }

    /// A side chat only reads: it has no extra mode.
    pub(crate) fn side_now(&self, seat: &Seat) -> bool {
        match &self.draft {
            Some(d) if *seat == Seat::Main => matches!(d.child, Some(ChildOf::Side(_))),
            _ => self.seat_thread(seat).is_some_and(crate::flow::is_side),
        }
    }

    /// The extra mode the composer offers: that of the model, where the server knows of it.
    pub(crate) fn extra_switch(&self, seat: &Seat) -> Option<ExtraMode> {
        let view = self.cview_of(seat)?;
        let env = self.env_of_project(&view.project_id);
        env.runs.get().filter(|_| !self.side_now(seat))?;
        env.model(view.provider, view.model.as_deref())?
            .extra
            .clone()
    }

    pub(crate) fn set_extra(&mut self, seat: &Seat, on: bool, cx: &mut Context<Self>) {
        let announced = self.cview_of(seat).is_some_and(|v| {
            let env = self.env_of_project(&v.project_id);
            env.runs.get().is_some()
        });
        if !announced {
            return;
        }
        if *seat == Seat::Main
            && let Some(d) = &mut self.draft
        {
            d.extra = on;
            self.keep_extra();
            cx.notify();
        } else if let Some(t) = self.seat_thread(seat) {
            let thread_id = t.id.clone();
            self.fire(Request::SetThreadExtra { thread_id, on }, cx);
        }
    }

    /// Keep the open draft's switch on this computer, for a start after this one.
    pub(crate) fn keep_extra(&mut self) {
        let Some(d) = &self.draft else { return };
        let (to, on) = (d.to(), d.extra);
        if self.settings.draft_extras.contains(&to) == on {
            return;
        }
        match on {
            true => self.settings.draft_extras.push(to),
            false => self.settings.draft_extras.retain(|t| *t != to),
        }
        self.write_settings();
    }

    /// Give a thread another harness, then your defaults for it.
    pub(crate) fn switch_thread(
        &mut self,
        thread_id: ThreadId,
        provider: Provider,
        model: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.last_provider = provider;
        let mine = self.user_runs(provider);
        let req = Request::SetThreadProvider {
            thread_id: thread_id.clone(),
            provider,
            model,
        };
        self.request(req, cx, move |app, reply, cx| {
            if !matches!(reply, Some(Ok(_))) {
                return app.on_reply(reply, cx);
            }
            if mine.effort.is_some() {
                let thread_id = thread_id.clone();
                let effort = mine.effort;
                app.fire(Request::SetThreadEffort { thread_id, effort }, cx);
            }
            let thread = app.threads.iter().find(|t| t.id == thread_id);
            let announced =
                thread.is_some_and(|t| app.env_of_project(&t.project_id).runs.get().is_some());
            if mine.extra && announced {
                app.fire(
                    Request::SetThreadExtra {
                        thread_id,
                        on: true,
                    },
                    cx,
                );
            }
        });
    }

    /// Keep what was pasted into a message box until that is sent.
    pub(crate) fn remember_paste(&mut self, to: &MessageTo, text: String) {
        let texts = self.pasted.entry(to.clone()).or_default();
        texts.push(text);
        keep_bounded(texts);
    }

    /// A box got `text` from storage or from another device, which does not say what of it was
    /// pasted: none of it counts as typed.
    pub(crate) fn came_back(&mut self, to: &MessageTo, text: &str) {
        let (typed, _) = bunshn_client::review::split(text);
        if typed.trim().is_empty() {
            return;
        }
        let texts = self.came.entry(to.clone()).or_default();
        // Typed there a moment further: the longer text says it all.
        texts.retain(|t| !typed.starts_with(t.as_str()));
        texts.push(typed);
        keep_bounded(texts);
    }

    /// Tell the server what was pasted into the box of `to`, before the message goes.
    pub(crate) fn tell_pasted(&mut self, to: &MessageTo, cx: &mut Context<Self>) {
        let project = match to {
            MessageTo::New(project) => Some(project.clone()),
            to => {
                let thread = self.threads.iter().find(|t| Some(&t.id) == to.thread());
                thread.map(|t| t.project_id.clone())
            }
        };
        let Some(project) = project else {
            return;
        };
        if self.env_of_project(&project).runs.get().is_none() {
            return;
        }
        let mut texts = self.pasted.remove(to).unwrap_or_default();
        texts.extend(self.came.remove(to).unwrap_or_default());
        if texts.is_empty() {
            return;
        }
        let env = self.env_of_project(&project);
        let rx = env.dispatch(Request::NotTyped {
            texts: texts.clone(),
        });
        let to = to.clone();
        let bytes: usize = texts.iter().map(String::len).sum();
        let over = texts.len() > MAX_PASTED.0 || bytes > MAX_PASTED.1;
        cx.spawn(async move |this, cx| {
            let told = match rx {
                // Over the limit it is refused, and the message after it grants nothing: that
                // is what was wanted, so it is neither an error nor to be told again.
                Some(rx) => matches!(rx.recv().await, Ok(answer) if over || answer.is_ok()),
                None => false,
            };
            if !told {
                // The message comes back to its box, and goes again.
                this.update(cx, |app, _| {
                    for text in texts {
                        app.remember_paste(&to, text);
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// The extra switch of a new thread, where it is not what the server would give it.
    pub(crate) fn extra_for(&self, u: &Unsent) -> Option<bool> {
        let setup = u.setup.as_ref()?;
        let parent = match &u.to {
            MessageTo::New(_) => None,
            MessageTo::Child(ChildOf::Spawn(id) | ChildOf::Fork(id, _)) => {
                Some(self.threads.iter().find(|t| &t.id == id)?)
            }
            _ => return None,
        };
        let draft = self.draft.as_ref().filter(|d| d.to() == u.to);
        let want = match draft {
            Some(d) => d.extra,
            None => self.settings.draft_extras.contains(&u.to),
        };
        let inherited =
            parent.is_some_and(|p| p.provider == setup.provider && self.thread_extra(p));
        (want != inherited).then_some(want)
    }

    /// A new thread whose extra switch is not what the server would give it: `StartThread` cannot
    /// say it, so its steps are taken here, one by one, with the switch before the first prompt.
    /// `None`: `StartThread` will do. The answer is the made thread, as that one's.
    pub(crate) fn start_in_steps(
        &self,
        u: &Unsent,
        cx: &mut Context<Self>,
    ) -> Option<Receiver<Reply>> {
        let setup = u.setup.clone()?;
        let (project, parent) = match &u.to {
            MessageTo::New(project) => (project.clone(), None),
            MessageTo::Child(ChildOf::Spawn(id) | ChildOf::Fork(id, _)) => {
                let parent = self.threads.iter().find(|t| &t.id == id)?;
                (parent.project_id.clone(), Some(parent))
            }
            _ => return None,
        };
        let env = self.env_of_project(&project);
        env.runs.get()?;
        let want = self.extra_for(u)?;
        let parent_branch = parent.and_then(|p| p.branch.clone());
        let named = u.files.iter().filter_map(|f| match &f.at {
            bunshn_protocol::FileAt::Message(path) => Some(PathBuf::from(path)),
            bunshn_protocol::FileAt::Upload(_) => None,
        });
        let title = match u.text.trim() {
            "" if named.count() == 0 && u.files.is_empty() => return None,
            text => title(text),
        };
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
        let cmds = env.cmds.clone();
        let u = u.clone();
        let (done, answer) = async_channel::bounded::<Reply>(1);
        cx.background_spawn(async move {
            let spawned = matches!(first, Request::SpawnThread { .. });
            let t = match ask(&cmds, first).await {
                Some(Ok(Response::Thread(t))) => t,
                Some(other) => {
                    let _ = done.send(other).await;
                    return;
                }
                None => return,
            };
            let id = || t.id.clone();
            let mut steps = Vec::new();
            if t.provider != setup.provider {
                steps.push(Request::SetThreadProvider {
                    thread_id: id(),
                    provider: setup.provider,
                    model: setup.model.clone(),
                });
            }
            if t.model != setup.model || t.permission_mode != setup.permission_mode {
                steps.push(Request::SetThreadOptions {
                    thread_id: id(),
                    model: setup.model.clone(),
                    permission_mode: setup.permission_mode,
                });
            }
            if t.effort != setup.effort || t.provider != setup.provider {
                steps.push(Request::SetThreadEffort {
                    thread_id: id(),
                    effort: setup.effort,
                });
            }
            steps.push(Request::SetThreadExtra {
                thread_id: id(),
                on: want,
            });
            // `SpawnThread` made its own.
            if setup.worktree && !spawned {
                steps.push(Request::CreateWorktree {
                    thread_id: id(),
                    base: setup.base.clone().or(parent_branch),
                });
            }
            let message = Unsent {
                to: MessageTo::Thread(id()),
                setup: None,
                ..u
            };
            steps.push(bunshn_client::unsent::message_request(&message, false));
            for step in steps {
                match ask(&cmds, step).await {
                    Some(Ok(_)) => {}
                    Some(Err(e)) => {
                        // No half-made thread.
                        let _ = ask(&cmds, Request::DeleteThread { thread_id: id() }).await;
                        let _ = done.send(Err(e)).await;
                        return;
                    }
                    None => return,
                }
            }
            let _ = done.send(Ok(Response::Thread(t))).await;
        })
        .detach();
        Some(answer)
    }
}

#[cfg(test)]
mod tests;
