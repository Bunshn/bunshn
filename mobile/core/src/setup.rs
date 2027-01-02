//! What a new thread starts with: the choices of the desktop's message box. They are kept with the
//! text, so they too go on from one device to the other. And the agent that a thread goes on with
//! once it is made.

use bunshn_client::choices::{
    EFFORTS, HARNESSES, LOCAL, MODES, NEW_WORKTREE, ServerRuns, default_effort_label,
    default_label, effort_label, effort_levels, effort_parts, effort_word, harness_key,
    harness_name, matches, mode_label, mode_name, model_list, nearest_level, signed_in,
};
use bunshn_client::complete::{self, word_at};
use bunshn_client::unsent::{all, both};
use bunshn_protocol::{
    ChildOf, CommandInfo, CommandKind, HarnessInfo, HarnessModel, LimitState, MessageTo, ModelInfo,
    PermissionMode, ProjectId, Provider, Request, Response, RunsWith, Thread, ThreadId,
    ThreadOrigin, ThreadSetup, ThreadStatus, Unsent,
};
use serde_json::{from_str, to_string};

use crate::log::Row;
use crate::model::State;
use crate::{Inner, Link, Pending};

/// What a new thread starts with, in words.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Setup {
    /// It may go to another project: it is not for a certain thread.
    pub movable: bool,
    /// "claude", "opencode", "codex", "grok" or "antigravity".
    pub harness: String,
    /// "Claude Code · Opus 5.5 · High".
    pub agent: String,
    pub mode: String,
    pub worktree: bool,
    /// "New worktree from main"; "" where there is no repository, as the thread is for no project.
    pub checkout: String,
}

/// What a thread runs on, in words.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Runs {
    /// As in `Setup::harness`.
    pub harness: String,
    /// "Opus 5.5 · High".
    pub model: String,
    /// "Default", "Accept edits", "Plan", "Auto" or "Bypass": as it is now, whoever changed it.
    pub mode: String,
    /// What its agent is held to: "Only tools that read". "" if nothing.
    pub limits: String,
    /// Something was said in it, which another harness would not know.
    pub begun: bool,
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
    /// The harness's own extra mode: "true" or "false".
    Extra,
}

/// The switch of the harness's own extra mode, where the model has one.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct ExtraSwitch {
    pub name: String,
    /// One line about what it does.
    pub note: String,
    pub on: bool,
}

/// What stands under the models.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Thinks {
    /// There is an Effort row: not for a model without levels. Its steps are the `picks`.
    pub row: bool,
    pub extra: Option<ExtraSwitch>,
}

/// Something to choose for a part: `Core::pick` takes its `id`. That of a harness is as in
/// `Setup::harness`.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Pick {
    pub id: String,
    pub name: String,
    /// It is chosen now.
    pub on: bool,
    /// It can be chosen now.
    pub free: bool,
    /// Not on the computer.
    pub missing: bool,
    /// The harness whose models are listed.
    pub listed: bool,
}

/// What the computer has to choose from, as far as it was asked since it was connected.
#[derive(Default)]
pub struct Offers {
    asked: Vec<Request>,
    /// Those of `asked` that were not answered: asked again when the sheet is opened again.
    pub failed: Vec<Request>,
    /// What the server said about what new threads run on. `None` from an older one, which ends
    /// the connection on the requests that came with it.
    pub runs: ServerRuns,
    /// Each harness's models with their levels (`HarnessModels`).
    lists: Vec<(Provider, Vec<HarnessModel>)>,
    harnesses: Option<Vec<HarnessInfo>>,
    /// Each installed harness's plan, for who is signed in.
    plans: Vec<(Provider, LimitState)>,
    models: Vec<(Provider, Vec<ModelInfo>)>,
    /// What each harness runs when nothing is picked.
    defaults: Vec<(Provider, Option<ModelInfo>, Option<String>)>,
    /// Of the repository a thread is in.
    branches: Option<(ThreadId, Vec<String>)>,
    /// What each harness can complete in a project.
    commands: Vec<(ProjectId, Provider, Vec<CommandInfo>)>,
}

