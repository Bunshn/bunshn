//! Where a project lives: what its folders hold on each computer (`Request::ProjectFacts`), and
//! the names kept of the projects of computers that are off. Nothing here polls: a computer is
//! asked for the remotes once per connection, and for the rest when a card or page opens.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bunshn_client::server_update::Known;
use bunshn_protocol::{
    FACTS_REPOS, Project, ProjectFacts, ProjectId, ProjectLink, Request, Response, ThreadId,
};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::BunshnApp;
use crate::env::{EnvId, LOCAL};
use crate::join::{real, remote_key};
use crate::theme::{self, Palette};

/// The least time between two full asks for a project.
const AGAIN: Duration = Duration::from_secs(30);
/// The most of a name, branch or remote that is kept of an answer.
const LONGEST: usize = 400;

/// What the computers told of their projects, for as long as the app runs.
#[derive(Default)]
pub(crate) struct Facts {
    /// The computers that answer `Request::ProjectFacts` on this connection.
    pub servers: HashSet<EnvId>,
    pub told: HashMap<ProjectId, ProjectFacts>,
    asked: HashMap<ProjectId, Instant>,
    /// Whose card stays away: its heading was pressed, and a menu may be where the card would be.
    pub card_mute: Option<ProjectId>,
}

/// A computer and the projects it had when the app last saw it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SeenComputer {
    pub env: EnvId,
    /// Unix milliseconds.
    pub at: i64,
    pub projects: Vec<SeenProject>,
    /// It keeps links itself (`ProjectLink`).
    pub keeps_links: bool,
}

/// Names only: no thread title and no text.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SeenProject {
    pub id: String,
    pub name: String,
    pub main_thread: String,
    /// What matches it on another computer, so that its entry holds while its computer is off.
    pub remote: String,
    /// Its computer's record of what it is linked to, if it has one.
    pub linked: Option<Vec<ProjectId>>,
    pub alone: bool,
    pub rev: u32,
    pub carried: bool,
}

/// How a computer of an entry is, as its dot shows it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Dot {
    On,
    Off,
    /// The folder is missing, or a repository that another computer of the entry has.
    Missing,
}

/// One computer of a project, as the card and the page show it. Only what is not normal gets
/// words.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Computer {
    pub env: EnvId,
    pub name: String,
    pub dot: Dot,
    /// The project's folder there; empty when it has none or it is not known.
    pub path: String,
    /// Said after the name of a computer that is off.
    pub off: Option<String>,
    pub lines: Vec<Line>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Line {
    /// "harbour-api · tides".
    pub text: String,
    /// What is not normal about it.
    pub notes: Vec<String>,
}

/// The repositories of `facts` by what matches them on another computer.
pub(crate) fn repo_keys(facts: &ProjectFacts) -> impl Iterator<Item = (String, &str)> {
    let keyed = |r: &'_ bunshn_protocol::RepoFacts| r.remote.as_deref().and_then(remote_key);
    (facts.repos.iter()).filter_map(move |r| Some((keyed(r)?, r.name.as_str())))
}

pub(crate) fn now_ms() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_millis() as i64)
}

fn count(n: u32, one: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{n} {one}{s}")
}

impl BunshnApp {
    /// The computer `env` answers for its projects: ask it for their remotes.
    pub(crate) fn tells_projects(&mut self, env: EnvId, cx: &mut Context<Self>) {
        self.forget_asked(&env);
        self.facts.servers.insert(env);
        self.ask_remotes(cx);
    }

    /// The connection to `env` is new or gone.
    pub(crate) fn forget_facts_server(&mut self, env: &str) {
        self.facts.servers.remove(env);
        self.links.keepers.remove(env);
        // What it did not confirm is said again when it is back.
        let waiting = self.settings.waiting.iter_mut();
        waiting
            .filter(|w| w.env == env)
            .for_each(|w| w.sent = false);
        let envs = &self.project_env;
        self.facts
            .asked
            .retain(|p, _| envs.get(p).is_some_and(|e| e != env));
    }

