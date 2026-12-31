//! Links kept by the computers (`ProjectLink`), so that every device of the user shows the same:
//! what they say, what waits for one that is off, and the links this device kept itself before.
//! A record changes only what is shown; a server speaks for its own projects alone, and two
//! projects are one entry only when each names the other.

use std::collections::{HashMap, HashSet};

use bunshn_protocol::{LINKED, ProjectId, ProjectLink, Request};
use gpui_kit::Context;
use serde::{Deserialize, Serialize};

use crate::BunshnApp;
use crate::env::{EnvId, LOCAL};
use crate::net::Cmd;

#[derive(Default)]
pub(crate) struct Links {
    /// The computers that sent `ProjectLinks` on this connection.
    pub keepers: HashSet<EnvId>,
    pub said: HashMap<ProjectId, ProjectLink>,
}

/// What this device said of a project that its computer has not confirmed: it stays until then,
/// whatever happens to the connection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Waiting {
    pub env: EnvId,
    pub project: ProjectId,
    pub linked: Vec<ProjectId>,
    /// The record's revision when this was said: anything newer there holds.
    pub rev: u32,
    /// Handed over from what this device kept itself.
    pub carried: bool,
    /// Asked on this connection.
    #[serde(skip)]
    pub sent: bool,
}

impl BunshnApp {
    /// Whether the computer `env` keeps links: it said so, or did when it was last there. This
    /// computer's server is the app's own and always does.
    pub(crate) fn keeps_links(&self, env: &str) -> bool {
        if env == LOCAL {
            return true;
        }
        let there = self.env(env).is_some_and(|e| e.connected());
        let before = || (self.settings.seen.iter()).any(|s| s.env == env && s.keeps_links);
        self.links.keepers.contains(env) || !there && before()
    }

    /// What `p` is linked to by its computer's record; what waits for that computer counts
    /// already.
    pub(crate) fn linked_of(&self, p: &ProjectId) -> Option<&[ProjectId]> {
        let waiting = self.settings.waiting.iter().find(|w| &w.project == p);
        let waiting = waiting.map(|w| w.linked.as_slice());
        waiting.or_else(|| self.links.said.get(p).map(|l| l.linked.as_slice()))
    }

    /// Whether the record keeps `p` apart: the user unlinked it.
    pub(crate) fn kept_apart(&self, p: &ProjectId) -> bool {
        self.linked_of(p).is_some_and(<[_]>::is_empty)
    }

    /// The groups the user made: those this device still keeps and those of the computers, one
    /// where they overlap. The same on every device, whatever the order of its list.
    pub(crate) fn linked_groups(&self) -> Vec<Vec<ProjectId>> {
        let mut groups: Vec<Vec<ProjectId>> = Vec::new();
        let mut add = |new: Vec<ProjectId>| {
            let (same, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut groups)
                .into_iter()
                .partition(|g| g.iter().any(|p| new.contains(p)));
            let mut all: Vec<ProjectId> = same.into_iter().flatten().chain(new).collect();
            all.sort_by(|a, b| a.0.cmp(&b.0));
            all.dedup();
            groups = rest;
            groups.push(all);
        };
        self.settings.joined.iter().for_each(|g| add(g.clone()));
        let mut ids: Vec<&ProjectId> = self.projects.iter().map(|p| &p.id).collect();
        ids.sort_by(|a, b| a.0.cmp(&b.0));
        for p in ids {
            for other in self.linked_of(p).unwrap_or_default() {
                let back = self.linked_of(other).is_some_and(|l| l.contains(p));
                // Two of one computer are never one project, whatever it says.
                if back && self.project_env.get(p) != self.project_env.get(other) {
                    add(vec![p.clone(), other.clone()]);
                }
            }
        }
        groups.sort_by(|a, b| a[0].0.cmp(&b[0].0));
        groups
    }

    /// The user said what `p` is linked to (nothing: keep it apart): tell its computer, now or
    /// when it is back.
    pub(crate) fn say_link(
        &mut self,
        p: &ProjectId,
        linked: Vec<ProjectId>,
        cx: &mut Context<Self>,
    ) {
        self.wait_link(p, linked, false);
        // Of two presses the later holds, so this one asks no revision.
        self.send_waiting(p, None, cx);
    }