/// The word that is being completed in a message box: `start..end` of it, in UTF-16 units, makes
/// room for `Completion::text` and a space.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Completing {
    pub start: u32,
    pub end: u32,
    pub items: Vec<Completion>,
    /// The computer is still asking the harness what there is.
    pub loading: bool,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Completion {
    /// With its sign: "/review", "$pdf", "@agent-explore".
    pub text: String,
    pub about: String,
    pub kind: CompletionKind,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum CompletionKind {
    Command,
    Skill,
    Agent,
}

/// Puts an answer into the offers.
pub type Learn = Box<dyn FnOnce(&mut Offers, Response) + Send>;

/// What a thread runs with.
fn like(t: &Thread) -> ThreadSetup {
    ThreadSetup {
        provider: t.provider,
        model: t.model.clone(),
        permission_mode: t.permission_mode,
        effort: t.effort,
        worktree: false,
        base: None,
    }
}

impl Offers {
    fn commands(&self, project: &ProjectId, p: Provider) -> Option<&[CommandInfo]> {
        let its = |(of, by, _): &&(ProjectId, Provider, _)| of == project && *by == p;
        self.commands.iter().find(its).map(|(.., list)| &list[..])
    }

    /// `None`: the harness could not be asked. What it said before stays.
    pub fn learn_commands(&mut self, of: ProjectId, p: Provider, list: Option<Vec<CommandInfo>>) {
        if let Some(list) = list {
            self.commands
                .retain(|(project, by, _)| *project != of || *by != p);
            self.commands.push((of, p, list));
        }
    }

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
        let info = |m: &HarnessModel| ModelInfo {
            id: m.id.clone(),
            name: m.name.clone(),
        };
        let of_server = self.lists.iter().find(|(of, _)| *of == p);
        let of_server: Option<Vec<ModelInfo>> =
            of_server.map(|(_, list)| list.iter().map(info).collect());
        let of_thread = || {
            let its = self.models.iter().find(|(of, _)| *of == p);
            its.map(|(_, list)| list.clone())
        };
        let listed = of_server
            .filter(|l| !l.is_empty())
            .or_else(of_thread)
            .filter(|l| !l.is_empty());
        let (model, effort) = self.default(p);
        model_list(p, listed.as_deref(), default_label(model, effort))
    }

    /// What is known of a model; `None` for `id` is the harness's default one.
    fn info(&self, p: Provider, id: Option<&str>) -> Option<&HarnessModel> {
        self.runs.get()?;
        let default = || self.default(p).0.map(|m| m.id.as_str());
        let id = id.or_else(default)?;
        let (_, list) = self.lists.iter().find(|(of, _)| *of == p)?;
        list.iter().find(|m| m.id == id)
    }
}

impl Offers {
    /// These may be asked again.
    pub fn forget(&mut self, requests: &[Request]) {
        self.asked.retain(|asked| !requests.contains(asked));
    }
}

impl State {
    /// What a thread will start with: as chosen, here or on the computer, else as the desktop
    /// begins one: with the harness and model of the newest thread of its project, or like its
    /// parent. `None` for a thread that needs nothing more.
    pub fn setup(&self, to: &MessageTo) -> Option<ThreadSetup> {
        if let Some(quick) = self.quick.as_ref().filter(|q| q.to == *to) {
            return quick.setup.clone();
        }
        let chosen = self.unsent.get(to).and_then(|u| u.setup.clone());
        chosen.or_else(|| self.begins_with(to))
    }

    /// What a thread starts with if nothing is chosen.
    pub fn begins_with(&self, to: &MessageTo) -> Option<ThreadSetup> {
        match to {
            MessageTo::Thread(_) | MessageTo::Answer(..) => None,
            MessageTo::Child(_) => self.thread(to.thread()?).map(like),
            MessageTo::New(id) => {
                self.project_of(to)?;
                if let Some(r) = self.project_runs(id) {
                    return Some(ThreadSetup {
                        provider: r.provider,
                        model: r.model.clone(),
                        permission_mode: PermissionMode::Default,
                        effort: r.effort,
                        worktree: false,
                        base: None,
                    });
                }
                // "No project" may have no thread yet.
                let newest = |t: &&Thread| (t.project_id == *id, !t.archived, t.updated_at);
                let t = self.threads.iter().max_by_key(newest);
                let (provider, model) = t.map_or((Provider::ClaudeCode, None), |t| {
                    (t.provider, t.model.clone())
                });
                Some(ThreadSetup {
                    provider,
                    model,
                    permission_mode: PermissionMode::Default,
                    effort: None,
                    worktree: false,
                    base: None,
                })
            }
        }
    }

    /// What the project's settings say its new threads run on, if the computer has that
    /// harness.
    fn project_runs(&self, project: &ProjectId) -> Option<&RunsWith> {
        let mut runs = self.offers.runs.get()?.projects.iter();
        let its = runs.find(|(p, r)| p == project && !self.offers.missing(r.provider))?;
        Some(&its.1)
    }

    /// Whether the server has the extra mode on for a thread.
    pub fn thread_extra(&self, id: &ThreadId) -> bool {
        let runs = self.offers.runs.get();
        runs.is_some_and(|r| r.extra.contains(id))
    }

    /// The switch of a box that nothing was chosen in: the project's default, or for what the
    /// user starts under a thread, its parent's.
    fn fresh_extra(&self, to: &MessageTo) -> bool {
        match to {
            MessageTo::New(id) => self.project_runs(id).is_some_and(|r| r.extra),
            MessageTo::Child(ChildOf::Spawn(id) | ChildOf::Fork(id, _)) => self.thread_extra(id),
            _ => false,
        }
    }

    /// Whether the extra mode is on for a thread, or is to be for one that is still to be made.
    /// Of a box whose switch is not known, as after a restart of the app, it is off.
    pub fn extra_on(&self, to: &MessageTo) -> bool {
        match to {
            MessageTo::Thread(id) => self.thread_extra(id),
            MessageTo::Answer(..) => false,
            to => match self.switches.get(to) {
                Some(on) => *on,
                None if self.unsent.get(to).is_some_and(|u| u.setup.is_some()) => false,
                None => self.fresh_extra(to),
            },
        }
    }