    /// Ask for branches and what is not pushed or committed, of the entry of `p`: what a card or
    /// page shows. Not again for a while.
    pub(crate) fn ask_full_facts(&mut self, p: &ProjectId, cx: &mut Context<Self>) {
        let mut by_env: BTreeMap<EnvId, Vec<ProjectId>> = BTreeMap::new();
        for m in self.joined.members(p) {
            let env = self.env_of_project(m);
            let fresh = self.facts.asked.get(m).is_some_and(|t| t.elapsed() < AGAIN);
            if !fresh && env.connected() && self.facts.servers.contains(&env.cfg.id) {
                by_env
                    .entry(env.cfg.id.clone())
                    .or_default()
                    .push(m.clone());
            }
        }
        for (env, projects) in by_env {
            let now = Instant::now();
            self.facts
                .asked
                .extend(projects.iter().map(|p| (p.clone(), now)));
            self.ask_facts(&env, projects, true, cx);
        }
    }

    /// Send one `ProjectFacts` to `env`, which said it takes it.
    pub(crate) fn ask_facts(
        &mut self,
        env: &str,
        projects: Vec<ProjectId>,
        full: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(env) = self.env(env) else { return };
        let (reply, rx) = async_channel::bounded(1);
        let (of, asked) = (env.cfg.id.clone(), projects.clone());
        let req = Request::ProjectFacts { projects, full };
        if env.cmds.try_send(crate::net::Cmd { req, reply }).is_err() {
            return;
        }
        cx.spawn(async move |this, cx| {
            // Dropped with the connection: the next one asks again.
            if let Ok(Ok(Response::ProjectFacts(mut facts))) = rx.recv().await {
                // A computer tells only of what it was asked: never of another's projects.
                facts.retain(|f| asked.contains(&f.project_id));
                let _ = this.update(cx, |app, cx| app.put_facts(&of, facts, full, cx));
            }
        })
        .detach();
    }

    fn put_facts(
        &mut self,
        env: &str,
        facts: Vec<ProjectFacts>,
        full: bool,
        cx: &mut Context<Self>,
    ) {
        for mut new in facts {
            let id = new.project_id.clone();
            if self.project_env.get(&id).is_none_or(|e| e != env) {
                continue;
            }
            cut(&mut new);
            // An answer without them keeps what an earlier full one said.
            if !full && let Some(old) = self.facts.told.get(&id) {
                for repo in &mut new.repos {
                    let same = |o: &&bunshn_protocol::RepoFacts| o.name == repo.name;
                    if let Some(o) = old.repos.iter().find(same) {
                        repo.branch.clone_from(&o.branch);
                        (repo.unpushed, repo.uncommitted) = (o.unpushed, o.uncommitted);
                    }
                }
            }
            let top = new.repos.iter().find(|r| r.top);
            let key = top.and_then(|r| r.remote.as_deref()).and_then(remote_key);
            // A folder that is gone or could not be read says nothing: what was known stays.
            let unknown = new.missing || top.is_some_and(|r| r.unread);
            if !unknown || !self.remotes.contains_key(&id) {
                self.remotes.insert(id.clone(), key);
            }
            self.facts.told.insert(id, new);
        }
        self.remember_seen(env);
        self.rejoin();
        cx.notify();
    }

    /// How the computer of the project `p` is, beside the others of its entry.
    pub(crate) fn dot(&self, p: &ProjectId) -> Dot {
        if !self.env_of_project(p).connected() {
            return Dot::Off;
        }
        let Some(told) = self.facts.told.get(p) else {
            return Dot::On;
        };
        match told.missing || !self.lacking(p).is_empty() {
            true => Dot::Missing,
            false => Dot::On,
        }
    }

