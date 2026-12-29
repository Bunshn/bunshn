//! What a thread runs with beside its model: effort and the harness's extra mode, the lists of
//! models that say which of them a model has, the defaults new threads start with, and what was
//! pasted into a message box.

use std::path::PathBuf;

use async_channel::{Receiver, Sender};
use bunshn_client::choices::{effort_label, effort_parts, harness_key};
use bunshn_protocol::{
    ChildOf, ExtraMode, HarnessModel, MessageTo, ProjectId, Provider, Request, Response, RunsWith,
    Thread, ThreadId, Unsent,
};
use gpui_kit::{AppContext as _, Context};

use crate::BunshnApp;
use crate::env::Env;
use crate::net::{Cmd, Reply};

/// What one `NotTyped` takes: so many texts, and so many bytes in all.
pub(crate) const MAX_PASTED: (usize, usize) = (64, 1 << 20);

/// `texts` as one `NotTyped` takes them: the last ones merged if there are too many, the longest
/// cut after a whole sentence if there is too much.
pub(crate) fn pasted_bounded(mut texts: Vec<String>) -> Vec<String> {
    let (count, bytes) = MAX_PASTED;
    texts.retain(|t| !t.trim().is_empty());
    if texts.len() > count {
        let rest = texts.split_off(count - 1).join("\n");
        texts.push(rest);
    }
    loop {
        let total: usize = texts.iter().map(String::len).sum();
        let Some(longest) = texts.iter_mut().max_by_key(|t| t.len()) else {
            return texts;
        };
        if total <= bytes {
            return texts;
        }
        let mut end = longest.len().saturating_sub(total - bytes);
        while !longest.is_char_boundary(end) {
            end -= 1;
        }
        let sentence = longest[..end].rfind(['.', '!', '?', '\n']);
        longest.truncate(sentence.map_or(end, |at| at + 1));
    }
}

impl Env {
    /// The harness's models as that server listed them.
    pub(crate) fn list(&self, p: Provider) -> Option<&[HarnessModel]> {
        let (_, list) = self.lists.iter().find(|(x, _)| *x == p)?;
        list.as_deref()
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
            if let Ok(Ok(Response::HarnessModels(list))) = rx.recv().await {
                this.update(cx, |app, cx| {
                    let slot = app.env_mut(&env_id);
                    let slot = slot.and_then(|e| e.lists.iter_mut().find(|(x, _)| *x == p));
                    if let Some(slot) = slot {
                        slot.1 = Some(list);
                        cx.notify();
                    }
                })
                .ok();
            }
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
    pub(crate) fn extra_now(&self) -> bool {
        match &self.draft {
            Some(d) => d.extra,
            None => self.selected_thread().is_some_and(|t| self.thread_extra(t)),
        }
    }

    /// A side chat only reads: it has no extra mode.
    fn side_now(&self) -> bool {
        match &self.draft {
            Some(d) => matches!(d.child, Some(ChildOf::Side(_))),
            None => self.selected_thread().is_some_and(crate::flow::is_side),
        }
    }

    /// The extra mode the composer offers: that of the model, where the server knows of it.
    pub(crate) fn extra_switch(&self) -> Option<ExtraMode> {
        let view = self.cview()?;
        let env = self.env_of_project(&view.project_id);
        env.runs.get().filter(|_| !self.side_now())?;
        env.model(view.provider, view.model.as_deref())?
            .extra
            .clone()
    }

    pub(crate) fn set_extra(&mut self, on: bool, cx: &mut Context<Self>) {
        let announced = self.cview().is_some_and(|v| {
            let env = self.env_of_project(&v.project_id);
            env.runs.get().is_some()
        });
        if !announced {
            return;
        }
        if let Some(d) = &mut self.draft {
            d.extra = on;
            let to = d.to();
            self.draft_extras.insert(to, on);
            cx.notify();
        } else if let Some(t) = self.selected_thread() {
            let thread_id = t.id.clone();
            self.fire(Request::SetThreadExtra { thread_id, on }, cx);
        }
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
        *texts = pasted_bounded(std::mem::take(texts));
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
        let Some(texts) = self.pasted.remove(to) else {
            return;
        };
        let env = self.env_of_project(&project);
        let rx = env.dispatch(Request::NotTyped {
            texts: texts.clone(),
        });
        let to = to.clone();
        cx.spawn(async move |this, cx| {
            let told = match rx {
                Some(rx) => matches!(rx.recv().await, Ok(Ok(_))),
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
        let draft = self.draft.as_ref().filter(|d| d.to() == u.to);
        let want = match draft {
            Some(d) => d.extra,
            None => self.draft_extras.get(&u.to).copied().unwrap_or_default(),
        };
        let inherited =
            parent.is_some_and(|p| p.provider == setup.provider && self.thread_extra(p));
        if want == inherited {
            return None;
        }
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
