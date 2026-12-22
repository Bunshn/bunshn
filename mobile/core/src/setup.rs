//! What a new thread starts with: the choices of the desktop's message box. They are kept with the
//! text, so they too go on from one device to the other.

use bunshn_client::choices::{
    EFFORTS, HARNESSES, LOCAL, MODES, NEW_WORKTREE, default_label, effort_label, effort_word,
    harness_key, harness_name, matches, mode_label, model_list,
};
use bunshn_client::unsent::both;
use bunshn_protocol::{
    ChildOf, HarnessInfo, MessageTo, ModelInfo, PermissionMode, ProjectId, Provider, Request,
    Response, Thread, ThreadId, ThreadSetup, Unsent,
};
use serde_json::{from_str, to_string};

use crate::model::State;
use crate::{Inner, Link, Pending};

/// What a new thread starts with, in words.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Setup {
    /// It may go to another project: it is not for a certain thread.
    pub movable: bool,
    /// "claude", "opencode", "codex" or "grok".
    pub harness: String,
    /// "Claude Code · Opus 5.5 · High".
    pub agent: String,
    pub mode: String,
    pub worktree: bool,
    /// "New worktree from main".
    pub checkout: String,
}

/// A part of the setup that can be changed.
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum Part {
    Project,
    Harness,
    Model,
    Effort,
    Mode,
    /// The project's folder first, then the branches a new worktree can start from.
    Checkout,
}

/// Something to choose for a part: `Core::pick` takes its `id`. That of a harness is as in
/// `Setup::harness`.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Pick {
    pub id: String,
    pub name: String,
    /// It is chosen now.
    pub on: bool,
    /// Not on the computer.
    pub missing: bool,
}

/// What the computer has to choose from, as far as it was asked since it was connected.
#[derive(Default)]
pub struct Offers {
    asked: Vec<Request>,
    harnesses: Option<Vec<HarnessInfo>>,
    models: Vec<(Provider, Vec<ModelInfo>)>,
    /// What each harness runs when nothing is picked.
    defaults: Vec<(Provider, Option<ModelInfo>, Option<String>)>,
    /// Of the repository a thread is in.
    branches: Option<(ThreadId, Vec<String>)>,
}

/// Puts an answer into the offers.
pub type Learn = Box<dyn FnOnce(&mut Offers, Response) + Send>;

impl Offers {
    fn missing(&self, p: Provider) -> bool {
        let its = |h: &HarnessInfo| h.provider == p && h.version.is_some();
        let list = self.harnesses.as_ref();
        list.is_some_and(|list| !list.iter().any(its))
    }

    fn default(&self, p: Provider) -> (Option<&ModelInfo>, Option<&str>) {
        let its = self.defaults.iter().find(|(of, ..)| *of == p);
        its.map_or((None, None), |(_, m, e)| (m.as_ref(), e.as_deref()))
    }

    /// The models of a harness by name; the first is its own choice.
    fn models(&self, p: Provider) -> Vec<(String, Option<String>)> {
        let listed = self
            .models
            .iter()
            .find(|(of, list)| *of == p && !list.is_empty());
        let (model, effort) = self.default(p);
        model_list(
            p,
            listed.map(|(_, list)| &list[..]),
            default_label(model, effort),
        )
    }
}

impl State {
    /// What a thread will start with: as chosen, here or on the computer, else as the desktop
    /// begins one: with the harness and model of the newest thread of its project, or like its
    /// parent. `None` for a thread that needs nothing more.
    pub fn setup(&self, to: &MessageTo) -> Option<ThreadSetup> {
        if let Some(chosen) = self.unsent.get(to).and_then(|u| u.setup.clone()) {
            return Some(chosen);
        }
        let with = |t: &Thread, mode, effort| ThreadSetup {
            provider: t.provider,
            model: t.model.clone(),
            permission_mode: mode,
            effort,
            worktree: false,
            base: None,
        };
        match to {
            MessageTo::Thread(_) => None,
            MessageTo::Child(_) => {
                let t = self.thread(to.thread()?)?;
                Some(with(t, t.permission_mode, t.effort))
            }
            MessageTo::New(id) => {
                let its = self.threads.iter().filter(|t| t.project_id == *id);
                let t = its.max_by_key(|t| (!t.archived, t.updated_at))?;
                Some(with(t, PermissionMode::Default, None))
            }
        }
    }

    /// The harness of a thread, also of one that is still to be made.
    pub fn provider(&self, to: &MessageTo) -> Option<Provider> {
        let made = to.thread().and_then(|id| self.thread(id));
        let new = self.setup(to).map(|s| s.provider);
        new.or(made.map(|t| t.provider))
    }

