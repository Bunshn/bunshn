//! One entry for a repository that is on several computers. Only what is shown is joined: every
//! project stays on its computer, and every request goes to one real project there.

use std::collections::{HashMap, HashSet};

use bunshn_protocol::{ORCHESTRATOR_PROJECT, Project, ProjectId, Request, Response, ThreadId};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::*;

use crate::BunshnApp;
use crate::env::{EnvId, LOCAL};
use crate::sidebar::icon;

/// How long a server has to say that it takes `ProjectFacts` before the older way is used.
const OLDER: std::time::Duration = std::time::Duration::from_secs(2);

/// What a project's menu has for linking it to one on another computer.
pub(crate) enum Link {
    Unlink,
    /// The likely ones first, each with "name · computer".
    Pick(Vec<(ProjectId, String)>),
    /// Why there is nothing to pick.
    Cannot(String),
}

/// Two projects that the user may want to link: the same name, and no remote settled it.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Offer {
    /// Where the offer is shown.
    pub at: ProjectId,
    pub with: ProjectId,
    /// The computer of `with`.
    pub computer: String,
}

/// A project that can be linked: "No project" and the orchestrator cannot.
pub(crate) fn real(p: &Project) -> bool {
    p.main_thread().is_some() && p.id.0 != ORCHESTRATOR_PROJECT
}

/// "Link to another computer…" or "Unlink" for a project's menu; nothing with one computer.
pub(crate) fn link_item(
    app: &Entity<BunshnApp>,
    id: &ProjectId,
    menu: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    const LINK: &str = "Link to another computer…";
    let Some(link) = app.read(cx).link_of(id) else {
        return menu;
    };
    let (app, id) = (app.clone(), id.clone());
    match link {
        Link::Unlink => menu.item(
            PopupMenuItem::new("Unlink")
                .icon(icon("unlink"))
                .on_click(move |_, _, cx| app.update(cx, |app, cx| app.show_apart(&id, cx))),
        ),
        Link::Cannot(why) => menu.item(
            PopupMenuItem::new(format!("{LINK} ({why})"))
                .icon(icon("link"))
                .disabled(true),
        ),
        Link::Pick(choices) => {
            menu.submenu_with_icon(Some(icon("link")), LINK, window, cx, move |menu, _, _| {
                link_choices(&app, &id, &choices, menu)
            })
        }
    }
}

/// One entry for each project that can be picked.
pub(crate) fn link_choices(
    app: &Entity<BunshnApp>,
    id: &ProjectId,
    choices: &[(ProjectId, String)],
    menu: PopupMenu,
) -> PopupMenu {
    choices
        .iter()
        .fold(menu.scrollable(true), |menu, (other, label)| {
            let (app, id, other) = (app.clone(), id.clone(), other.clone());
            menu.item(PopupMenuItem::new(label.clone()).on_click(move |_, _, cx| {
                app.update(cx, |app, cx| app.join_by_hand(&id, &other, cx))
            }))
        })
}

/// A git remote as `host/path`, so the https and ssh forms of it match. `None` for a folder on
/// this computer: the same path elsewhere is something else.
pub(crate) fn remote_key(url: &str) -> Option<String> {
    let url = url.trim();
    let (host, path) = match url.split_once("://") {
        Some(("file", _)) => return None,
        Some((_, rest)) => rest.split_once('/')?,
        None => {
            // `user@host:path`; one letter is a drive, a slash before the colon is a folder.
            let (host, path) = url.split_once(':')?;
            if host.len() < 2 || host.contains(['/', '\\']) {
                return None;
            }
            (host, path)
        }
    };
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let host = match host.rsplit_once(':') {
        Some((h, port)) if port.chars().all(|c| c.is_ascii_digit()) => h,
        _ => host,
    };
    let path = path.trim_matches('/');
    let path = path
        .strip_suffix(".git")
        .unwrap_or(path)
        .trim_end_matches('/');
    (!host.is_empty() && !path.is_empty()).then(|| format!("{}/{path}", host.to_ascii_lowercase()))
}

/// A project that may be part of an entry.
pub(crate) struct Candidate<'a> {
    pub id: &'a ProjectId,
    pub env: &'a str,
    /// [`remote_key`] of its remote.
    pub remote: Option<&'a str>,
}

/// Which projects show as one. A project that is alone is not in it.
#[derive(Debug, Default)]
pub(crate) struct Joined {
    /// Each member's entry, named by the member that stands for it.
    lead: HashMap<ProjectId, ProjectId>,
    members: HashMap<ProjectId, Vec<ProjectId>>,
}

impl Joined {
    /// The project that stands for the entry of `p`: itself when it is alone.
    pub fn lead<'a>(&'a self, p: &'a ProjectId) -> &'a ProjectId {
        self.lead.get(p).unwrap_or(p)
    }

    /// The projects of the entry of `p`, the lead first.
    pub fn members<'a>(&'a self, p: &'a ProjectId) -> &'a [ProjectId] {
        let found = self.lead.get(p).and_then(|l| self.members.get(l));
        found.map_or(std::slice::from_ref(p), Vec::as_slice)
    }

    pub fn is_joined(&self, p: &ProjectId) -> bool {
        self.lead.contains_key(p)
    }
}