    /// `setup`, to be kept with the box of `to`: the switch it has now stays with it.
    pub fn setup_to_keep(&mut self, to: &MessageTo) -> Option<ThreadSetup> {
        let new = matches!(to, MessageTo::New(_) | MessageTo::Child(_));
        if new && self.unsent.get(to).is_none_or(|u| u.setup.is_none()) {
            let on = self.extra_on(to);
            self.switches.entry(to.clone()).or_insert(on);
        }
        self.setup(to)
    }

    /// The mode of the model that the open thread, or the one to be made, runs on, and whether
    /// its effort is replaced by it.
    fn extra_switch(&self) -> Option<(ExtraSwitch, bool)> {
        let to = self.aimed()?;
        // Quick dictation has no switch, and a side chat only reads.
        let side = matches!(to, MessageTo::Child(ChildOf::Side(_)))
            || to.thread().and_then(|id| self.thread(id)).is_some_and(|t| {
                matches!(to, MessageTo::Thread(_)) && t.origin == Some(ThreadOrigin::Side)
            });
        let s = self.runs_with(to)?;
        if self.quick.is_some() || side || self.browsed() != Some(s.provider) {
            return None;
        }
        let extra = self.offers.info(s.provider, s.model.as_deref())?;
        let extra = extra.extra.as_ref()?;
        let on = self.extra_on(to);
        let switch = ExtraSwitch {
            name: extra.name.clone(),
            note: extra.note.clone(),
            on,
        };
        Some((switch, on && extra.replaces_effort))
    }

    /// What stands under the models.
    pub fn thinks(&self) -> Thinks {
        let own = self.aimed().and_then(|to| self.runs_with(to));
        let none = own.is_some_and(|s| {
            let efforts = self.offers.info(s.provider, s.model.as_deref());
            let efforts = efforts.and_then(|m| m.efforts.as_deref());
            self.browsed() == Some(s.provider) && efforts.is_some_and(<[_]>::is_empty)
        });
        Thinks {
            row: !none,
            extra: self.extra_switch().map(|(switch, _)| switch),
        }
    }

    /// The steps of the Effort row. From an older server, all of the scale. Else the levels of
    /// the model; none while another harness is looked at.
    fn effort_picks(&self, s: &ThreadSetup, listed: Provider) -> Vec<Pick> {
        let pick = |e: &Option<_>, name: String, on: bool, free: bool| Pick {
            id: to_string(e).unwrap_or_default(),
            name,
            on,
            free,
            missing: false,
            listed: false,
        };
        if self.offers.runs.get().is_none() {
            let one = |(name, e): &(&str, _)| pick(e, (*name).to_owned(), *e == s.effort, true);
            return EFFORTS.iter().map(one).collect();
        }
        let info = self.offers.info(s.provider, s.model.as_deref());
        let levels = info.and_then(|m| m.efforts.as_deref());
        if listed != s.provider || levels.is_some_and(<[_]>::is_empty) {
            return Vec::new();
        }
        let free = !self.extra_switch().is_some_and(|(_, replaced)| replaced);
        let default = match info {
            Some(m) => default_effort_label(m.default_effort),
            None => {
                let word = self.offers.default(s.provider).1;
                match word.filter(|_| s.model.is_none()) {
                    Some(word) => format!("Default ({})", effort_word(word)),
                    None => default_effort_label(None),
                }
            }
        };
        let runs = s.effort.and_then(|e| nearest_level(e, levels));
        let default = pick(&None, default, runs.is_none(), free);
        let levels = effort_levels(levels).into_iter();
        let levels = levels.map(|(name, e)| pick(&Some(e), name, runs == Some(e), free));
        std::iter::once(default).chain(levels).collect()
    }

    /// What a thread runs with, or will once it is made.
    pub fn runs_with(&self, to: &MessageTo) -> Option<ThreadSetup> {
        let made = || self.thread(to.thread()?).map(like);
        self.setup(to).or_else(made)
    }

    /// The harness of a thread, also of one that is still to be made.
    pub fn provider(&self, to: &MessageTo) -> Option<Provider> {
        self.runs_with(to).map(|s| s.provider)
    }

    /// The harness whose models there are to choose from: the one looked at, else its own. No
    /// other one can take over in the middle of a turn.
    fn browsed(&self) -> Option<Provider> {
        let own = self.provider(self.aimed()?);
        self.looked_at.filter(|_| !self.works()).or(own)
    }

    /// The open thread is in the middle of a turn.
    fn works(&self) -> bool {
        let t = self.open_thread().filter(|_| self.quick.is_none());
        t.is_some_and(|t| t.status != ThreadStatus::Idle)
    }

    /// The thread whose repository a new one starts in: its parent, or the main one of its project.
    fn beside(&self, to: &MessageTo) -> Option<&Thread> {
        let project = self.project_of(to)?;
        let main = self.projects.iter().find(|p| p.id == *project)?;
        self.thread(to.thread().unwrap_or(&main.default_thread_id))
    }

    /// It is for a project, which has a folder to start in: "No project" has none.
    fn has_folder(&self, to: &MessageTo) -> bool {
        let of = self.project_of(to);
        let mut projects = self.projects.iter();
        projects.any(|p| Some(&p.id) == of && p.main_thread().is_some())
    }