    /// The thread whose repository a new one starts in: its parent, or the main one of its project.
    fn beside(&self, to: &MessageTo) -> Option<&Thread> {
        let project = self.project_of(to)?;
        let main = self.projects.iter().find(|p| p.id == *project)?;
        self.thread(to.thread().unwrap_or(&main.default_thread_id))
    }

    /// It is for a project, not for a thread: also where a project keeps one main thread, which
    /// all others go under.
    fn movable(&self, to: &MessageTo) -> bool {
        match to {
            MessageTo::Child(ChildOf::Spawn(id)) => {
                let mut projects = self.projects.iter();
                projects.any(|p| p.single_thread && p.default_thread_id == *id)
            }
            to => matches!(to, MessageTo::New(_)),
        }
    }

    /// The setup of the open thread in words, if it is still to be made.
    pub fn shown_setup(&self) -> Option<Setup> {
        let to = self.open.as_ref()?;
        let s = self.setup(to)?;
        let (model, effort) = self.offers.default(s.provider);
        let picked = |id: &String| {
            let list = self.offers.models(s.provider).into_iter();
            let mut its = list.filter(|(_, m)| m.as_ref() == Some(id));
            its.next().map_or(id.clone(), |(name, _)| name)
        };
        let model = match &s.model {
            Some(id) => picked(id),
            None => model.map_or("Default".to_owned(), |m| m.name.clone()),
        };
        let effort = match s.effort {
            Some(e) => Some(effort_label(Some(e)).to_owned()),
            None => effort.map(effort_word),
        };
        let agent = [
            Some(harness_name(s.provider).to_owned()),
            Some(model),
            effort,
        ];
        let base = s.base.as_ref();
        let base = base.or_else(|| self.beside(to)?.branch.as_ref());
        Some(Setup {
            movable: self.movable(to),
            harness: harness_key(s.provider).to_owned(),
            agent: agent.into_iter().flatten().collect::<Vec<_>>().join(" · "),
            mode: mode_label(s.permission_mode).to_owned(),
            worktree: s.worktree,
            checkout: match base {
                _ if !s.worktree => LOCAL.to_owned(),
                Some(base) => format!("{NEW_WORKTREE} from {base}"),
                None => NEW_WORKTREE.to_owned(),
            },
        })
    }

    /// What there is to choose for a part of the open thread, which is still to be made. With a
    /// search, only what has all its words.
    pub fn picks(&self, part: Part, search: &str) -> Vec<Pick> {
        let mut all = self.all_picks(part);
        all.retain(|p| matches(&p.name, search));
        all
    }

    fn all_picks(&self, part: Part) -> Vec<Pick> {
        let Some(to) = self.open.as_ref() else {
            return Vec::new();
        };
        let Some(s) = self.setup(to) else {
            return Vec::new();
        };
        let pick = |id: serde_json::Result<String>, name: &str, on: bool| Pick {
            id: id.unwrap_or_default(),
            name: name.to_owned(),
            on,
            missing: false,
        };
        match part {
            Part::Project => {
                let now = self.project_of(to);
                let one = |p: &bunshn_protocol::Project| {
                    pick(to_string(&p.id), &p.name, now == Some(&p.id))
                };
                self.projects.iter().map(one).collect()
            }
            Part::Harness => {
                let one = |h: &bunshn_client::choices::Harness| Pick {
                    missing: self.offers.missing(h.provider),
                    ..pick(Ok(h.key.to_owned()), h.name, h.provider == s.provider)
                };
                HARNESSES.iter().map(one).collect()
            }
            Part::Model => {
                let list = self.offers.models(s.provider).into_iter();
                list.map(|(name, m)| pick(to_string(&m), &name, m == s.model))
                    .collect()
            }
            Part::Effort => {
                let one = |(name, e): &(&str, _)| pick(to_string(e), name, *e == s.effort);
                EFFORTS.iter().map(one).collect()
            }
            Part::Mode => {
                let one = |(name, m): &(&str, _)| pick(to_string(m), name, *m == s.permission_mode);
                MODES.iter().map(one).collect()
            }
            Part::Checkout => {
                let beside = self.beside(to);
                let now = s.base.as_ref().or(beside.and_then(|t| t.branch.as_ref()));
                let its = |(of, _): &&(ThreadId, _)| beside.is_some_and(|t| t.id == *of);
                let list = self.offers.branches.as_ref().filter(its);
                let one = |b: &String| {
                    let on = s.worktree && now == Some(b);
                    pick(to_string(&(true, Some(b))), b, on)
                };
                let folder = pick(to_string(&(false, None::<String>)), LOCAL, !s.worktree);
                let from = list.map_or(&[][..], |(_, list)| list);
                std::iter::once(folder)
                    .chain(from.iter().map(one))
                    .collect()
            }
        }
    }