/// Join `projects`, given in the order of the list: the first of an entry stands for it.
/// `by_hand` is what the user put together, `apart` what they took apart. Never two of one
/// computer. A computer with two projects of one remote is not guessed about.
pub(crate) fn join(
    projects: &[Candidate],
    by_hand: &[Vec<ProjectId>],
    apart: &HashSet<ProjectId>,
) -> Joined {
    let has_env =
        |group: &[usize], i: usize| group.iter().any(|g| projects[*g].env == projects[i].env);
    let mut taken = HashSet::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for hand in by_hand {
        let mut group = Vec::new();
        for id in hand {
            let found = projects.iter().position(|p| p.id == id);
            if let Some(i) = found.filter(|i| !taken.contains(i) && !has_env(&group, *i)) {
                group.push(i);
            }
        }
        if group.len() > 1 {
            taken.extend(group.iter().copied());
            groups.push(group);
        }
    }
    let mut seen = HashSet::new();
    for key in projects.iter().filter_map(|p| p.remote) {
        if !seen.insert(key) {
            continue;
        }
        let same: Vec<usize> = (0..projects.len())
            .filter(|i| projects[*i].remote == Some(key))
            .collect();
        let free: Vec<usize> = same
            .iter()
            .copied()
            .filter(|&i| {
                same.iter()
                    .filter(|j| projects[**j].env == projects[i].env)
                    .count()
                    == 1
            })
            .filter(|&i| !taken.contains(&i) && !apart.contains(projects[i].id))
            .collect();
        let by_user: Vec<usize> = (0..groups.len())
            .filter(|g| groups[*g].iter().any(|i| projects[*i].remote == Some(key)))
            .collect();
        match by_user[..] {
            // A third computer with the same repository belongs to what the user joined.
            [g] => {
                for i in free {
                    if !has_env(&groups[g], i) {
                        groups[g].push(i);
                        taken.insert(i);
                    }
                }
            }
            [] if free.len() > 1 => {
                taken.extend(free.iter().copied());
                groups.push(free);
            }
            _ => {}
        }
    }
    let mut out = Joined::default();
    for mut group in groups {
        group.sort_unstable();
        let ids: Vec<ProjectId> = group.iter().map(|i| projects[*i].id.clone()).collect();
        for id in &ids {
            out.lead.insert(id.clone(), ids[0].clone());
        }
        out.members.insert(ids[0].clone(), ids);
    }
    out
}

impl BunshnApp {
    /// Work out the entries again: after the list, a remote or a choice of the user changed.
    pub(crate) fn rejoin(&mut self) {
        // With one computer there is nothing to join.
        if self.envs.len() < 2 && self.joined.lead.is_empty() {
            return;
        }
        let keys: Vec<_> = (self.projects.iter())
            .filter(|p| p.main_thread().is_some())
            .map(|p| {
                let env = self.project_env.get(&p.id).map_or(LOCAL, String::as_str);
                let remote = self.remotes.get(&p.id).and_then(Option::as_deref);
                (&p.id, env, remote)
            })
            .collect();
        let candidates: Vec<_> = keys
            .into_iter()
            .map(|(id, env, remote)| Candidate { id, env, remote })
            .collect();
        let mut apart = self.settings.apart.clone();
        let ids = self.projects.iter().map(|p| &p.id);
        apart.extend(ids.filter(|p| self.kept_apart(p)).cloned());
        self.joined = join(&candidates, &self.linked_groups(), &apart);
        self.overview.version += 1;
    }