    fn wait_link(&mut self, p: &ProjectId, mut linked: Vec<ProjectId>, carried: bool) {
        linked.truncate(LINKED);
        let entry = Waiting {
            env: self.env_of_project(p).cfg.id.clone(),
            project: p.clone(),
            linked,
            rev: self.links.said.get(p).map_or(0, |l| l.rev),
            carried,
            sent: false,
        };
        self.settings.waiting.retain(|w| &w.project != p);
        self.settings.waiting.push(entry);
    }

    /// Ask the computer of `p` for what waits for it, if it is there and takes it.
    fn send_waiting(&mut self, p: &ProjectId, rev: Option<u32>, cx: &mut Context<Self>) {
        let Some(ix) = self.settings.waiting.iter().position(|w| &w.project == p) else {
            return;
        };
        let w = self.settings.waiting[ix].clone();
        let env = self.env(&w.env).filter(|e| e.connected());
        let env = env.filter(|_| self.links.keepers.contains(&w.env));
        let Some(env) = env else { return };
        let (reply, rx) = async_channel::bounded(1);
        let req = Request::SetProjectLink {
            project_id: w.project.clone(),
            linked: w.linked.clone(),
            rev,
            carried: w.carried,
        };
        if env.cmds.try_send(Cmd { req, reply }).is_err() {
            return;
        }
        self.settings.waiting[ix].sent = true;
        cx.spawn(async move |this, cx| {
            // Lost with the connection: it stays.
            let Ok(answer) = rx.recv().await else { return };
            let _ = this.update(cx, |app, cx| {
                let done = Waiting { sent: true, ..w };
                let before = app.settings.waiting.len();
                app.settings.waiting.retain(|w| w != &done);
                if before != app.settings.waiting.len() {
                    match answer {
                        // What is handed over may have lost to another device: the computer
                        // said its records before this answer, so make it again now. Not after
                        // an error, which would only come back.
                        Ok(_) => _ = app.carry_over(cx),
                        Err(e) => app.error = Some(e),
                    }
                    app.save_settings();
                    app.rejoin();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// `env` said what its projects are linked to.
    pub(crate) fn links_told(
        &mut self,
        env: EnvId,
        said: Vec<ProjectLink>,
        cx: &mut Context<Self>,
    ) {
        let of = &self.project_env;
        self.links
            .said
            .retain(|p, _| of.get(p).is_some_and(|e| e != &env));
        for link in said {
            // It speaks for its own projects alone.
            if of.get(&link.project_id) == Some(&env) && link.linked.len() <= LINKED {
                self.links.said.insert(link.project_id.clone(), link);
            }
        }
        self.links.keepers.insert(env.clone());
        // What waited for it: dropped where its project is gone, or something was said since.
        let before = self.settings.waiting.clone();
        let (of, said) = (&self.project_env, &self.links.said);
        self.settings.waiting.retain(|w| {
            let unsent = w.env == env && !w.sent;
            let now = said.get(&w.project).map_or(0, |l| l.rev);
            !unsent || of.get(&w.project) == Some(&env) && now == w.rev
        });
        let again = self.settings.waiting.iter();
        let again: Vec<_> = again
            .filter(|w| w.env == env && !w.sent)
            .map(|w| (w.project.clone(), w.rev))
            .collect();
        for (p, rev) in again {
            self.send_waiting(&p, Some(rev), cx);
        }
        if self.carry_over(cx) || before != self.settings.waiting {
            self.save_settings();
        }
        self.remember_seen(&env);
        self.rejoin();
        cx.notify();
    }

    /// Hand the links this device kept itself to the computers, where all of one link are there.
    /// They are added to what the computers have; only an unlink goes before them. This device
    /// forgets one only when the computers say it back, so a write that lost a race is made
    /// again. Whether the settings changed.
    fn carry_over(&mut self, cx: &mut Context<Self>) -> bool {
        let before = (self.settings.joined.clone(), self.settings.apart.len());
        let away = self.envs.iter().any(|e| !e.connected());
        let known: HashSet<ProjectId> = self.projects.iter().map(|p| p.id.clone()).collect();
        let here: HashSet<ProjectId> = (known.iter())
            .filter(|p| {
                let env = self.env_of_project(p);
                env.connected() && self.links.keepers.contains(&env.cfg.id)
            })
            .cloned()
            .collect();
        let mut send = Vec::new();
        for group in std::mem::take(&mut self.settings.joined) {
            // Unlinked on another device since.
            let group: Vec<_> = (group.into_iter())
                .filter(|p| !self.kept_apart(p))
                .collect();
            // One that nothing knows is gone, unless its computer is off.
            let there: Vec<_> = (group.iter())
                .filter(|p| away || known.contains(p))
                .cloned()
                .collect();
            if there.len() < 2 {
                continue;
            }
            if !there.iter().all(|p| here.contains(p)) {
                self.settings.joined.push(group);
                continue;
            }
            let mut said_all = true;
            for p in &there {
                let others = there.iter().filter(|o| *o != p);
                let said = self.links.said.get(p);
                if said.is_some_and(|l| others.clone().all(|o| l.linked.contains(o))) {
                    continue;
                }
                said_all = false;
                if self.settings.waiting.iter().any(|w| &w.project == p) {
                    continue;
                }
                let mut linked = said.map(|l| l.linked.clone()).unwrap_or_default();
                let new: Vec<_> = others.filter(|o| !linked.contains(o)).cloned().collect();
                linked.extend(new);
                // Too many for a record: it stays this device's.
                if linked.len() > LINKED {
                    continue;
                }
                // Added to what the user said since, it stays theirs.
                let old = said.is_none_or(|l| l.carried);
                self.wait_link(p, linked, old);
                send.push(p.clone());
            }
            if !said_all {
                self.settings.joined.push(group);
            }
        }
        let apart: Vec<_> = self.settings.apart.iter().cloned().collect();
        for p in apart.iter().filter(|p| here.contains(p)) {
            // Forgotten once the computer says it, or has what the user said on it since.
            let said = self.links.said.get(p);
            if said.is_some_and(|l| l.linked.is_empty() || !l.carried) {
                self.settings.apart.remove(p);
            } else if !self.settings.waiting.iter().any(|w| &w.project == p) {
                self.wait_link(p, Vec::new(), true);
                send.push(p.clone());
            }
        }
        for p in send {
            let rev = self.links.said.get(&p).map_or(0, |l| l.rev);
            self.send_waiting(&p, Some(rev), cx);
        }
        before != (self.settings.joined.clone(), self.settings.apart.len())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use bunshn_protocol::{ProjectId, ProjectLink, Request, Response};
    use gpui_kit::{Context, Entity, TestAppContext, VisualTestContext};

    use crate::BunshnApp;
    use crate::join::Link;
    use crate::net::{Cmd, Status};

    fn id(name: &str) -> ProjectId {
        ProjectId(name.to_owned())
    }

    /// A server's records, as `Store::set_project_link` keeps them.
    struct Computer {
        asked: async_channel::Receiver<Cmd>,
        records: HashMap<ProjectId, ProjectLink>,
    }

    impl Computer {
        /// Take what was asked, and say how many records changed.
        fn take(&mut self) -> usize {
            let mut changed = 0;
            while let Ok(cmd) = self.asked.try_recv() {
                let Request::SetProjectLink {
                    project_id,
                    linked,
                    rev,
                    carried,
                } = cmd.req
                else {
                    continue;
                };
                let _ = cmd.reply.try_send(Ok(Response::Ok));
                let now = self.records.get(&project_id).map_or(0, |l| l.rev);
                if rev.is_none_or(|rev| rev == now) {
                    changed += 1;
                    let record = ProjectLink {
                        project_id: project_id.clone(),
                        linked,
                        rev: now + 1,
                        carried,
                    };
                    self.records.insert(project_id, record);
                }
            }
            changed
        }

        fn said(&self) -> Vec<ProjectLink> {
            self.records.values().cloned().collect()
        }
    }

    type Window<'a> = (Entity<BunshnApp>, &'a mut VisualTestContext, Vec<Computer>);

    /// "harbour" here, "port" on devbox and "kiln" on attic.
    fn three(cx: &mut TestAppContext) -> Window<'_> {
        let (app, cx) = crate::drawn::main_window(cx);
        let mut computers = Vec::new();
        app.update_in(cx, |app, window, cx| {
            for (cert, name) in [("aa", "devbox"), ("bb", "attic")] {
                let server = crate::remote::window_tests::server(cert, "1");
                app.add_environment(server, name, window, cx);
            }
            for (i, project) in ["harbour", "port", "kiln"].into_iter().enumerate() {
                let (cmds, asked) = async_channel::unbounded();
                app.envs[i].cmds = cmds;
                app.envs[i].status = Status::Connected;
                let env = app.envs[i].cfg.id.clone();
                let thread = format!("t{i}");
                app.put_project(env, crate::drawn::project(project, &thread));
                computers.push(Computer {
                    asked,
                    records: HashMap::new(),
                });
            }
        });
        (app, cx, computers)
    }

    /// Every computer that is there says its records, as on connecting and after a change.
    fn hear(app: &mut BunshnApp, computers: &mut [Computer], cx: &mut Context<BunshnApp>) {
        for (i, computer) in computers.iter_mut().enumerate() {
            computer.take();
            if i < app.envs.len() && app.envs[i].connected() {
                let env = app.envs[i].cfg.id.clone();
                app.links_told(env, computer.said(), cx);
            }
        }
    }

    /// Until what the app asked is answered and heard.
    fn settle(app: &Entity<BunshnApp>, computers: &mut [Computer], cx: &mut VisualTestContext) {
        for _ in 0..3 {
            app.update_in(cx, |app, _, cx| hear(app, computers, cx));
            cx.run_until_parked();
        }
    }

    /// As another device of the user: nothing kept of its own.
    fn another_device(app: &mut BunshnApp) {
        app.settings.joined.clear();
        app.settings.apart.clear();
        app.settings.waiting.clear();
        app.settings.seen.clear();
        app.links = Default::default();
        app.rejoin();
    }

    fn off(app: &mut BunshnApp, i: usize, off: bool) {
        let env = app.envs[i].cfg.id.clone();
        if off {
            app.remember_seen(&env);
            app.forget_facts_server(&env);
            app.envs[i].status = Status::Disconnected("off".into());
        } else {
            app.envs[i].status = Status::Connected;
        }
    }

    fn entry(app: &BunshnApp, p: &str) -> Vec<String> {
        let p = id(p);
        let members = app.joined.members(&p).iter();
        let mut ids: Vec<_> = members.map(|m| m.0.clone()).collect();
        ids.sort();
        ids
    }

    fn record(computers: &[Computer], i: usize, p: &str) -> Vec<String> {
        let record = &computers[i].records[&id(p)];
        record.linked.iter().map(|l| l.0.clone()).collect()
    }

    fn told(p: &str, linked: &[&str], carried: bool) -> ProjectLink {
        ProjectLink {
            project_id: id(p),
            linked: linked.iter().map(|l| id(l)).collect(),
            rev: 1,
            carried,
        }
    }

    #[gpui_kit::test]
    fn a_link_made_on_one_device_is_on_the_others(cx: &mut TestAppContext) {
        let (app, cx, mut computers) = three(cx);
        settle(&app, &mut computers, cx);
        app.update_in(cx, |app, _, cx| {
            app.join_by_hand(&id("harbour"), &id("port"), cx);
            assert_eq!(entry(app, "port"), ["harbour", "port"]);
        });
        settle(&app, &mut computers, cx);
        app.update_in(cx, |app, _, _| {
            // The computers hold it, the device nothing.
            assert!(app.settings.joined.is_empty() && app.settings.waiting.is_empty());
            another_device(app);
        });
        settle(&app, &mut computers, cx);
        app.update_in(cx, |app, _, cx| {
            assert_eq!(entry(app, "port"), ["harbour", "port"]);
            assert!(matches!(app.link_of(&id("port")), Some(Link::Unlink)));
            // Unlink holds everywhere, also against the same remote.
            app.show_apart(&id("port"), cx);
        });
        settle(&app, &mut computers, cx);
        app.update_in(cx, |app, _, _| another_device(app));
        settle(&app, &mut computers, cx);
        app.update_in(cx, |app, _, _| {
            let key = Some("example.com/t/x".to_owned());
            app.remotes.insert(id("harbour"), key.clone());
            app.remotes.insert(id("port"), key);
            app.rejoin();
            assert_eq!(entry(app, "port"), ["port"]);
            assert!(app.offers().is_empty());
        });
        crate::drawn::quit(cx);
    }

    #[gpui_kit::test]
    fn links_to_computers_this_device_does_not_have_stay(cx: &mut TestAppContext) {
        let (app, cx, mut computers) = three(cx);
        // Another device linked "port" to a project of a computer that is its own.
        let there = told("port", &["laptop"], false);
        computers[1].records.insert(id("port"), there);
        settle(&app, &mut computers, cx);
        app.update_in(cx, |app, _, cx| {
            app.join_by_hand(&id("harbour"), &id("port"), cx)
        });
        settle(&app, &mut computers, cx);
        assert_eq!(record(&computers, 1, "port"), ["harbour", "laptop"]);
        app.update_in(cx, |app, _, cx| app.show_apart(&id("harbour"), cx));
        settle(&app, &mut computers, cx);
        assert!(record(&computers, 1, "port").is_empty());
        app.update_in(cx, |app, _, _| assert_eq!(entry(app, "port"), ["port"]));

        // Its link from before this version is added, not dropped, though one is there.
        computers[1]
            .records
            .insert(id("port"), told("port", &["laptop"], true));
        computers[0].records.clear();
        settle(&app, &mut computers, cx);
        app.update_in(cx, |app, _, cx| {
            app.settings.joined = vec![vec![id("harbour"), id("port")]];
            app.links_told(app.envs[0].cfg.id.clone(), Vec::new(), cx);
        });
        settle(&app, &mut computers, cx);
        assert_eq!(record(&computers, 1, "port"), ["laptop", "harbour"]);
        app.update_in(cx, |app, _, _| {
            assert_eq!(entry(app, "port"), ["harbour", "port"])
        });
        crate::drawn::quit(cx);
    }

    #[gpui_kit::test]
    fn what_is_said_of_a_computer_that_is_off_waits_for_it(cx: &mut TestAppContext) {
        let (app, cx, mut computers) = three(cx);
        settle(&app, &mut computers, cx);
        app.update_in(cx, |app, _, cx| {
            off(app, 1, true);
            app.join_by_hand(&id("harbour"), &id("port"), cx);
            assert_eq!(entry(app, "port"), ["harbour", "port"]);
        });
        settle(&app, &mut computers, cx);
        assert!(computers[1].records.is_empty());
        app.update_in(cx, |app, _, _| {
            assert_eq!(app.settings.waiting.len(), 1);
            off(app, 1, false);
        });
        settle(&app, &mut computers, cx);
        assert_eq!(record(&computers, 1, "port"), ["harbour"]);

        // Said there meanwhile, from another device: that holds, what waited is dropped.
        app.update_in(cx, |app, _, cx| {
            assert!(app.settings.waiting.is_empty());
            off(app, 1, true);
            app.show_apart(&id("harbour"), cx);
            assert_eq!(entry(app, "port"), ["port"]);
        });
        computers[1].records.get_mut(&id("port")).unwrap().rev += 1;
        app.update_in(cx, |app, _, _| off(app, 1, false));
        settle(&app, &mut computers, cx);
        assert_eq!(record(&computers, 1, "port"), ["harbour"]);
        app.update_in(cx, |app, _, _| {
            assert!(app.settings.waiting.is_empty());
            // The other end said apart, so they are not joined.
            assert_eq!(entry(app, "port"), ["port"]);
        });
        crate::drawn::quit(cx);
    }

    #[gpui_kit::test]
    fn what_a_lost_connection_did_not_confirm_is_said_again(cx: &mut TestAppContext) {
        let (app, cx, mut computers) = three(cx);
        settle(&app, &mut computers, cx);
        app.update_in(cx, |app, _, cx| {
            app.join_by_hand(&id("harbour"), &id("port"), cx);
        });
        // devbox is asleep: the request is gone with the connection.
        while computers[1].asked.try_recv().is_ok() {}
        cx.run_until_parked();
        app.update_in(cx, |app, _, _| {
            off(app, 1, true);
            assert!(app.settings.waiting.iter().any(|w| w.project == id("port")));
            off(app, 1, false);
        });
        settle(&app, &mut computers, cx);
        assert_eq!(record(&computers, 1, "port"), ["harbour"]);
        app.update_in(cx, |app, _, _| assert!(app.settings.waiting.is_empty()));
        crate::drawn::quit(cx);
    }

    #[gpui_kit::test]
    fn links_kept_on_the_device_are_handed_to_the_computers(cx: &mut TestAppContext) {
        let (app, cx, mut computers) = three(cx);
        app.update_in(cx, |app, _, _| {
            app.settings.joined = vec![vec![id("harbour"), id("port")]];
            app.settings.apart.insert(id("kiln"));
            // Not while one of the link is off.
            off(app, 1, true);
        });
        settle(&app, &mut computers, cx);
        assert!(computers[0].records.is_empty());
        assert!(record(&computers, 2, "kiln").is_empty());
        app.update_in(cx, |app, _, _| {
            assert_eq!(app.settings.joined.len(), 1);
            off(app, 1, false);
        });
        settle(&app, &mut computers, cx);
        assert!(computers[0].records[&id("harbour")].carried);
        assert_eq!(record(&computers, 1, "port"), ["harbour"]);
        app.update_in(cx, |app, _, _| {
            assert!(app.settings.joined.is_empty() && app.settings.apart.is_empty());
            assert_eq!(entry(app, "port"), ["harbour", "port"]);
            // A second device that had unlinked "port": an unlink undoes what was handed over.
            another_device(app);
            app.settings.apart.insert(id("port"));
        });
        settle(&app, &mut computers, cx);
        assert!(record(&computers, 1, "port").is_empty());
        app.update_in(cx, |app, _, _| {
            assert_eq!(entry(app, "port"), ["port"]);
            // A third with the old link: the unlink holds.
            another_device(app);
            app.settings.joined = vec![vec![id("harbour"), id("port")]];
        });
        settle(&app, &mut computers, cx);
        assert!(record(&computers, 1, "port").is_empty());
        app.update_in(cx, |app, _, _| assert!(app.settings.joined.is_empty()));
        crate::drawn::quit(cx);
    }

    #[gpui_kit::test]
    fn a_handover_that_another_device_got_in_before_is_made_again(cx: &mut TestAppContext) {
        let (app, cx, mut computers) = three(cx);
        app.update_in(cx, |app, _, cx| {
            app.settings.joined = vec![vec![id("harbour"), id("port")]];
            hear(app, &mut computers, cx);
        });
        cx.run_until_parked();
        // Another device handed over its own link of "harbour" first.
        computers[0]
            .records
            .insert(id("harbour"), told("harbour", &["kiln"], true));
        computers[2]
            .records
            .insert(id("kiln"), told("kiln", &["harbour"], true));
        // Refused: the records are said once, then the answer. No other event comes.
        app.update_in(cx, |app, _, cx| hear(app, &mut computers, cx));
        cx.run_until_parked();
        computers[0].take();
        assert_eq!(record(&computers, 0, "harbour"), ["kiln", "port"]);
        settle(&app, &mut computers, cx);
        app.update_in(cx, |app, _, _| {
            assert!(app.settings.joined.is_empty() && app.settings.waiting.is_empty());
            assert_eq!(entry(app, "port"), ["harbour", "kiln", "port"]);
        });
        crate::drawn::quit(cx);
    }

    #[gpui_kit::test]
    fn a_link_and_an_unlink_that_crossed_leave_the_projects_apart(cx: &mut TestAppContext) {
        let (app, cx, mut computers) = three(cx);
        // One device's link reached "harbour" last, another's unlink reached "port" last.
        computers[0]
            .records
            .insert(id("harbour"), told("harbour", &["port"], false));
        computers[1]
            .records
            .insert(id("port"), told("port", &[], false));
        settle(&app, &mut computers, cx);
        app.update_in(cx, |app, _, _| {
            assert_eq!(entry(app, "harbour"), ["harbour"]);
            assert_eq!(entry(app, "port"), ["port"]);
        });
        crate::drawn::quit(cx);
    }

    #[gpui_kit::test]
    fn a_removed_computer_takes_what_waited_for_it(cx: &mut TestAppContext) {
        let (app, cx, mut computers) = three(cx);
        settle(&app, &mut computers, cx);
        app.update_in(cx, |app, window, cx| {
            off(app, 1, true);
            app.join_by_hand(&id("harbour"), &id("port"), cx);
            let env = app.envs[1].cfg.id.clone();
            app.remove_environment(&env, window, cx);
            assert!(app.settings.waiting.iter().all(|w| w.env != env));
            // What "harbour" still says of its project joins nothing.
            assert_eq!(entry(app, "harbour"), ["harbour"]);
        });
        cx.run_until_parked();
        crate::drawn::quit(cx);
    }

    #[gpui_kit::test]
    fn an_older_computers_link_stays_on_the_device(cx: &mut TestAppContext) {
        let (app, cx, mut computers) = three(cx);
        // attic never says what it keeps.
        settle(&app, &mut computers[..2], cx);
        app.update_in(cx, |app, _, cx| {
            app.join_by_hand(&id("harbour"), &id("kiln"), cx);
        });
        settle(&app, &mut computers[..2], cx);
        assert!(computers[2].asked.try_recv().is_err(), "never asked");
        app.update_in(cx, |app, _, _| {
            assert_eq!(app.settings.joined.len(), 1);
            assert_eq!(entry(app, "kiln"), ["harbour", "kiln"]);
        });
        // attic is updated: the link moves to the computers whole.
        settle(&app, &mut computers, cx);
        assert_eq!(record(&computers, 2, "kiln"), ["harbour"]);
        app.update_in(cx, |app, _, cx| {
            assert!(app.settings.joined.is_empty());
            assert_eq!(entry(app, "kiln"), ["harbour", "kiln"]);
            // And one on an older version again: the unlink is this device's.
            app.forget_facts_server(&app.envs[2].cfg.id.clone());
            app.links.said.remove(&id("kiln"));
            app.show_apart(&id("kiln"), cx);
            assert!(app.settings.apart.contains(&id("kiln")));
            assert_eq!(entry(app, "kiln"), ["kiln"]);
        });
        crate::drawn::quit(cx);
    }

    #[gpui_kit::test]
    fn a_computer_speaks_for_its_own_projects_alone(cx: &mut TestAppContext) {
        let (app, cx, mut computers) = three(cx);
        settle(&app, &mut computers, cx);
        app.update_in(cx, |app, _, cx| {
            app.join_by_hand(&id("harbour"), &id("port"), cx);
        });
        settle(&app, &mut computers, cx);
        // attic claims to be in the link, and speaks for devbox's project.
        computers[2]
            .records
            .insert(id("kiln"), told("kiln", &["harbour", "port"], false));
        computers[2]
            .records
            .insert(id("port"), told("port", &[], false));
        settle(&app, &mut computers, cx);
        app.update_in(cx, |app, _, cx| {
            assert_eq!(entry(app, "harbour"), ["harbour", "port"]);
            assert_eq!(entry(app, "kiln"), ["kiln"]);
            // Unlinking its project does not reach the others' records.
            app.show_apart(&id("kiln"), cx);
        });
        settle(&app, &mut computers, cx);
        assert_eq!(record(&computers, 0, "harbour"), ["port"]);

        app.update_in(cx, |app, window, cx| {
            // A computer that is removed takes what waited for it along.
            off(app, 1, true);
            app.show_apart(&id("harbour"), cx);
            assert!(app.settings.waiting.iter().any(|w| w.project == id("port")));
            let devbox = app.envs[1].cfg.id.clone();
            app.remove_environment(&devbox, window, cx);
            assert!(!app.settings.waiting.iter().any(|w| w.env == devbox));
        });
        crate::drawn::quit(cx);
    }
}