    /// Choose for the open thread, which is still to be made.
    pub fn pick(&mut self, part: Part, id: &str) -> Option<()> {
        let to = self.open.clone()?;
        let mut s = self.setup(&to)?;
        match part {
            Part::Project => return self.move_to(from_str(id).ok()?),
            Part::Harness => {
                let p = HARNESSES.iter().find(|h| h.key == id)?.provider;
                if s.provider != p {
                    (s.provider, s.model) = (p, None);
                }
            }
            Part::Model => s.model = from_str(id).ok()?,
            Part::Effort => s.effort = from_str(id).ok()?,
            Part::Mode => s.permission_mode = from_str(id).ok()?,
            Part::Checkout => (s.worktree, s.base) = from_str(id).ok()?,
        }
        let text = self.typed(&to).text;
        let setup = Some(s);
        self.unsent.insert(to.clone(), Unsent { to, text, setup });
        Some(())
    }

    /// The open thread, with what is typed for it, is for another project.
    fn move_to(&mut self, project: ProjectId) -> Option<()> {
        let old = self.open.clone().filter(|to| self.movable(to))?;
        let p = self.projects.iter().find(|p| p.id == project)?;
        let to = if p.single_thread {
            MessageTo::Child(ChildOf::Spawn(p.default_thread_id.clone()))
        } else {
            MessageTo::New(project)
        };
        if to == old {
            return None;
        }
        // The other repository has other branches.
        let setup = self.setup(&old).map(|s| ThreadSetup { base: None, ..s });
        let text = both(&self.typed(&to).text, &self.typed(&old).text);
        self.put(Unsent::nothing(old));
        self.show(to.clone());
        self.put(Unsent { to, text, setup });
        Some(())
    }
}

impl Inner {
    /// Ask the computer for something to choose from, once per connection.
    fn learn(&mut self, req: Request, take: impl FnOnce(&mut Offers, Response) + Send + 'static) {
        if self.state.conn == Link::Online && !self.state.offers.asked.contains(&req) {
            self.state.offers.asked.push(req.clone());
            self.request(req, Pending::Offer(Box::new(take)));
        }
    }

    /// The harness that the open thread will start with, if it is still to be made: ask what it
    /// runs when nothing is picked.
    pub fn learn_default(&mut self) -> Option<Provider> {
        let provider = self.state.setup(self.state.open.as_ref()?)?.provider;
        self.learn(Request::HarnessDefault { provider }, move |offers, r| {
            if let Response::DefaultModel { model, effort } = r {
                offers.defaults.push((provider, model, effort));
            }
        });
        Some(provider)
    }