    /// The names of the repositories that others of the entry of `p` have and `p` does not.
    fn lacking(&self, p: &ProjectId) -> Vec<String> {
        let Some(told) = self.facts.told.get(p) else {
            return Vec::new();
        };
        // More than are told: nothing can be said to be missing.
        if told.more || told.repos.iter().any(|r| r.unread) {
            return Vec::new();
        }
        let mine: HashSet<String> = repo_keys(told).map(|(key, _)| key).collect();
        let others = self.joined.members(p).iter().filter(|m| *m != p);
        let mut lacking = BTreeMap::new();
        for other in others.filter_map(|m| self.facts.told.get(m)) {
            for (key, name) in repo_keys(other) {
                if !mine.contains(&key) {
                    lacking.insert(key, name.to_owned());
                }
            }
        }
        lacking.into_values().collect()
    }

    /// One block for each computer of the entry of `p`.
    pub(crate) fn computers_of(&self, p: &ProjectId) -> Vec<Computer> {
        let block = |m: &ProjectId| {
            let env = self.env_of_project(m);
            let project = self.project(m);
            let dot = self.dot(m);
            let mut lines = Vec::new();
            if dot != Dot::Off
                && let Some(told) = self.facts.told.get(m)
            {
                let note = |text: &str| Line {
                    text: String::new(),
                    notes: vec![text.to_owned()],
                };
                if told.missing {
                    lines.push(note("The folder is not there"));
                }
                for r in &told.repos {
                    let branch = r.branch.as_ref().map(|b| format!(" · {b}"));
                    let mut notes = Vec::new();
                    if let Some(n) = r.unpushed.filter(|n| *n > 0) {
                        notes.push(format!("{} not pushed", count(n, "commit")));
                    }
                    if let Some(n) = r.uncommitted.filter(|n| *n > 0) {
                        notes.push(format!("{} not committed", count(n, "file")));
                    }
                    lines.push(Line {
                        text: format!("{}{}", r.name, branch.unwrap_or_default()),
                        notes,
                    });
                }
                if told.more {
                    lines.push(Line {
                        text: "and more".to_owned(),
                        notes: Vec::new(),
                    });
                }
                for name in self.lacking(m) {
                    lines.push(note(&format!("{name} is not there")));
                }
            }
            let off = (dot == Dot::Off).then(|| {
                let seen = self.settings.seen.iter().find(|s| s.env == env.cfg.id);
                match seen {
                    Some(s) if s.at > 0 => {
                        let ago = bunshn_client::reports::age(s.at, now_ms());
                        match ago.as_str() {
                            "now" => "is off, last seen just now".to_owned(),
                            _ => format!("is off, last seen {ago} ago"),
                        }
                    }
                    _ => "is off".to_owned(),
                }
            });
            Computer {
                env: env.cfg.id.clone(),
                name: env.cfg.name.clone(),
                dot,
                path: project.and_then(Project::folder).unwrap_or("").to_owned(),
                off,
                lines,
            }
        };
        self.joined.members(p).iter().map(block).collect()
    }

    /// Known only from the names kept of a computer that is off: it has nothing to open.
    pub(crate) fn kept_only(&self, p: &ProjectId) -> bool {
        // A project without a folder has no path either, but its thread is here.
        let unknown = |t: &ThreadId| !t.0.is_empty() && !self.threads.iter().any(|k| &k.id == t);
        let kept = |q: &Project| &q.id == p && q.path.is_empty() && unknown(&q.default_thread_id);
        self.projects.iter().any(kept) && !self.env_of_project(p).connected()
    }

    /// Say why nothing opens.
    pub(crate) fn say_off(&self, p: &ProjectId, window: &mut Window, cx: &mut Context<Self>) {
        let text = format!("{} is off", self.env_of_project(p).cfg.name);
        window.push_notification(Notification::info(text), cx);
    }

    /// The card of `p` opens: ask for what only it shows.
    pub(crate) fn card_opens(&mut self, p: &ProjectId, cx: &mut Context<Self>) {
        self.ask_full_facts(p, cx);
        let off = |m: &ProjectId| !self.env_of_project(m).connected();
        if self.joined.members(p).iter().any(off) {
            // One that refuses this app's version says so, with the update.
            self.look_at_servers(cx);
        }
    }