    /// Ask each computer for the remotes it was not asked for on this connection, one project at
    /// a time: `git status` can take long, and nothing waits for it.
    pub(crate) fn ask_remotes(&mut self, cx: &mut Context<Self>) {
        if self.envs.len() < 2 {
            return;
        }
        let mut told: Vec<(EnvId, Vec<ProjectId>)> = Vec::new();
        for env in &self.envs {
            if !env.connected() {
                continue;
            }
            let ask: Vec<(ProjectId, ThreadId)> = (self.projects.iter())
                .filter(|p| self.project_env.get(&p.id) == Some(&env.cfg.id))
                .filter(|p| !self.asked_remotes.contains(&p.id))
                .filter_map(|p| Some((p.id.clone(), p.main_thread()?.clone())))
                .collect();
            if ask.is_empty() {
                continue;
            }
            self.asked_remotes
                .extend(ask.iter().map(|(p, _)| p.clone()));
            // One cheap request for all, from a server that takes it.
            if self.facts.servers.contains(&env.cfg.id) {
                let env = env.cfg.id.clone();
                told.push((env, ask.into_iter().map(|(p, _)| p).collect()));
                continue;
            }
            let (id, cmds) = (env.cfg.id.clone(), env.cmds.clone());
            cx.spawn(async move |this, cx| {
                // A server that takes `ProjectFacts` says so right after connecting.
                cx.background_executor().timer(OLDER).await;
                let newer = this.read_with(cx, |app, _| app.facts.servers.contains(&id));
                if newer.unwrap_or(true) {
                    return;
                }
                for (project, thread_id) in ask {
                    let (reply, rx) = async_channel::bounded(1);
                    let req = Request::GetGitStatus { thread_id };
                    if cmds.try_send(crate::net::Cmd { req, reply }).is_err() {
                        break;
                    }
                    // Dropped with the connection: the next one asks again.
                    let Ok(answer) = rx.recv().await else { break };
                    let known = this.update(cx, |app, cx| {
                        let new = match answer {
                            Ok(Response::GitStatus(status)) => {
                                let key = status.remote_url.as_deref().and_then(remote_key);
                                app.remotes.insert(project, key.clone()) != Some(key)
                            }
                            // An error says nothing: no git, or not just now. What was known
                            // stays; that it was asked is what an offer waits for.
                            _ => {
                                let new = !app.remotes.contains_key(&project);
                                app.remotes.entry(project).or_insert(None);
                                new
                            }
                        };
                        if new {
                            app.remember_seen(&id);
                            app.rejoin();
                            cx.notify();
                        }
                    });
                    if known.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        for (env, projects) in told {
            self.ask_facts(&env, projects, false, cx);
        }
    }

    /// The connection to `env` is gone: ask again on the next one. What it said stays, so its
    /// threads stay in their entries.
    pub(crate) fn forget_asked(&mut self, env: &str) {
        let envs = &self.project_env;
        self.asked_remotes
            .retain(|p| envs.get(p).is_some_and(|e| e != env));
    }

    /// The computer's name and whether it is there, for a project in a joined entry.
    pub(crate) fn host_of(&self, p: &ProjectId) -> Option<(&str, bool)> {
        let env = self.joined.is_joined(p).then(|| self.env_of_project(p))?;
        Some((&env.cfg.name, env.connected()))
    }

    /// The project of the entry of `p` on `env`.
    pub(crate) fn member_on(&self, p: &ProjectId, env: &str) -> Option<ProjectId> {
        let members = self.joined.members(p);
        let on = |m: &&ProjectId| self.env_of_project(m).cfg.id == env;
        members.iter().find(on).cloned()
    }

    /// Where a new thread of the entry of `p` starts: the computer used last for it, else this
    /// one, never one that is off while another is there.
    pub(crate) fn preferred(&self, p: &ProjectId) -> ProjectId {
        let members = self.joined.members(p);
        let there = |m: &&ProjectId| self.env_of_project(m).connected();
        let used = self.settings.last_used.iter().rev();
        used.filter(|u| members.contains(u))
            .find(there)
            .or_else(|| {
                let mine = |m: &&ProjectId| self.env_of_project(m).cfg.id == LOCAL;
                members.iter().filter(mine).find(there)
            })
            .or_else(|| members.iter().find(there))
            .unwrap_or(p)
            .clone()
    }

    /// Something was sent to this project: its computer is the entry's first choice from now.
    /// Also noted while it is alone: it may be joined later.
    pub(crate) fn note_used(&mut self, p: &ProjectId) {
        if self.envs.len() < 2 || self.settings.last_used.last() == Some(p) {
            return;
        }
        let members = self.joined.members(p);
        self.settings.last_used.retain(|u| !members.contains(u));
        self.settings.last_used.push(p.clone());
        self.save_settings();
    }

    /// What the menu of `p` has for linking; `None` with one computer and for what is no
    /// project of its own.
    pub(crate) fn link_of(&self, p: &ProjectId) -> Option<Link> {
        if self.envs.len() < 2 || !self.projects.iter().any(|q| &q.id == p && real(q)) {
            return None;
        }
        // Also while the other computer is off and its project unknown.
        if self.joined.is_joined(p) || self.saved_link(p) {
            return Some(Link::Unlink);
        }
        let mine = &self.env_of_project(p).cfg.id;
        let name = |p: &ProjectId| {
            let found = self.projects.iter().find(|q| &q.id == p);
            found.map(|q| q.name.to_lowercase())
        };
        let remote = |p: &ProjectId| self.remotes.get(p).and_then(Option::as_ref);
        let mut choices = self.join_choices(p);
        let here = |m: &ProjectId| self.env_of_project(m).connected();
        choices.retain(|(q, _)| self.joined.members(q).iter().any(here));
        // The same name or repository first; else as the list has them.
        choices.sort_by_key(|(q, _)| {
            let same_repo = remote(p).is_some() && remote(p) == remote(q);
            !(same_repo || name(p) == name(q))
        });
        if !choices.is_empty() {
            return Some(Link::Pick(choices));
        }
        let others = || self.envs.iter().filter(|e| &e.cfg.id != mine);
        let there: Vec<_> = others().filter(|e| e.connected()).collect();
        let names = |envs: Vec<&crate::env::Env>| {
            let names: Vec<_> = envs.iter().map(|e| e.cfg.name.as_str()).collect();
            names.join(", ")
        };
        let has_one = self.projects.iter().any(|q| {
            let env = self.env_of_project(&q.id);
            real(q) && &env.cfg.id != mine && env.connected()
        });
        Some(Link::Cannot(if there.is_empty() {
            let off: Vec<_> = others().collect();
            let is = if off.len() > 1 { "are" } else { "is" };
            format!("{} {is} off", names(off))
        } else if has_one {
            format!("all on {} are linked", names(there))
        } else {
            format!("no project on {}", names(there))
        }))
    }

    /// Whether the user linked `p` by hand to a project that is still there, or may be: one that
    /// is unknown while every computer is connected is gone.
    fn saved_link(&self, p: &ProjectId) -> bool {
        let away = self.envs.iter().any(|e| !e.connected());
        let known = |m: &ProjectId| m != p && self.projects.iter().any(|q| &q.id == m);
        let groups = self.settings.joined.iter().filter(|g| g.contains(p));
        let here = groups.flatten().any(|m| known(m) || (m != p && away));
        // By the computers' records: a partner that is there has to name `p` too.
        let names_back = |m: &ProjectId| self.linked_of(m).is_some_and(|l| l.contains(p));
        let kept = self.linked_of(p).unwrap_or_default();
        // What a computer keeps of one this device does not know is no link here.
        here || kept.iter().any(|m| known(m) && names_back(m))
    }

    /// A removed project is in no link any more.
    pub(crate) fn forget_link(&mut self, p: &ProjectId) {
        let joined = &mut self.settings.joined;
        if !joined.iter().any(|g| g.contains(p)) {
            return;
        }
        for group in joined.iter_mut() {
            group.retain(|m| m != p);
        }
        joined.retain(|g| g.len() > 1);
        self.save_settings();
    }

    /// Where a link is offered: exactly two projects have a name, on two computers that are
    /// there, both asked for their remote, and neither linked, unlinked or dismissed before.
    pub(crate) fn offers(&self) -> Vec<Offer> {
        if self.envs.len() < 2 {
            return Vec::new();
        }
        // What a project may be the same as: those of its name, and those that hold one of its
        // repositories. Offered only where that is one other, both ways.
        let mut names: HashMap<String, Vec<&ProjectId>> = HashMap::new();
        let mut repos: HashMap<String, Vec<&ProjectId>> = HashMap::new();
        for p in self.projects.iter().filter(|p| real(p)) {
            names.entry(p.name.to_lowercase()).or_default().push(&p.id);
            let told = self.facts.told.get(&p.id);
            for (key, _) in told.into_iter().flat_map(crate::facts::repo_keys) {
                repos.entry(key).or_default().push(&p.id);
            }
        }
        let s = &self.settings;
        let free = |p: &ProjectId| {
            !self.joined.is_joined(p)
                && !self.saved_link(p)
                && !s.apart.contains(p)
                && !self.kept_apart(p)
                && !s.no_offer.contains(p)
                && self.remotes.contains_key(p)
                && self.env_of_project(p).connected()
        };
        let differ = |a: &ProjectId, b: &ProjectId| {
            let remote = |p| self.remotes.get(p).and_then(Option::as_ref);
            matches!((remote(a), remote(b)), (Some(a), Some(b)) if a != b)
        };
        type Alike<'a> = HashMap<&'a ProjectId, HashSet<&'a ProjectId>>;
        let (mut named, mut held) = (Alike::new(), Alike::new());
        let by_name = names.values().map(|g| (true, g));
        for (by_name, group) in by_name.chain(repos.values().map(|g| (false, g))) {
            for &a in group {
                for &b in group {
                    if a != b && !differ(a, b) {
                        let like = if by_name { &mut named } else { &mut held };
                        like.entry(a).or_default().insert(b);
                    }
                }
            }
        }
        // The only one that is like it: by name, and by repositories where no name says so.
        let only = |p: &ProjectId| {
            let all = named.get(p).or_else(|| held.get(p));
            let all = all.filter(|all| all.len() == 1)?;
            all.iter().next().copied()
        };
        // In the order of the list, so that the rows do not move.
        let mut shown = HashSet::new();
        (self.projects.iter())
            .filter_map(|p| {
                let (at, with) = (&p.id, only(&p.id)?);
                if only(with) != Some(at) || !free(at) || !free(with) || !shown.insert(with) {
                    return None;
                }
                shown.insert(at);
                let (a, b) = (self.env_of_project(at), self.env_of_project(with));
                (a.cfg.id != b.cfg.id).then(|| Offer {
                    at: at.clone(),
                    with: with.clone(),
                    computer: b.cfg.name.clone(),
                })
            })
            .collect()
    }

    /// The offer for these two is not wanted: never again.
    pub(crate) fn dismiss_offer(&mut self, offer: &Offer, cx: &mut Context<Self>) {
        let both = [offer.at.clone(), offer.with.clone()];
        self.settings.no_offer.extend(both);
        self.save_settings();
        cx.notify();
    }

    /// What the computers link to `p` and names it back.
    fn named_back(&self, p: &ProjectId) -> Vec<ProjectId> {
        let back = |o: &&ProjectId| self.linked_of(o).is_some_and(|l| l.contains(p));
        let others = self.linked_of(p).unwrap_or_default().iter();
        others.filter(back).cloned().collect()
    }

    /// "Unlink": take the entry of `p` apart, for good.
    pub(crate) fn show_apart(&mut self, p: &ProjectId, cx: &mut Context<Self>) {
        // What the computers link to `p` and names it back.
        // Saved with `p`, but not shown with it while others of that link are one entry: a
        // second project of one computer. Only it leaves.
        let shown = |m: &ProjectId| self.joined.is_joined(m);
        let spare = !shown(p)
            && ((self.settings.joined.iter().filter(|g| g.contains(p)))
                .flatten()
                .any(shown)
                || self.named_back(p).iter().any(shown));
        let mut members = self.joined.members(p).to_vec();
        if !spare {
            for m in members.clone() {
                let back = self.named_back(&m).into_iter();
                let new: Vec<_> = back.filter(|o| !members.contains(o)).collect();
                members.extend(new);
            }
            // Every saved link with a part in the entry, also with computers that are off.
            let saved =
                (self.settings.joined.iter()).filter(|g| g.iter().any(|m| members.contains(m)));
            let saved: Vec<_> = saved.flatten().cloned().collect();
            members.extend(saved);
        }
        members.sort_by(|a, b| a.0.cmp(&b.0));
        members.dedup();
        for group in &mut self.settings.joined {
            group.retain(|g| !members.contains(g));
        }
        self.settings.joined.retain(|g| g.len() > 1);
        // Said on the computers that keep links; this device remembers the others.
        for m in members {
            let env = &self.env_of_project(&m).cfg.id;
            if self.projects.iter().any(|q| q.id == m) && self.keeps_links(env) {
                self.settings.apart.remove(&m);
                self.say_link(&m, Vec::new(), cx);
            } else {
                self.settings.apart.insert(m);
            }
        }
        self.save_settings();
        self.rejoin();
        cx.notify();
    }

    /// "Link to another computer…": one entry for both, by the user's word.
    pub(crate) fn join_by_hand(&mut self, a: &ProjectId, b: &ProjectId, cx: &mut Context<Self>) {
        let mut both = self.joined.members(a).to_vec();
        both.extend_from_slice(self.joined.members(b));
        // And what the computers have linked to one of them, shown or not.
        for m in both.clone() {
            for other in self.linked_of(&m).unwrap_or_default() {
                if !both.contains(other) && self.linked_of(other).is_some_and(|l| l.contains(&m)) {
                    both.push(other.clone());
                }
            }
        }
        let s = &mut self.settings;
        // Also those linked before whose computer is off just now; the new ones first.
        let before: Vec<_> = (s.joined.iter())
            .filter(|g| g.iter().any(|m| both.contains(m)))
            .flatten()
            .filter(|m| !both.contains(m))
            .cloned()
            .collect();
        both.extend(before);
        for group in &mut s.joined {
            group.retain(|g| !both.contains(g));
        }
        s.joined.retain(|g| g.len() > 1);
        s.apart.retain(|g| !both.contains(g));
        let keeps = |m: &ProjectId| {
            let known = self.projects.iter().any(|q| &q.id == m);
            known && self.keeps_links(&self.env_of_project(m).cfg.id)
        };
        let keepers: Vec<_> = both.iter().filter(|m| keeps(m)).cloned().collect();
        // A computer of an older version has no record: this device keeps the link too.
        if keepers.len() < both.len() {
            self.settings.joined.push(both.clone());
        }
        for m in keepers {
            let mut others: Vec<_> = both.iter().filter(|o| **o != m).cloned().collect();
            // Its links to computers this device does not have stay: the user's other devices
            // made them.
            let had = self.linked_of(&m).unwrap_or_default().iter();
            let elsewhere = |o: &&ProjectId| !self.projects.iter().any(|q| &q.id == *o);
            let kept: Vec<_> = had.filter(elsewhere).cloned().collect();
            let new: Vec<_> = kept.into_iter().filter(|o| !others.contains(o)).collect();
            others.extend(new);
            self.say_link(&m, others, cx);
        }
        self.save_settings();
        self.rejoin();
        cx.notify();
    }

    /// Rename the entry of `p`: on every computer of it that is there.
    pub(crate) fn rename_project(&mut self, p: &ProjectId, name: &str, cx: &mut Context<Self>) {
        let joined = self.joined.is_joined(p);
        let mut missed = Vec::new();
        for project_id in self.joined.members(p).to_vec() {
            // Alone, the request goes as ever and says itself that it was lost.
            let env = self.env_of_project(&project_id);
            if joined && !env.connected() {
                missed.push(env.cfg.name.clone());
                continue;
            }
            let name = name.to_owned();
            self.fire(Request::RenameProject { project_id, name }, cx);
        }
        if !missed.is_empty() {
            let on = missed.join(", ");
            self.error = Some(format!("Not renamed on {on}: not connected"));
            cx.notify();
        }
    }

    /// What the entry of `p` can be joined with: entries on other computers only, each as its
    /// lead and "name · computer".
    pub(crate) fn join_choices(&self, p: &ProjectId) -> Vec<(ProjectId, String)> {
        let envs = |p: &ProjectId| -> HashSet<EnvId> {
            let its = self.joined.members(p).iter();
            its.map(|m| self.env_of_project(m).cfg.id.clone()).collect()
        };
        let mine = envs(p);
        (self.projects.iter())
            .filter(|q| real(q) && self.joined.lead(&q.id) == &q.id)
            .filter(|q| envs(&q.id).is_disjoint(&mine))
            .map(|q| {
                let env = &self.env_of_project(&q.id).cfg.name;
                (q.id.clone(), format!("{} · {env}", q.name))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn both_forms_of_a_remote_match() {
        let key = Some("example.com/team/shop".to_owned());
        for url in [
            "https://example.com/team/shop.git",
            "https://Example.com/team/shop/",
            "git@example.com:team/shop.git",
            "ssh://git@example.com:2222/team/shop",
        ] {
            assert_eq!(remote_key(url), key, "{url}");
        }
        assert_ne!(remote_key("git@example.com:other/shop.git"), key, "a fork");
        for url in [
            "../shop",
            "/srv/shop.git",
            r"C:\repos\shop",
            "C:/repos/shop",
            "file:///srv/shop",
        ] {
            assert_eq!(remote_key(url), None, "{url}");
        }
    }

    /// Projects as `id@env` with a remote; the entries as their ids.
    fn entries(projects: &[(&str, &str)], by_hand: &[&[&str]], apart: &[&str]) -> Vec<String> {
        let id = |s: &str| ProjectId(s.to_owned());
        let ids: Vec<ProjectId> = projects.iter().map(|(p, _)| id(p)).collect();
        let candidates: Vec<_> = projects
            .iter()
            .zip(&ids)
            .map(|((p, remote), id)| Candidate {
                id,
                env: p.split_once('@').map_or("", |(_, e)| e),
                remote: (!remote.is_empty()).then_some(*remote),
            })
            .collect();
        let by_hand: Vec<Vec<_>> = by_hand
            .iter()
            .map(|g| g.iter().map(|p| id(p)).collect())
            .collect();
        let apart = apart.iter().map(|p| id(p)).collect();
        let joined = join(&candidates, &by_hand, &apart);
        let leads = ids
            .iter()
            .filter(|p| joined.is_joined(p) && joined.lead(p) == *p);
        leads
            .map(|p| {
                let m: Vec<_> = joined.members(p).iter().map(|m| m.0.as_str()).collect();
                m.join("+")
            })
            .collect()
    }

    #[core::prelude::v1::test]
    fn which_projects_show_as_one() {
        let two = [("s@a", "r"), ("t@b", "r"), ("u@a", "other"), ("v@b", "")];
        assert_eq!(entries(&two, &[], &[]), ["s@a+t@b"]);
        assert_eq!(
            entries(&two, &[], &["s@a", "t@b"]),
            [""; 0],
            "shown separately"
        );
        assert_eq!(
            entries(&two, &[&["u@a", "v@b"]], &[]),
            ["s@a+t@b", "u@a+v@b"]
        );
        // One computer: two clones are two projects.
        assert_eq!(entries(&[("s@a", "r"), ("t@a", "r")], &[], &[]), [""; 0]);
        // Two clones on one computer: not guessed, while the others still join.
        let clones = [("s@a", "r"), ("t@a", "r"), ("u@b", "r")];
        assert_eq!(entries(&clones, &[], &[]), [""; 0]);
        let three = [("s@a", "r"), ("t@a", "r"), ("u@b", "r"), ("v@c", "r")];
        assert_eq!(entries(&three, &[], &[]), ["u@b+v@c"]);
        assert_eq!(
            entries(&three, &[&["t@a", "u@b"]], &[]),
            ["t@a+u@b+v@c"],
            "by hand settles which clone"
        );
        // By hand, but two of one computer, or one that is gone.
        assert_eq!(entries(&two, &[&["s@a", "u@a"]], &[]), ["s@a+t@b"]);
        assert_eq!(
            entries(&[("s@a", ""), ("t@b", "")], &[&["s@a", "gone@c"]], &[]),
            [""; 0]
        );
    }
}

#[cfg(test)]
mod window_tests {
    use bunshn_protocol::{GitStatus, ThreadStatus};
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use crate::BunshnApp;
    use crate::join::{Link, Offer};
    use crate::net::{Cmd, Status};
    use bunshn_protocol::{ProjectId, Request, Response};

    fn status(url: &str) -> Response {
        Response::GitStatus(GitStatus {
            branch: None,
            upstream: None,
            ahead: 0,
            behind: 0,
            dirty_files: Vec::new(),
            is_worktree: false,
            remote_url: Some(url.to_owned()),
            default_branch: None,
        })
    }

    /// The remotes asked of a computer, answered with `url`; the others are dropped.
    fn answer(asked: &async_channel::Receiver<Cmd>, url: &str) -> usize {
        std::iter::from_fn(|| asked.try_recv().ok())
            .filter(|c| matches!(c.req, Request::GetGitStatus { .. }))
            .map(|c| _ = c.reply.try_send(Ok(status(url))))
            .count()
    }

    /// A server that does not say it takes `ProjectFacts` is asked the older way.
    fn past_older(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(3));
        cx.run_until_parked();
    }

    /// Neither folder is a git repository: every question for a remote fails.
    fn refuse(asked: &async_channel::Receiver<Cmd>) {
        for c in std::iter::from_fn(|| asked.try_recv().ok()) {
            _ = c.reply.try_send(Err("not a git repository".into()));
        }
    }

    #[gpui_kit::test]
    fn folders_without_git_are_offered_and_stay_linked(cx: &mut TestAppContext) {
        let (app, cx) = crate::drawn::main_window(cx);
        let (mine, asked) = async_channel::unbounded();
        let (theirs, their_asked) = async_channel::unbounded();
        let (shop, far) = (ProjectId("shop".into()), ProjectId("far".into()));
        let project = |id: &str, thread: &str| {
            let mut p = crate::drawn::project(id, thread);
            p.name = "Shop".into();
            p
        };
        app.update_in(cx, |app, window, cx| {
            app.envs[0].cmds = mine;
            app.envs[0].status = Status::Connected;
            let local = app.envs[0].cfg.id.clone();
            app.put_project(local, project("shop", "t1"));
            assert!(app.link_of(&shop).is_none(), "one computer");

            let server = crate::remote::window_tests::server("aa", "1");
            app.add_environment(server, "devbox", window, cx);
            app.envs[1].status = Status::Disconnected("gone".into());
            assert!(matches!(
                app.link_of(&shop),
                Some(Link::Cannot(why)) if why == "devbox is off"
            ));
            app.envs[1].cmds = theirs.clone();
            app.envs[1].status = Status::Connected;
            assert!(matches!(
                app.link_of(&shop),
                Some(Link::Cannot(why)) if why == "no project on devbox"
            ));
            let devbox = app.envs[1].cfg.id.clone();
            app.put_project(devbox, project("far", "t2"));
            assert!(app.offers().is_empty(), "not before both have answered");
            app.ask_remotes(cx);
        });
        past_older(cx);
        refuse(&asked);
        refuse(&their_asked);
        cx.run_until_parked();

        app.update_in(cx, |app, _, cx| {
            let offer = Offer {
                at: shop.clone(),
                with: far.clone(),
                computer: "devbox".into(),
            };
            assert_eq!(app.offers(), std::slice::from_ref(&offer));
            assert!(!app.joined.is_joined(&shop), "never by name alone");
            assert!(matches!(app.link_of(&shop), Some(Link::Pick(c)) if c[0].0 == far));

            app.dismiss_offer(&offer, cx);
            assert!(app.offers().is_empty());
            app.join_by_hand(&shop, &far, cx);
            assert_eq!(app.joined.members(&far), [shop.clone(), far.clone()]);
            assert!(matches!(app.link_of(&far), Some(Link::Unlink)));

            // A reconnect, then a restart: only what was saved.
            app.forget_asked(&app.envs[1].cfg.id.clone());
            app.ask_remotes(cx);
        });
        past_older(cx);
        refuse(&their_asked);
        cx.run_until_parked();
        app.update_in(cx, |app, _, cx| {
            assert!(app.joined.is_joined(&far), "after a reconnect");
            let saved = serde_json::to_string(&app.settings).unwrap();
            app.settings = serde_json::from_str(&saved).unwrap();
            app.joined = Default::default();
            app.remotes.clear();
            app.rejoin();
            assert_eq!(app.joined.members(&far), [shop.clone(), far.clone()]);
            assert!(app.settings.no_offer.contains(&far));

            // The other computer's project is not known yet: the link is still there.
            let theirs = app.projects.pop().unwrap();
            app.envs[1].status = Status::Disconnected("off".into());
            app.rejoin();
            assert!(matches!(app.link_of(&shop), Some(Link::Unlink)));
            app.settings.no_offer.clear();
            assert!(app.offers().is_empty());
            app.projects.push(theirs);
            app.envs[1].status = Status::Connected;
            app.rejoin();
            assert!(app.joined.is_joined(&shop));

            app.show_apart(&far, cx);
            assert!(!app.joined.is_joined(&shop) && app.offers().is_empty());
        });
        crate::drawn::quit(cx);
    }

    /// A window with Local and `others` computers, all connected, and these projects, each on
    /// the computer of its number (0 is Local).
    fn computers<'a>(
        cx: &'a mut TestAppContext,
        others: usize,
        projects: &[(&str, usize)],
    ) -> (Entity<BunshnApp>, &'a mut VisualTestContext) {
        let (app, cx) = crate::drawn::main_window(cx);
        app.update_in(cx, |app, window, cx| {
            for n in 0..others {
                let port = (n + 1).to_string();
                let server = crate::remote::window_tests::server(&format!("a{n}"), &port);
                app.add_environment(server, &format!("box{}", n + 1), window, cx);
            }
            for env in &mut app.envs {
                env.status = Status::Connected;
            }
            for (i, (name, env)) in projects.iter().enumerate() {
                let env = app.envs[*env].cfg.id.clone();
                app.put_project(env, crate::drawn::project(name, &format!("t{i}")));
            }
        });
        (app, cx)
    }

    fn id(name: &str) -> ProjectId {
        ProjectId(name.to_owned())
    }

    /// Saved links as names, each group sorted.
    fn saved(app: &BunshnApp) -> Vec<String> {
        let groups = app.settings.joined.iter().map(|g| {
            let mut names: Vec<_> = g.iter().map(|p| p.0.as_str()).collect();
            names.sort_unstable();
            names.join("+")
        });
        groups.collect()
    }

    #[gpui_kit::test]
    fn a_removed_project_leaves_no_link_behind(cx: &mut TestAppContext) {
        let (app, cx) = computers(cx, 1, &[("shop", 0), ("far", 1)]);
        app.update_in(cx, |app, window, cx| {
            app.join_by_hand(&id("shop"), &id("far"), cx);
            app.project_removed(&id("far"), window, cx);
            assert!(saved(app).is_empty());

            // Removed while the app was closed: saved still, but it links nothing.
            app.settings.joined = vec![vec![id("shop"), id("gone")]];
            app.rejoin();
            assert!(matches!(app.link_of(&id("shop")), Some(Link::Cannot(_))));
            app.envs[1].status = Status::Disconnected("off".into());
            assert!(matches!(app.link_of(&id("shop")), Some(Link::Unlink)));
        });
        crate::drawn::quit(cx);
    }

    #[gpui_kit::test]
    fn unlinking_a_second_project_of_a_computer_leaves_the_entry(cx: &mut TestAppContext) {
        let projects = [("shop", 0), ("far1", 1), ("far2", 1)];
        let (app, cx) = computers(cx, 1, &projects);
        app.update_in(cx, |app, _, cx| {
            app.settings.joined = vec![vec![id("shop"), id("far1"), id("far2")]];
            app.rejoin();
            assert!(!app.joined.is_joined(&id("far2")));
            app.show_apart(&id("far2"), cx);
            assert_eq!(saved(app), ["far1+shop"]);
            assert!(app.joined.is_joined(&id("shop")));
        });
        crate::drawn::quit(cx);
    }

    #[gpui_kit::test]
    fn unlinking_takes_apart_also_those_on_computers_that_are_off(cx: &mut TestAppContext) {
        // "far" and "tow" are unknown: their computers have not connected since the start.
        let (app, cx) = computers(cx, 3, &[("shop", 0), ("lap", 1)]);
        app.update_in(cx, |app, _, cx| {
            app.envs[2].status = Status::Disconnected("off".into());
            app.envs[3].status = Status::Disconnected("off".into());
            app.settings.joined = vec![vec![id("lap"), id("far"), id("tow")]];
            for p in ["shop", "lap"] {
                app.remotes.insert(id(p), Some("example.com/shop".into()));
            }
            app.rejoin();
            assert!(app.joined.is_joined(&id("shop")));
            app.show_apart(&id("shop"), cx);
            assert!(saved(app).is_empty());
            for p in ["shop", "lap", "far", "tow"] {
                // This computer's own go into its record, the others stay with the device.
                let apart = app.settings.apart.contains(&id(p)) || app.kept_apart(&id(p));
                assert!(apart, "{p}");
            }
        });
        crate::drawn::quit(cx);
    }

    #[gpui_kit::test]
    fn a_second_computer_joins_and_the_first_alone_is_left_as_it_was(cx: &mut TestAppContext) {
        let (app, cx) = crate::drawn::main_window(cx);
        let (mine, asked) = async_channel::unbounded();
        app.update_in(cx, |app, window, cx| {
            app.envs[0].cmds = mine;
            app.envs[0].status = Status::Connected;
            let local = app.envs[0].cfg.id.clone();
            app.put_project(local.clone(), crate::drawn::project("shop", "t1"));
            let mut main = crate::drawn::working(1);
            (main.project_id.0, main.status) = ("shop".into(), ThreadStatus::Idle);
            app.threads = vec![main].into();
            // One computer: nothing is asked, joined or tagged.
            app.ask_remotes(cx);
            assert_eq!(answer(&asked, "git@example.com:team/shop"), 0);
            assert!(app.host_of(&ProjectId("shop".into())).is_none());

            app.add_environment(
                crate::remote::window_tests::server("aa", "1"),
                "devbox",
                window,
                cx,
            );
        });
        let (theirs, their_asked) = async_channel::unbounded();
        app.update_in(cx, |app, _, cx| {
            let devbox = app.envs[1].cfg.id.clone();
            app.envs[1].cmds = theirs;
            app.envs[1].status = Status::Connected;
            app.put_project(devbox.clone(), crate::drawn::project("far", "t2"));
            let mut main = crate::drawn::working(2);
            (main.project_id.0, main.status) = ("far".into(), ThreadStatus::Idle);
            app.threads.push(main);
            app.ask_remotes(cx);
            app.ask_remotes(cx);
        });
        past_older(cx);
        assert_eq!(answer(&asked, "git@example.com:team/shop.git"), 1, "once");
        assert_eq!(answer(&their_asked, "https://example.com/team/shop"), 1);
        cx.run_until_parked();

        let (shop, far) = (ProjectId("shop".into()), ProjectId("far".into()));
        app.update_in(cx, |app, window, cx| {
            assert_eq!(app.joined.members(&far), [shop.clone(), far.clone()]);
            assert_eq!(app.host_of(&far), Some(("devbox", true)));
            // The newly joined computer is not the first choice, until something is sent there.
            assert_eq!(app.preferred(&far), shop);
            // With no draft, a thread that is not the main one stays as it is.
            let mut other = crate::drawn::working(3);
            (other.project_id, other.status) = (shop.clone(), ThreadStatus::Idle);
            app.threads.push(other);
            app.selected = Some(bunshn_protocol::ThreadId("t3".into()));
            app.set_host("devbox", window, cx);
            assert_eq!(app.selected.as_ref().unwrap().0, "t3");

            // Picking the computer in the message box takes what is typed along.
            app.start_draft(shop.clone(), window, cx);
            app.input
                .update(cx, |i, cx| i.set_value("fix the till", window, cx));
            app.set_host("devbox", window, cx);
            assert_eq!(app.draft.as_ref().unwrap().project_id, far);
            assert_eq!(app.input.read(cx).value(), "fix the till");
            app.note_used(&far);
            assert_eq!(app.preferred(&shop), far);

            // It goes away: still in the entry, not to be picked, and nothing is lost.
            app.set_host("This computer", window, cx);
            app.envs[1].status = Status::Disconnected("gone".into());
            app.forget_asked(&app.envs[1].cfg.id.clone());
            app.set_host("devbox", window, cx);
            assert_eq!(app.draft.as_ref().unwrap().project_id, shop);
            assert_eq!(app.input.read(cx).value(), "fix the till");
            assert_eq!(app.host_of(&far), Some(("devbox", false)));
            assert_eq!(app.preferred(&far), shop);

            // Its automations go to its computer whatever is open.
            app.envs[1].status = Status::Connected;
            app.automations.clear();
            // As is removing its project with the stashes.
            let remove = Request::RemoveProjectStashed {
                project_id: far.clone(),
                stashes: bunshn_protocol::StashFate::KeepAsBranch,
            };
            assert_eq!(app.route(&remove).cfg.id, app.envs[1].cfg.id);
            let run = Request::RunAutomation { id: "a".into() };
            assert_eq!(app.route(&run).cfg.id, app.envs[0].cfg.id);

            // Shown separately, also for the next answer; put together again by hand.
            app.show_apart(&far, cx);
            assert!(!app.joined.is_joined(&shop) && !app.joined.is_joined(&far));
            assert_eq!(
                app.join_choices(&shop),
                [(far.clone(), "far · devbox".to_owned())]
            );
            app.join_by_hand(&shop, &far, cx);
            assert_eq!(app.joined.members(&far), [shop.clone(), far.clone()]);

            app.remove_environment(&app.envs[1].cfg.id.clone(), window, cx);
            assert!(!app.joined.is_joined(&shop));
            assert_eq!(app.projects.len(), 1);
        });
        crate::drawn::quit(cx);
    }
}