    /// It is for a project, not for a thread: also one that was moved to a project that keeps one
    /// main thread, and so goes under it.
    fn movable(&self, to: &MessageTo) -> bool {
        match to {
            MessageTo::Child(ChildOf::Spawn(id)) => {
                let mut projects = self.projects.iter();
                projects.any(|p| p.single_thread && p.default_thread_id == *id)
            }
            to => matches!(to, MessageTo::New(_)),
        }
    }

    /// Model and effort in words, also where the harness chooses them.
    pub fn model(&self, s: &ThreadSetup, extra: bool) -> String {
        let (model, effort) = self.offers.default(s.provider);
        let info = self.offers.info(s.provider, s.model.as_deref());
        let picked = |id: &String| {
            let list = self.offers.models(s.provider).into_iter();
            let mut its = list.filter(|(_, m)| m.as_ref() == Some(id));
            its.next().map_or(id.clone(), |(name, _)| name)
        };
        let model = match &s.model {
            Some(id) => picked(id),
            None => model.map_or("Default".to_owned(), |m| m.name.clone()),
        };
        let parts = match info {
            Some(info) => effort_parts(Some(info), s.effort, extra),
            None => {
                // What the harness runs says nothing of another model, but an older server
                // never says more.
                let default = s.model.is_none() || self.offers.runs.get().is_none();
                let its = || effort.filter(|_| default).map(effort_word);
                let picked = s.effort.map(|e| effort_label(Some(e)).to_owned());
                picked.or_else(its).into_iter().collect()
            }
        };
        std::iter::once(model)
            .chain(parts)
            .collect::<Vec<_>>()
            .join(" · ")
    }

    /// What the open thread runs on, if it is made.
    /// The agent of `to`, when it is known that nobody is signed in to it.
    pub fn signed_out(&self, to: &MessageTo) -> Option<Provider> {
        let provider = match to {
            MessageTo::Thread(id) => self.thread(id)?.provider,
            _ => self.setup(to)?.provider,
        };
        let plans = &self.offers.plans;
        let (_, plan) = plans.iter().find(|(p, _)| *p == provider)?;
        (signed_in(provider, plan) == Some(false)).then_some(provider)
    }

    pub fn runs(&self) -> Option<Runs> {
        let t = self.open_thread()?;
        let s = like(t);
        let said = |r: &Row| !matches!(r, Row::Note(_) | Row::PassedOn { .. } | Row::Memo(_));
        Some(Runs {
            harness: harness_key(s.provider).to_owned(),
            model: self.model(&s, self.thread_extra(&t.id)),
            mode: mode_label(s.permission_mode).to_owned(),
            // In the words of the desktop (`context.rs`).
            limits: match t.tools.as_deref() {
                None => String::new(),
                Some([]) => "Only tools that read".to_owned(),
                Some(tools) => format!("Reads, and only: {}", tools.join(", ")),
            },
            begun: self
                .logs
                .get(&t.id)
                .is_some_and(|l| l.rows.iter().any(said)),
        })
    }

    /// The setup of the open thread in words, if it is still to be made.
    pub fn shown_setup(&self) -> Option<Setup> {
        let to = self.open.as_ref()?;
        let s = self.setup(to)?;
        let base = s.base.as_ref();
        let base = base.or_else(|| self.beside(to)?.branch.as_ref());
        Some(Setup {
            movable: self.movable(to),
            harness: harness_key(s.provider).to_owned(),
            agent: format!(
                "{} · {}",
                harness_name(s.provider),
                self.model(&s, self.extra_on(to))
            ),
            mode: mode_label(s.permission_mode).to_owned(),
            worktree: s.worktree,
            checkout: match base {
                _ if !self.has_folder(to) => String::new(),
                _ if !s.worktree => LOCAL.to_owned(),
                Some(base) => format!("{NEW_WORKTREE} from {base}"),
                None => NEW_WORKTREE.to_owned(),
            },
        })
    }

    /// What there is to choose for a part of the open thread. With a search, only what has all
    /// its words.
    pub fn picks(&self, part: Part, search: &str) -> Vec<Pick> {
        let mut all = self.all_picks(part);
        all.retain(|p| matches(&p.name, search));
        all
    }