    /// A block for each computer of the entry of `p`: what the card shows, and with `paths` the
    /// page.
    pub(crate) fn render_computers(
        &self,
        p: &ProjectId,
        paths: bool,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let blocks = self.computers_of(p).into_iter().enumerate();
        let blocks = blocks.map(|(i, c)| {
            // Why it cannot be reached is not said here: only what this app can do about it.
            let said = self.server_updates.get(&c.env);
            let unreached = said.is_some_and(|r| matches!(r.known, Some(Known::Failed(_))));
            let update = (c.dot == Dot::Off && !unreached)
                .then(|| self.server_update_line(&c.env, 1000 + i, pal, cx))
                .flatten();
            let path = (paths && !c.path.is_empty()).then(|| {
                div()
                    .truncate()
                    .font_family(theme::mono())
                    .text_size(px(theme::text::SM))
                    .text_color(pal.muted_fg)
                    .child(c.path.clone())
            });
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .px(px(14.))
                .py(px(8.))
                .when(i > 0, |d| d.border_t_1().border_color(pal.border))
                .child(computer_block(pal, &c))
                .children(path.map(|d| d.pl(px(18.))))
                .children(update)
        });
        div().flex().flex_col().children(blocks.collect::<Vec<_>>())
    }

    /// Keep the names of the projects of `env`, for a start while it is off.
    pub(crate) fn remember_seen(&mut self, env: &str) {
        if env == LOCAL || self.env(env).is_none() {
            return;
        }
        let projects: Vec<SeenProject> = (self.projects.iter())
            .filter(|p| real(p) && self.project_env.get(&p.id).is_some_and(|e| e == env))
            .map(|p| SeenProject {
                id: p.id.0.clone(),
                name: p.name.clone(),
                main_thread: p.default_thread_id.0.clone(),
                remote: self
                    .remotes
                    .get(&p.id)
                    .cloned()
                    .flatten()
                    .unwrap_or_default(),
                linked: self.links.said.get(&p.id).map(|l| l.linked.clone()),
                alone: self.links.said.get(&p.id).is_some_and(|l| l.alone),
                rev: self.links.said.get(&p.id).map_or(0, |l| l.rev),
                carried: self.links.said.get(&p.id).is_some_and(|l| l.carried),
            })
            .collect();
        let seen = SeenComputer {
            env: env.to_owned(),
            at: now_ms(),
            projects,
            keeps_links: self.keeps_links(env),
        };
        let all = &mut self.settings.seen;
        match all.iter_mut().find(|s| s.env == env) {
            // The time alone is not worth a write more than once a minute.
            Some(old)
                if old.projects == seen.projects
                    && old.keeps_links == seen.keeps_links
                    && seen.at - old.at < 60_000 =>
            {
                return;
            }
            Some(old) => *old = seen,
            None => all.push(seen),
        }
        self.save_settings();
    }

    /// At start: list the projects each computer had, until it says what it has.
    pub(crate) fn restore_seen(&mut self) {
        let mut ghosts = Vec::new();
        for seen in &self.settings.seen {
            if seen.env == LOCAL || self.env(&seen.env).is_none() {
                continue;
            }
            for p in &seen.projects {
                if !p.remote.is_empty() {
                    let id = ProjectId(p.id.clone());
                    self.remotes.insert(id, Some(p.remote.clone()));
                }
                if let Some(linked) = p.linked.clone() {
                    let record = ProjectLink {
                        project_id: ProjectId(p.id.clone()),
                        linked,
                        alone: p.alone,
                        rev: p.rev,
                        carried: p.carried,
                    };
                    self.links.said.insert(record.project_id.clone(), record);
                }
                ghosts.push((seen.env.clone(), ghost(p)));
            }
        }
        for (env, project) in ghosts {
            self.put_project(env, project);
        }
    }
}