    /// Ask what there is to choose for a part, before it is shown.
    pub fn learn_picks(&mut self, part: Part) {
        match part {
            Part::Harness => {
                self.learn(Request::ListHarnesses, |offers, r| {
                    if let Response::Harnesses(list) = r {
                        offers.harnesses = Some(list);
                    }
                });
                let Some(p) = self.learn_default() else {
                    return;
                };
                // A harness lists its models for a thread it has.
                let to = self.state.open.as_ref();
                let here = to.and_then(|to| self.state.project_of(to));
                let its = self.state.threads.iter().filter(|t| t.provider == p);
                let newest = its.max_by_key(|t| (here == Some(&t.project_id), t.updated_at));
                if let Some(thread_id) = newest.map(|t| t.id.clone())
                    && !self.state.offers.models.iter().any(|(of, _)| *of == p)
                {
                    self.learn(Request::ListModels { thread_id }, move |offers, r| {
                        if let Response::Models { models, .. } = r {
                            offers.models.push((p, models));
                        }
                    });
                }
            }
            Part::Checkout => {
                let to = self.state.open.as_ref();
                let beside = to.and_then(|to| self.state.beside(to));
                if let Some(thread_id) = beside.map(|t| t.id.clone()) {
                    let req = Request::ListBranches {
                        thread_id: thread_id.clone(),
                    };
                    // They change often.
                    self.state.offers.asked.retain(|asked| *asked != req);
                    self.learn(req, move |offers, r| {
                        if let Response::Branches(list) = r {
                            offers.branches = Some((thread_id, list));
                        }
                    });
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::Snapshot;

    use super::*;
    use crate::model::tests::{project, thread, tid};

    /// The new thread of "Shop" open. Its newest thread is Codex's; "One" keeps one main thread.
    fn state() -> State {
        let mut one = project("one", "One");
        (one.single_thread, one.default_thread_id) = (true, tid("main"));
        let mut newest = thread("newest", "shop", 5);
        newest.provider = Provider::Codex;
        newest.model = Some("gpt-6-luna".into());
        newest.permission_mode = PermissionMode::BypassPermissions;
        let mut d = thread("d", "shop", 1);
        d.branch = Some("main".into());
        let mut s = State::default();
        s.apply_snapshot(Snapshot {
            projects: vec![project("shop", "Shop"), one],
            threads: vec![newest, d, thread("main", "one", 2)],
            ..Default::default()
        });
        s.show(MessageTo::New(ProjectId("shop".into())));
        s
    }

    fn choose(s: &mut State, part: Part, name: &str) {
        // A search for all of its name finds it.
        let picks = s.picks(part, name);
        let its = picks.iter().find(|p| p.name == name);
        let id = &its.unwrap_or_else(|| panic!("{name} in {picks:?}")).id;
        s.pick(part, id).unwrap();
        let on: Vec<_> = s.picks(part, "").into_iter().filter(|p| p.on).collect();
        assert_eq!((on.len(), &*on[0].name), (1, name));
    }

    #[test]
    fn a_new_thread_starts_as_chosen() {
        let mut s = state();
        let shown = s.shown_setup().unwrap();
        // Like the newest thread of its project, but not free to do anything.
        assert_eq!(shown.agent, "Codex · gpt-6-luna");
        assert_eq!((&*shown.mode, &*shown.checkout), ("Default", LOCAL));
        s.offers.models = vec![(
            Provider::ClaudeCode,
            vec![ModelInfo {
                id: "opus".into(),
                name: "Opus 5.5".into(),
            }],
        )];
        s.offers.branches = Some((tid("d"), vec!["dev".into(), "main".into()]));
        choose(&mut s, Part::Mode, "Plan");
        // Another harness does not have the model.
        choose(&mut s, Part::Harness, "Claude Code");
        assert_eq!(s.shown_setup().unwrap().agent, "Claude Code · Default");
        assert!(s.picks(Part::Model, "gpt").is_empty());
        choose(&mut s, Part::Model, "Opus 5.5");
        choose(&mut s, Part::Effort, "Extra high");
        choose(&mut s, Part::Checkout, "main");
        choose(&mut s, Part::Checkout, "dev");
        // What is typed after that starts it so.
        assert!(s.unsaved().is_empty());
        let to = s.open.clone().unwrap();
        s.type_text(to.clone(), "Fix it".into());
        let setup = ThreadSetup {
            provider: Provider::ClaudeCode,
            model: Some("opus".into()),
            permission_mode: PermissionMode::Plan,
            effort: Some(bunshn_protocol::Effort::XHigh),
            worktree: true,
            base: Some("dev".into()),
        };
        assert_eq!(s.typed(&to).setup, Some(setup));
        let shown = s.shown_setup().unwrap();
        assert_eq!(shown.agent, "Claude Code · Opus 5.5 · Extra high");
        assert_eq!(shown.checkout, "New worktree from dev");
        choose(&mut s, Part::Checkout, LOCAL);
        assert_eq!(s.typed(&to).text, "Fix it");
    }

    #[test]
    fn a_new_thread_goes_to_another_project_with_its_text() {
        let mut s = state();
        let shop = s.open.clone().unwrap();
        s.offers.branches = Some((tid("d"), vec!["dev".into()]));
        choose(&mut s, Part::Checkout, "dev");
        s.type_text(shop.clone(), "Fix it".into());
        choose(&mut s, Part::Project, "One");
        // All its threads go under the main one.
        let under = MessageTo::Child(ChildOf::Spawn(tid("main")));
        assert_eq!(s.open, Some(under.clone()));
        let shown = s.shown_setup().unwrap();
        assert!(shown.movable && shown.worktree);
        // It has other branches.
        assert_eq!(shown.checkout, NEW_WORKTREE);
        assert_eq!(s.typed(&under).text, "Fix it");
        assert_eq!(s.typed(&shop), Unsent::nothing(shop.clone()));
        choose(&mut s, Part::Project, "Shop");
        assert_eq!((&s.open, &*s.typed(&shop).text), (&Some(shop), "Fix it"));

        // One that belongs under a thread stays.
        s.show(MessageTo::Child(ChildOf::Fork(tid("d"), None)));
        assert!(!s.shown_setup().unwrap().movable);
        let id = s.picks(Part::Project, "")[1].id.clone();
        assert_eq!(s.pick(Part::Project, &id), None);
    }
}