    fn all_picks(&self, part: Part) -> Vec<Pick> {
        let Some(to) = self.aimed() else {
            return Vec::new();
        };
        let Some(s) = self.runs_with(to) else {
            return Vec::new();
        };
        let listed = self.browsed().unwrap_or(s.provider);
        let pick = |id: serde_json::Result<String>, name: &str, on: bool| Pick {
            id: id.unwrap_or_default(),
            name: name.to_owned(),
            on,
            free: true,
            missing: false,
            listed: false,
        };
        match part {
            Part::Extra => Vec::new(),
            Part::Project => {
                let now = self.project_of(to);
                let one = |p: &bunshn_protocol::Project| {
                    pick(Ok(p.id.0.clone()), &p.name, now == Some(&p.id))
                };
                self.projects.iter().map(one).collect()
            }
            Part::Harness => {
                let one = |h: &bunshn_client::choices::Harness| {
                    let own = h.provider == s.provider;
                    let missing = self.offers.missing(h.provider);
                    Pick {
                        free: !missing && (own || !self.works()),
                        missing,
                        listed: h.provider == listed,
                        ..pick(Ok(h.key.to_owned()), h.name, own)
                    }
                };
                HARNESSES.iter().map(one).collect()
            }
            Part::Model => {
                let list = self.offers.models(listed).into_iter();
                let on = |m: &Option<String>| listed == s.provider && *m == s.model;
                list.map(|(name, m)| pick(to_string(&m), &name, on(&m)))
                    .collect()
            }
            Part::Effort => self.effort_picks(&s, listed),
            Part::Mode => {
                let one = |(_, m): &(&str, _)| {
                    pick(
                        to_string(m),
                        mode_name(s.provider, *m),
                        *m == s.permission_mode,
                    )
                };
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
        let to = self.aimed().cloned()?;
        let mut s = self.setup(&to)?;
        if self.quick.is_none() && part != Part::Project {
            s = self.setup_to_keep(&to)?;
        }
        match part {
            Part::Project if self.quick.is_some() => return None,
            Part::Project => return self.move_to(ProjectId(id.to_owned())),
            Part::Harness => {
                let p = HARNESSES.iter().find(|h| h.key == id)?.provider;
                if s.provider != p {
                    (s.provider, s.model) = (p, None);
                    // Another harness starts without them; an older server is as before.
                    if self.offers.runs.get().is_some() {
                        s.effort = None;
                        // The sheet over the home screen is for no box.
                        if self.quick.is_none() {
                            self.switches.insert(to.clone(), false);
                        }
                    }
                }
            }
            Part::Model => s.model = from_str(id).ok()?,
            Part::Effort => s.effort = from_str(id).ok()?,
            Part::Mode => s.permission_mode = from_str(id).ok()?,
            Part::Checkout => (s.worktree, s.base) = from_str(id).ok()?,
            Part::Extra => {
                self.extra_switch()?;
                self.switches.insert(to.clone(), from_str(id).ok()?);
            }
        }
        if let Some(quick) = &mut self.quick {
            quick.setup = Some(s);
            return Some(());
        }
        let now = self.typed(&to);
        let setup = Some(s);
        self.unsent.insert(to, Unsent { setup, ..now });
        Some(())
    }

    /// Choose for the open thread, which is made: the request that does it. Another harness starts
    /// afresh, without what was said so far. So a tap on one only lists its models, and it takes
    /// over with the model that is picked then.
    pub fn change(&mut self, part: Part, id: &str) -> Option<Request> {
        // The sheet over the home screen only chooses for a thread that is still to be made.
        let t = self.open_thread().filter(|_| self.quick.is_none())?;
        let thread_id = t.id.clone();
        Some(match part {
            Part::Harness => {
                let its = HARNESSES.iter().find(|h| h.key == id);
                self.looked_at = its.map(|h| h.provider);
                return None;
            }
            Part::Model => {
                let model = from_str(id).ok()?;
                match self.browsed()? {
                    p if p == t.provider => Request::SetThreadOptions {
                        thread_id,
                        model,
                        permission_mode: t.permission_mode,
                    },
                    provider => Request::SetThreadProvider {
                        thread_id,
                        provider,
                        model,
                    },
                }
            }
            Part::Effort => Request::SetThreadEffort {
                thread_id,
                effort: from_str(id).ok()?,
            },
            Part::Mode => Request::SetThreadOptions {
                thread_id,
                model: t.model.clone(),
                permission_mode: from_str(id).ok()?,
            },
            Part::Extra => {
                self.extra_switch()?;
                Request::SetThreadExtra {
                    thread_id,
                    on: from_str(id).ok()?,
                }
            }
            Part::Project | Part::Checkout => return None,
        })
    }

    /// The open thread, with what is typed for it, is for another project.
    fn move_to(&mut self, project: ProjectId) -> Option<()> {
        let old = self.open.clone().filter(|to| self.movable(to))?;
        // Its own project picked again moves nothing.
        if self.project_of(&old) == Some(&project) {
            return None;
        }
        let p = self.projects.iter().find(|p| p.id == project)?;
        let to = match p.main_thread() {
            Some(id) if p.single_thread => MessageTo::Child(ChildOf::Spawn(id.clone())),
            _ => MessageTo::New(project),
        };
        if to == old {
            return None;
        }
        // The other repository has other branches, and "No project" is none.
        let folder = self.has_folder(&to);
        // What was not changed follows the project, where one of the two has a default.
        let runs = |s: &ThreadSetup| (s.provider, s.model.clone(), s.effort);
        let has_default = |to: &MessageTo| {
            let of = self.project_of(to);
            of.is_some_and(|p| self.project_runs(p).is_some())
        };
        let was = self.begins_with(&old).map(|s| runs(&s));
        let untouched = (has_default(&old) || has_default(&to))
            && self.setup(&old).map(|s| runs(&s)) == was
            && self.extra_on(&old) == self.fresh_extra(&old);
        let fresh = self.begins_with(&to).filter(|_| untouched);
        let extra = match untouched {
            true => self.fresh_extra(&to),
            false => self.extra_on(&old),
        };
        let setup = self.setup(&old).map(|s| {
            let (provider, model, effort) = runs(fresh.as_ref().unwrap_or(&s));
            ThreadSetup {
                provider,
                model,
                effort,
                worktree: s.worktree && folder,
                base: None,
                ..s
            }
        });
        self.switches.remove(&old);
        self.switches.insert(to.clone(), extra);
        let (there, here) = (self.typed(&to), self.typed(&old));
        let text = both(&there.text, &here.text);
        let files = all(&there.files, &here.files);
        self.put(Unsent::nothing(old));
        self.show(to.clone());
        self.put(Unsent {
            to,
            text,
            setup,
            files,
        });
        Some(())
    }
}

impl Inner {
    /// The project and the harness that say what the open message box can complete.
    fn completes(&self) -> Option<(ProjectId, Provider)> {
        let to = self.state.open.as_ref()?;
        Some((self.state.project_of(to)?.clone(), self.state.provider(to)?))
    }

    fn asked_commands(&self, of: &ProjectId, p: Provider) -> bool {
        let same = |w: &Pending| matches!(w, Pending::Commands(o, by) if o == of && *by == p);
        self.pending.values().any(same)
    }

    pub fn completing(&self, text: &str, cursor: u32) -> Option<Completing> {
        // To bytes and back.
        let mut units = 0;
        let mut at = text.char_indices().find_map(|(i, c)| {
            let here = units >= cursor;
            units += c.len_utf16() as u32;
            here.then_some(i)
        });
        let at = *at.get_or_insert(text.len());
        let (start, sign, query) = word_at(text, at)?;
        let (project, p) = self.completes()?;
        let list = self.state.offers.commands(&project, p);
        let item = |c: &CommandInfo| Completion {
            text: c.text.clone(),
            about: c.description.clone().unwrap_or_default(),
            kind: match c.kind {
                CommandKind::Command => CompletionKind::Command,
                CommandKind::Skill => CompletionKind::Skill,
                CommandKind::Agent => CompletionKind::Agent,
            },
        };
        let units = |to: usize| text[..to].encode_utf16().count() as u32;
        Some(Completing {
            start: units(start),
            end: units(at),
            items: complete::matches(list.unwrap_or_default(), sign, query)
                .into_iter()
                .map(item)
                .collect(),
            loading: list.is_none() && self.asked_commands(&project, p),
        })
    }

    /// Ask each time a word is begun: the computer answers from what it knows, and looks again.
    pub fn learn_commands(&mut self) {
        if let Some((project_id, provider)) = self.completes()
            && self.state.conn == Link::Online
            && !self.asked_commands(&project_id, provider)
        {
            let what = Pending::Commands(project_id.clone(), provider);
            let req = Request::ListCommands {
                project_id,
                provider,
            };
            self.request(req, what);
        }
    }

    /// The empty chat is on show again: the user may have signed in or installed one since.
    pub fn first_start_again(&mut self) {
        if !self.state.threads.is_empty() {
            return;
        }
        let offers = &mut self.state.offers;
        let out: Vec<Provider> = (offers.plans.iter())
            .filter(|(p, plan)| signed_in(*p, plan) == Some(false))
            .map(|(p, _)| *p)
            .collect();
        let again = |provider| Request::PlanLimits {
            provider,
            again: true,
            start: true,
        };
        let asked: Vec<Request> = out.iter().map(|&p| again(p)).collect();
        offers.forget(&asked);
        offers.forget(&[Request::ListHarnesses]);
        for (provider, req) in out.into_iter().zip(asked) {
            self.learn(req, move |offers, r| {
                if let Response::PlanLimits(l) = r {
                    offers.plans.retain(|(p, _)| *p != provider);
                    offers.plans.push((provider, l.state));
                }
            });
        }
        // Which ones are installed.
        self.first_start();
    }

    /// Ask anew who is signed in to `provider`.
    pub fn ask_account(&mut self, provider: Provider) {
        let req = Request::PlanLimits {
            provider,
            again: true,
            start: true,
        };
        self.state.offers.forget(std::slice::from_ref(&req));
        self.learn(req, move |offers, r| {
            if let Response::PlanLimits(l) = r {
                offers.plans.retain(|(p, _)| *p != provider);
                offers.plans.push((provider, l.state));
            }
        });
    }

    /// Before there is a thread: ask the computer which agents it has and who is signed in, and
    /// say it. "" until all of it is known, and once there is a thread. Call again on a change.
    pub fn first_start(&mut self) -> String {
        if !self.state.threads.is_empty() {
            return String::new();
        }
        self.learn(Request::ListHarnesses, |offers, r| {
            if let Response::Harnesses(list) = r {
                offers.harnesses = Some(list);
            }
        });
        let Some(list) = &self.state.offers.harnesses else {
            return String::new();
        };
        let has: Vec<Provider> = (list.iter().filter(|h| h.version.is_some()))
            .map(|h| h.provider)
            .collect();
        for &provider in &has {
            let req = Request::PlanLimits {
                provider,
                again: false,
                start: true,
            };
            self.learn(req, move |offers, r| {
                if let Response::PlanLimits(l) = r {
                    offers.plans.retain(|(p, _)| *p != provider);
                    offers.plans.push((provider, l.state));
                }
            });
        }
        let (mut ready, mut out, mut unsure) = (Vec::new(), Vec::new(), Vec::new());
        for h in HARNESSES.iter().filter(|h| has.contains(&h.provider)) {
            let plans = &self.state.offers.plans;
            let Some((_, plan)) = plans.iter().find(|(p, _)| *p == h.provider) else {
                return String::new();
            };
            match signed_in(h.provider, plan) {
                Some(true) => ready.push(h.name),
                Some(false) => out.push(h.name),
                None => unsure.push(h.name),
            }
        }
        if has.is_empty() {
            return "No agent found on your computer.".into();
        }
        let mut lines = Vec::new();
        if !ready.is_empty() {
            lines.push(format!("Ready: {}", ready.join(", ")));
        }
        if !out.is_empty() {
            lines.push(format!("Sign in on your computer: {}", out.join(", ")));
        }
        if !unsure.is_empty() {
            lines.push(format!("Also installed: {}", unsure.join(", ")));
        }
        lines.join("\n")
    }

    /// Ask the computer for something to choose from, once per connection.
    fn learn(&mut self, req: Request, take: impl FnOnce(&mut Offers, Response) + Send + 'static) {
        if self.state.conn == Link::Online && !self.state.offers.asked.contains(&req) {
            self.state.offers.asked.push(req.clone());
            self.request(req.clone(), Pending::Offer(req, Box::new(take)));
        }
    }

    /// The harness whose models there are to choose from: ask what it runs when nothing is picked.
    fn learn_default(&mut self) -> Option<Provider> {
        let provider = self.state.browsed()?;
        self.learn(Request::HarnessDefault { provider }, move |offers, r| {
            if let Response::DefaultModel { model, effort } = r {
                offers.defaults.push((provider, model, effort));
            }
        });
        Some(provider)
    }

    /// Ask for a harness's models with their levels, if the server has them.
    fn learn_list(&mut self, provider: Provider) {
        let offers = &self.state.offers;
        if offers.runs.get().is_some() && !offers.missing(provider) {
            self.learn(Request::HarnessModels { provider }, move |offers, r| {
                if let Response::HarnessModels(list) = r {
                    offers.lists.push((provider, list));
                }
            });
        }
    }

    /// Ask what names the model of the open thread.
    pub fn learn_model(&mut self) {
        let to = self.state.aimed();
        let runs = to.and_then(|to| self.state.runs_with(to));
        let picked = runs.is_some_and(|s| s.model.is_some());
        // To list theirs, the others need a running agent: too much for a name.
        let provider = self.learn_default();
        if let Some(p) = provider {
            self.learn_list(p);
        }
        if provider == Some(Provider::ClaudeCode) && picked {
            self.learn_models(Provider::ClaudeCode);
        }
    }

    /// A harness lists its models for a thread it has.
    fn learn_models(&mut self, p: Provider) {
        let to = self.state.aimed();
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

    /// Ask what there is to choose for a part, before it is shown.
    pub fn learn_picks(&mut self, part: Part) {
        match part {
            Part::Harness => {
                self.learn(Request::ListHarnesses, |offers, r| {
                    if let Response::Harnesses(list) = r {
                        offers.harnesses = Some(list);
                    }
                });
                if let Some(p) = self.learn_default() {
                    self.learn_list(p);
                    self.learn_models(p);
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
    fn another_agent_takes_over_a_thread() {
        let mut s = state();
        s.show(MessageTo::Thread(tid("newest")));
        assert!(s.shown_setup().is_none());
        let runs = s.runs().unwrap();
        assert_eq!((&*runs.harness, &*runs.model), ("codex", "gpt-6-luna"));
        let thread_id = tid("newest");
        // A switch leaves a note, and that is nothing another one would miss.
        let note = Row::Note("Switched to Codex".into());
        for (row, begun) in [(note, false), (Row::User("Fix it".into()), true)] {
            let log = s.logs.entry(thread_id.clone()).or_default();
            log.rows.push(row);
            assert_eq!(s.runs().unwrap().begun, begun);
        }
        // The harnesses that are on, listed and free.
        let harnesses = |s: &State| {
            let all = s.picks(Part::Harness, "");
            let of = |its: fn(&Pick) -> bool| {
                let ids = all.iter().filter(|p| its(p)).map(|p| &*p.id);
                ids.collect::<Vec<_>>().join(" ")
            };
            [of(|p| p.on), of(|p| p.listed), of(|p| p.free)]
        };
        let all = "claude opencode codex grok antigravity";
        assert_eq!(harnesses(&s), ["codex", "codex", all]);
        // A look at another one changes nothing.
        assert_eq!(s.change(Part::Harness, "claude"), None);
        assert_eq!(harnesses(&s), ["codex", "claude", all]);
        let models = s.picks(Part::Model, "");
        assert!(models.iter().all(|p| !p.on));
        assert_eq!(models[1].name, "haiku");
        let takes_over = Request::SetThreadProvider {
            thread_id: thread_id.clone(),
            provider: Provider::ClaudeCode,
            model: Some("haiku".into()),
        };
        let haiku = &models[1].id;
        assert_eq!(s.change(Part::Model, haiku), Some(takes_over));

        // In the middle of a turn none can take over, but its own may get another model.
        let mut busy = s.open_thread().unwrap().clone();
        busy.status = ThreadStatus::Working;
        s.apply_event(bunshn_protocol::Event::ThreadUpdated(busy));
        assert_eq!(harnesses(&s), ["codex", "codex", "codex"]);
        let models = s.picks(Part::Model, "");
        let on: Vec<_> = models.iter().filter(|p| p.on).collect();
        assert_eq!((on.len(), &*on[0].name), (1, "gpt-6-luna"));
        let default = Request::SetThreadOptions {
            thread_id: thread_id.clone(),
            model: None,
            permission_mode: PermissionMode::BypassPermissions,
        };
        assert_eq!(s.change(Part::Model, &models[0].id), Some(default));
        let effort = Some(bunshn_protocol::Effort::Low);
        let low = &s.picks(Part::Effort, "low")[0].id;
        let less = Request::SetThreadEffort { thread_id, effort };
        assert_eq!(s.change(Part::Effort, low), Some(less));

        // A look ends with its chat.
        s.change(Part::Harness, "grok");
        s.show(MessageTo::Thread(tid("d")));
        assert_eq!(harnesses(&s), ["claude", "claude", all]);
    }

    #[test]
    fn a_thread_shows_and_changes_what_its_agent_may_do() {
        let mut s = state();
        let thread_id = tid("newest");
        s.show(MessageTo::Thread(thread_id.clone()));
        let may = |s: &State| s.runs().map(|r| (r.mode, r.limits)).unwrap();
        assert_eq!(may(&s), ("Bypass".to_owned(), String::new()));
        let auto = s.picks(Part::Mode, "auto")[0].id.clone();
        // Its model stays, also while another harness is looked at.
        s.change(Part::Harness, "claude");
        let req = Request::SetThreadOptions {
            thread_id,
            model: Some("gpt-6-luna".into()),
            permission_mode: PermissionMode::Auto,
        };
        assert_eq!(s.change(Part::Mode, &auto), Some(req));
        // It counts once the computer says so, whoever changed it.
        assert_eq!(may(&s).0, "Bypass");
        let mut t = s.open_thread().unwrap().clone();
        t.permission_mode = PermissionMode::Plan;
        for (tools, limits) in [
            (vec![], "Only tools that read"),
            (vec!["edit", "web"], "Reads, and only: edit, web"),
        ] {
            t.tools = Some(tools.into_iter().map(str::to_owned).collect());
            s.apply_event(bunshn_protocol::Event::ThreadUpdated(t.clone()));
            assert_eq!(may(&s), ("Plan".to_owned(), limits.to_owned()));
        }
        let on: Vec<_> = s
            .picks(Part::Mode, "")
            .into_iter()
            .filter(|p| p.on)
            .collect();
        assert_eq!((on.len(), &*on[0].name), (1, "Plan"));
    }

    #[test]
    fn a_new_thread_can_be_for_no_project() {
        let mut s = state();
        let mut none = project("none", "No project");
        none.default_thread_id = tid("");
        s.projects.push(none);
        choose(&mut s, Part::Checkout, LOCAL);
        let to = s.open.clone().unwrap();
        let worktree = |s: &State, to| s.setup(to).unwrap().worktree;
        s.pick(Part::Checkout, &to_string(&(true, Some("dev"))).unwrap());
        assert!(worktree(&s, &to));
        choose(&mut s, Part::Project, "No project");
        let none = MessageTo::New(ProjectId("none".into()));
        assert_eq!(s.open, Some(none.clone()));
        // It has no repository.
        assert!(!worktree(&s, &none));
        assert_eq!(s.shown_setup().unwrap().checkout, "");
        // No thread is in it yet: it begins like the newest one.
        s.put(Unsent::nothing(none));
        assert_eq!(s.shown_setup().unwrap().agent, "Codex · gpt-6-luna");
        // One of a project that is gone does not begin.
        assert_eq!(s.setup(&MessageTo::New(ProjectId("gone".into()))), None);
    }

    #[test]
    fn a_new_thread_goes_to_another_project_with_its_text() {
        let mut s = state();
        let shop = s.open.clone().unwrap();
        s.offers.branches = Some((tid("d"), vec!["dev".into()]));
        choose(&mut s, Part::Checkout, "dev");
        s.type_text(shop.clone(), "Fix it".into());
        choose(&mut s, Part::Project, "One");
        // One moved there goes under the main one.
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

        // New thread in "One" is beside the main one, and stays there when "One" is picked again.
        let beside = MessageTo::New(ProjectId("one".into()));
        s.show(beside.clone());
        assert_eq!(s.pick(Part::Project, "one"), None);
        assert_eq!(s.open, Some(beside));

        // One that belongs under a thread stays.
        s.show(MessageTo::Child(ChildOf::Fork(tid("d"), None)));
        assert!(!s.shown_setup().unwrap().movable);
        let id = s.picks(Part::Project, "")[1].id.clone();
        assert_eq!(s.pick(Part::Project, &id), None);
    }
}