/// What a server says is shown: never more of it than a card can take.
fn cut(facts: &mut ProjectFacts) {
    let short = |s: &mut String| {
        if let Some((end, _)) = s.char_indices().nth(LONGEST) {
            s.truncate(end);
        }
    };
    facts.more |= facts.repos.len() > FACTS_REPOS;
    facts.repos.truncate(FACTS_REPOS);
    for r in &mut facts.repos {
        short(&mut r.name);
        r.remote
            .iter_mut()
            .chain(r.branch.iter_mut())
            .for_each(short);
    }
}

fn ghost(p: &SeenProject) -> Project {
    Project {
        id: ProjectId(p.id.clone()),
        path: String::new(),
        name: p.name.clone(),
        default_thread_id: ThreadId(p.main_thread.clone()),
        single_thread: false,
        steering: String::new(),
        actions: Vec::new(),
        setup: Default::default(),
        update_method: Default::default(),
        folders: Vec::new(),
    }
}

/// The dot of a computer: filled is on, hollow is off, amber is something missing.
pub(crate) fn dot_mark(pal: &Palette, dot: Dot) -> Div {
    let mark = div().flex_none().size(px(8.)).rounded_full();
    match dot {
        Dot::On => mark.bg(pal.success),
        Dot::Off => mark.border_1().border_color(pal.muted_fg),
        Dot::Missing => mark.bg(pal.warning_fg),
    }
}

/// A computer's block of the card and the page, without what the caller puts under it.
pub(crate) fn computer_block(pal: &Palette, c: &Computer) -> Div {
    let line = |l: &Line| {
        let notes = l.notes.iter();
        let notes = notes.map(|n| div().text_color(pal.warning_fg).child(n.clone()));
        div()
            .flex()
            .flex_wrap()
            .gap_x(px(6.))
            .when_some((!l.text.is_empty()).then(|| l.text.clone()), |d, text| {
                d.child(div().text_color(pal.muted_fg).child(text))
            })
            .children(notes)
    };
    let off = c.off.clone();
    div()
        .flex()
        .gap(px(10.))
        .child(dot_mark(pal, c.dot).mt(px(6.)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_x(px(6.))
                        .child(div().font_weight(FontWeight::MEDIUM).child(c.name.clone()))
                        .when_some(off, |d, off| {
                            d.child(div().text_color(pal.muted_fg).child(off))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .text_size(px(theme::text::SM))
                        .children(c.lines.iter().map(line)),
                ),
        )
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{ProjectFacts, ProjectId, RepoFacts, Request, Response};
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use super::{Dot, SeenComputer, SeenProject};
    use crate::BunshnApp;
    use crate::join::Link;
    use crate::net::{Cmd, Status};

    fn id(name: &str) -> ProjectId {
        ProjectId(name.to_owned())
    }

    fn repo(name: &str) -> RepoFacts {
        RepoFacts {
            name: name.into(),
            remote: Some(format!("https://example.com/t/{name}")),
            top: false,
            branch: None,
            unpushed: None,
            uncommitted: None,
            unread: false,
        }
    }

    /// Answer what was asked for facts: each project with `repos(id)`, and whether it was `full`.
    fn answer(
        asked: &async_channel::Receiver<Cmd>,
        repos: impl Fn(&str) -> Vec<RepoFacts>,
    ) -> Vec<bool> {
        let mut fulls = Vec::new();
        for cmd in std::iter::from_fn(|| asked.try_recv().ok()) {
            let Request::ProjectFacts { projects, full } = cmd.req else {
                assert!(
                    !matches!(cmd.req, Request::GetGitStatus { .. }),
                    "a server that tells its projects is not asked for a git status"
                );
                continue;
            };
            fulls.push(full);
            let facts = projects.into_iter().map(|project_id| ProjectFacts {
                missing: false,
                repos: repos(&project_id.0),
                more: false,
                project_id,
            });
            let reply = Response::ProjectFacts(facts.collect());
            let _ = cmd.reply.try_send(Ok(reply));
        }
        fulls
    }

    type Asked = async_channel::Receiver<Cmd>;

    /// "harbour" here and "port" on devbox, each a folder of repositories.
    fn two_computers(
        cx: &mut TestAppContext,
    ) -> (Entity<BunshnApp>, &mut VisualTestContext, Asked, Asked) {
        let (app, cx) = crate::drawn::main_window(cx);
        let (mine, asked) = async_channel::unbounded();
        let (theirs, their_asked) = async_channel::unbounded();
        app.update_in(cx, |app, window, cx| {
            app.envs[0].cmds = mine;
            app.envs[0].status = Status::Connected;
            let server = crate::remote::window_tests::server("aa", "1");
            app.add_environment(server, "devbox", window, cx);
            app.envs[1].cmds = theirs;
            app.envs[1].status = Status::Connected;
            let envs = [app.envs[0].cfg.id.clone(), app.envs[1].cfg.id.clone()];
            app.put_project(envs[0].clone(), crate::drawn::project("harbour", "t1"));
            app.put_project(envs[1].clone(), crate::drawn::project("port", "t2"));
            for env in envs {
                app.tells_projects(env, cx);
            }
        });
        (app, cx, asked, their_asked)
    }

    fn harbour(id: &str) -> Vec<RepoFacts> {
        match id {
            "harbour" => vec![repo("app"), repo("docs")],
            _ => vec![repo("app")],
        }
    }

    #[gpui_kit::test]
    fn folders_of_repositories_are_offered_and_what_is_missing_shows(cx: &mut TestAppContext) {
        let (app, cx, asked, their_asked) = two_computers(cx);
        assert_eq!(answer(&asked, harbour), [false]);
        assert_eq!(answer(&their_asked, harbour), [false]);
        cx.run_until_parked();

        app.update_in(cx, |app, _, cx| {
            // Another name, one shared repository: offered, never joined by itself.
            assert!(!app.joined.is_joined(&id("harbour")));
            let offers = app.offers();
            assert_eq!(offers.len(), 1);
            assert_eq!(
                (&offers[0].at, &offers[0].with),
                (&id("harbour"), &id("port"))
            );
            app.join_by_hand(&id("harbour"), &id("port"), cx);
            assert_eq!(app.dot(&id("harbour")), Dot::On);
            assert_eq!(app.dot(&id("port")), Dot::Missing);
            let blocks = app.computers_of(&id("port"));
            let last = blocks[1].lines.last().unwrap();
            assert_eq!(last.notes, ["docs is not there"]);
            app.card_opens(&id("harbour"), cx);
            app.card_opens(&id("harbour"), cx);
        });
        // The card asks for the rest, once for a while.
        let more = |id: &str| {
            let mut repos = harbour(id);
            (repos[0].branch, repos[0].unpushed) = (Some("tides".into()), Some(2));
            repos[0].uncommitted = Some(1);
            repos
        };
        assert_eq!(answer(&asked, more), [true]);
        assert_eq!(answer(&their_asked, more), [true]);
        cx.run_until_parked();
        app.update_in(cx, |app, _, cx| {
            let blocks = app.computers_of(&id("harbour"));
            assert_eq!(blocks[0].lines[0].text, "app · tides");
            assert_eq!(
                blocks[0].lines[0].notes,
                ["2 commits not pushed", "1 file not committed"]
            );
            // A later short answer keeps what the full one said.
            app.forget_asked(&app.envs[0].cfg.id.clone());
            app.ask_remotes(cx);
        });
        assert_eq!(answer(&asked, harbour), [false]);
        cx.run_until_parked();
        app.update_in(cx, |app, _, _| {
            assert_eq!(
                app.computers_of(&id("harbour"))[0].lines[0].text,
                "app · tides"
            );
            app.envs[1].status = Status::Disconnected("off".into());
            assert_eq!(app.dot(&id("port")), Dot::Off);
            assert!(app.computers_of(&id("harbour"))[1].lines.is_empty());
        });
        crate::drawn::quit(cx);
    }

    #[gpui_kit::test]
    fn a_computer_that_is_off_keeps_its_projects_after_a_start(cx: &mut TestAppContext) {
        let (app, cx, _, _) = two_computers(cx);
        app.update_in(cx, |app, window, cx| {
            let devbox = app.envs[1].cfg.id.clone();
            app.remember_seen(&devbox);
            let seen = app.settings.seen[0].clone();
            assert_eq!(seen.projects[0].name, "port");
            let saved = serde_json::to_string(&app.settings).unwrap();

            // As at a start: nothing of devbox is known but what was saved.
            app.replace_env_state(&devbox, Vec::new(), Vec::new());
            app.settings = serde_json::from_str(&saved).unwrap();
            app.envs[1].status = Status::Disconnected("off".into());
            app.restore_seen();
            let port = app.project(&id("port")).expect("listed");
            assert!(port.main_thread().is_some() && port.folder().is_none());
            // Nothing of it can be opened: its thread is not here.
            assert!(app.kept_only(&id("port")));
            assert!(
                app.leading_thread(app.project(&id("port")).unwrap())
                    .is_none()
            );
            assert!(matches!(app.link_of(&id("harbour")), Some(Link::Cannot(_))));

            // What it says when it is back replaces the names.
            app.replace_env_state(&devbox, Vec::new(), Vec::new());
            assert!(app.project(&id("port")).is_none());

            app.remove_environment(&devbox, window, cx);
            assert!(app.settings.seen.is_empty());
        });
        crate::drawn::quit(cx);
    }

    #[gpui_kit::test]
    fn a_folder_that_is_gone_stays_joined_and_no_computer_tells_of_another(
        cx: &mut TestAppContext,
    ) {
        let (app, cx, asked, their_asked) = two_computers(cx);
        let same = |_: &str| {
            let mut top = repo("app");
            top.top = true;
            vec![top]
        };
        answer(&asked, same);
        answer(&their_asked, same);
        cx.run_until_parked();
        app.update_in(cx, |app, window, cx| {
            assert!(app.joined.is_joined(&id("harbour")));
            let devbox = app.envs[1].cfg.id.clone();
            // Its folder is gone: the entry holds, and the dot says so.
            let gone = ProjectFacts {
                project_id: id("port"),
                missing: true,
                repos: Vec::new(),
                more: false,
            };
            app.put_facts(&devbox, vec![gone.clone()], false, cx);
            assert!(app.joined.is_joined(&id("port")));
            assert_eq!(app.dot(&id("port")), Dot::Missing);
            // Of another computer's project it has no say.
            let other = ProjectFacts {
                project_id: id("harbour"),
                ..gone
            };
            app.put_facts(&devbox, vec![other], false, cx);
            assert_eq!(app.dot(&id("harbour")), Dot::On);

            // Joined by the remote alone, and still so after a start with devbox off.
            let saved = serde_json::to_string(&app.settings).unwrap();
            app.replace_env_state(&devbox, Vec::new(), Vec::new());
            app.remotes.remove(&id("port"));
            app.settings = serde_json::from_str(&saved).unwrap();
            app.envs[1].status = Status::Disconnected("off".into());
            app.restore_seen();
            app.rejoin();
            assert!(app.joined.is_joined(&id("port")));
            let _ = window;
        });
        crate::drawn::quit(cx);
    }

    #[core::prelude::v1::test]
    fn saved_names_of_a_computer_read_back_without_what_is_new() {
        let old = r#"{"env":"e","projects":[{"id":"p","name":"n"}]}"#;
        let seen: SeenComputer = serde_json::from_str(old).unwrap();
        let project = SeenProject {
            id: "p".into(),
            name: "n".into(),
            main_thread: String::new(),
            remote: String::new(),
            linked: None,
            alone: false,
            rev: 0,
            carried: false,
        };
        assert_eq!((seen.at, seen.projects), (0, vec![project]));
    }
}
