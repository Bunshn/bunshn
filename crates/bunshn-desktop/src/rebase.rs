//! After a rebase and before one: the line at the end of the chat with Undo and Force-push, and
//! the questions about commits that are on a remote. The server does the rebasing (`rebase.rs`
//! there); its conflicts are on the merge card (`conflict.rs`).

use bunshn_protocol::{
    MergeOf, PrInfo, PrState, ProjectId, RebaseAsk, Rebased, Replaces, Request, Thread, ThreadId,
    UpdateMethod,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    dialog::{AlertDialog, Dialog},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    BunshnApp,
    branchmenu::{Act, mark},
    git::{notify_err, notify_ok},
    sidebar::icon,
    theme::{self, Palette, palette, text},
};

pub(crate) fn commits(n: u32) -> String {
    format!("{n} commit{}", if n == 1 { "" } else { "s" })
}

/// "3 commits replace 3 on origin/mine", for the branch `branch`: only one of the same name is
/// replaced.
pub(crate) fn replaces(p: &Replaces, branch: &str) -> String {
    let verb = if p.commits == 1 {
        "replaces"
    } else {
        "replace"
    };
    format!(
        "{} {verb} {} on {}/{branch}",
        commits(p.commits),
        p.on_remote,
        p.remote
    )
}

/// What the question says of the remote, with the whole name of its branch: it is the same as here.
fn must_replace(ask: &RebaseAsk) -> String {
    format!(
        "Your next push must then replace the {} on {}/{}.",
        commits(ask.on_remote),
        ask.remote,
        ask.branch
    )
}

/// What else the question names: an icon, what it is, and what becomes of it.
fn touched(pr: Option<&PrInfo>) -> Vec<(&'static str, String, String)> {
    let mut rows = Vec::new();
    if let Some(pr) = pr.filter(|p| p.state == PrState::Open) {
        let name = pr
            .number
            .map_or("The pull request".into(), |n| format!("#{n}"));
        let checks = pr.checks.map_or(0, |c| c.passed + c.failed + c.running);
        let again = match checks {
            0 => "its checks run again".to_owned(),
            1 => "its check runs again".to_owned(),
            n => format!("its {n} checks run again"),
        };
        rows.push(("git-pull-request", name, again));
        rows.push((
            "message-square-text",
            "Its reviews".into(),
            "may lose their place".into(),
        ));
    }
    rows.push((
        "users",
        "Anyone with a copy".into(),
        "has to fetch it anew".into(),
    ));
    rows
}

impl BunshnApp {
    pub(crate) fn put_rebased(&mut self, env_id: &str, rebased: Vec<Rebased>) {
        let envs = &self.project_env;
        let theirs = |r: &Rebased| envs.get(&r.project_id).is_some_and(|e| *e != env_id);
        self.rebased.retain(theirs);
        self.rebased.extend(rebased);
    }

    pub(crate) fn rebased_changed(
        &mut self,
        project: &ProjectId,
        rebased: Vec<Rebased>,
        cx: &mut Context<Self>,
    ) {
        self.rebased.retain(|r| r.project_id != *project);
        self.rebased.extend(rebased);
        self.fetch_branch_list(false, cx);
    }

    /// The last rebase of the branch that `t` works on, while something is left to do about it.
    pub(crate) fn rebased_in(&self, t: &Thread) -> Option<&Rebased> {
        self.rebased.iter().find(|r| r.is_in(t))
    }

    /// The commits of `t` that only a force-push brings to the remote.
    pub(crate) fn replacing(&self, t: &Thread) -> Option<&Replaces> {
        let push = self.rebased_in(t)?.push.as_ref();
        push.filter(|p| !p.moved)
    }

    pub(crate) fn rebased_on_screen(&self) -> Option<&Rebased> {
        let t = self.selected_thread().filter(|_| self.draft.is_none())?;
        self.rebased_in(t).filter(|_| self.merge_in(t).is_none())
    }

    /// The end of the chat after a rebase.
    pub(crate) fn render_rebased(&self, r: &Rebased, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let Some(t) = self.selected_thread() else {
            return div().into_any_element();
        };
        let waits = r.push.as_ref();
        let says = match waits {
            Some(p) if p.moved => format!("Someone pushed to {} meanwhile", r.branch),
            Some(p) => replaces(p, &r.branch),
            None => format!("{} on {}", commits(r.commits), r.from),
        };
        div()
            .debug_selector(|| "rebased".into())
            .flex()
            .items_center()
            .gap(px(8.))
            .font_family(theme::sans())
            .text_size(px(text::MD))
            .text_color(pal.muted_fg)
            .child(mark("git-merge", pal.muted_fg))
            .child(div().min_w_0().child(says))
            .children(waits.map(|p| self.push_button(t, p, cx)))
            .children(r.undo.then(|| self.undo_button(t, cx)))
            .into_any_element()
    }

    /// Force-push, or Pull if there is something new.
    pub(crate) fn push_button(&self, t: &Thread, p: &Replaces, cx: &mut Context<Self>) -> Button {
        let off = self.branches_off(t, None).is_some() || self.branch_menu.running();
        let (id, expect) = (t.id.clone(), p.expect.clone());
        let button = Button::new("rebase-push").small().outline().disabled(off);
        match p.moved {
            true => button
                .label("Pull")
                .on_click(cx.listener(move |app, _, window, cx| {
                    app.press_sync(id.clone(), Act::Pull, window, cx)
                })),
            false => button
                .icon(icon("arrow-up"))
                .label("Force-push")
                .tooltip(format!(
                    "Replaces {}/{} with this branch",
                    p.remote,
                    t.branch.as_deref().unwrap_or_default()
                ))
                .on_click(cx.listener(move |app, _, window, cx| {
                    app.force_push(id.clone(), expect.clone(), window, cx)
                })),
        }
    }

    pub(crate) fn undo_button(&self, t: &Thread, cx: &mut Context<Self>) -> Button {
        let off = self.branches_off(t, None).is_some() || self.branch_menu.running();
        let id = t.id.clone();
        Button::new("rebase-undo")
            .small()
            .ghost()
            .label("Undo")
            .tooltip("Back to the commits from before the rebase")
            .disabled(off)
            .on_click(cx.listener(move |app, _, window, cx| {
                app.sync_branch(id.clone(), Act::UndoRebase, false, window, cx)
            }))
    }

    pub(crate) fn force_push(
        &mut self,
        thread_id: ThreadId,
        expect: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.branch_menu.set_running(true) {
            return;
        }
        cx.notify();
        let req = Request::ForcePush { thread_id, expect };
        self.request_in(req, window, cx, |app, reply, window, cx| {
            app.branch_menu.set_running(false);
            match reply {
                Some(Ok(_)) => {
                    notify_ok(window, cx, "Pushed");
                    app.pull_pushed(cx);
                }
                Some(Err(e)) => notify_err(window, cx, e),
                None => {}
            }
            app.fetch_branch_list(false, cx);
            cx.notify();
        });
    }

    /// Commits that are on the remote would get new ids.
    pub(crate) fn ask_rebase(
        &mut self,
        thread: ThreadId,
        ask: RebaseAsk,
        stash: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.threads.iter().find(|t| t.id == thread);
        let rows = touched(t.and_then(|t| t.pr.as_ref()));
        let app = cx.entity();
        let ask = move |d: Dialog, _: &mut Window, cx: &mut App| {
            let pal = palette(cx);
            let gets = match ask.commits {
                1 => "gets a new id for its commit.".to_owned(),
                n => format!("gets new ids for its {}.", commits(n)),
            };
            let button = |key: &'static str, label: &'static str, method: UpdateMethod| {
                let (app, thread) = (app.clone(), thread.clone());
                Button::new(key)
                    .label(label)
                    .on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        let act = Act::By(MergeOf::Base, method);
                        app.update(cx, |app, cx| {
                            app.sync_branch(thread.clone(), act, stash, window, cx)
                        });
                    })
            };
            d.title(format!(
                "Rebase a branch that is already on {}?",
                ask.remote
            ))
            .w(px(560.))
            .child(
                div()
                    .debug_selector(|| "rebase-ask".into())
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .text_size(px(text::MD))
                    .child(
                        div()
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_x(px(6.))
                                    .child(
                                        div().font_family(theme::mono()).child(ask.branch.clone()),
                                    )
                                    .child(gets),
                            )
                            .child(must_replace(&ask)),
                    )
                    .child(what_it_touches(&rows, &pal))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new("rebase-cancel")
                                    .ghost()
                                    .label("Cancel")
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            )
                            .child(div().flex_1())
                            .child(
                                button("rebase-merge", "Merge this time", UpdateMethod::Merge)
                                    .outline(),
                            )
                            .child(button("rebase-go", "Rebase", UpdateMethod::Rebase).primary()),
                    ),
            )
        };
        self.open_beside(window, cx, |window, cx| window.open_dialog(cx, ask));
    }

    /// The remote's branch was replaced from elsewhere, and `own` commits are only here.
    pub(crate) fn ask_replaced(
        &mut self,
        thread: ThreadId,
        own: u32,
        stash: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let app = cx.entity();
        let ask = move |alert: AlertDialog, _: &mut Window, _: &mut App| {
            let (app, thread) = (app.clone(), thread.clone());
            let (only, them) = match own {
                1 => ("is", "it"),
                _ => ("are", "them"),
            };
            alert
                .title("The branch was replaced on the remote")
                .description(format!(
                    "{} {only} only here. Keep {them} as a new branch, and take the remote's \
                     version in this one.",
                    commits(own)
                ))
                .confirm()
                .ok_text("Keep mine as a branch")
                .ok_variant(ButtonVariant::Primary)
                .cancel_text("Cancel")
                .on_ok(move |_, window, cx| {
                    app.update(cx, |app, cx| {
                        app.sync_branch(thread.clone(), Act::TakeRemote, stash, window, cx)
                    });
                    true
                })
        };
        self.open_beside(window, cx, |window, cx| window.open_alert_dialog(cx, ask));
    }
}

fn what_it_touches(rows: &[(&'static str, String, String)], pal: &Palette) -> Div {
    let line = |(glyph, what, then): &(&'static str, String, String)| {
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .h(px(40.))
            .child(mark(glyph, pal.warning_fg))
            .child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::MEDIUM)
                    .child(what.clone()),
            )
            .child(div().text_color(pal.muted_fg).child(then.clone()))
    };
    div()
        .px(px(16.))
        .py(px(6.))
        .rounded(px(8.))
        .border_1()
        .border_color(pal.border)
        .bg(pal.background)
        .when(!rows.is_empty(), |d| d.children(rows.iter().map(line)))
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{
        CheckCounts, MergeOf, PrInfo, PrState, ProjectId, RebaseAsk, Rebased, Replaces, Request,
        Response, SyncOutcome, ThreadId, ThreadStatus, UpdateMethod,
    };
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{AppContext as _, TestAppContext};

    use super::{Act, BunshnApp, must_replace, replaces, touched};
    use crate::drawn;

    fn rebased(push: Option<(&str, bool)>) -> Rebased {
        Rebased {
            project_id: ProjectId("p".into()),
            thread_id: ThreadId("t1".into()),
            branch: "mine".into(),
            from: "main".into(),
            commits: 3,
            undo: true,
            push: push.map(|(expect, moved)| Replaces {
                remote: "origin".into(),
                commits: 3,
                on_remote: 2,
                expect: expect.into(),
                moved,
            }),
        }
    }

    #[test]
    fn the_question_names_what_a_rebase_touches() {
        let first = |rows: Vec<(&str, String, String)>| rows[0].1.clone() + ", " + &rows[0].2;
        assert_eq!(
            first(touched(None)),
            "Anyone with a copy, has to fetch it anew"
        );
        let mut pr = PrInfo {
            url: String::new(),
            number: Some(42),
            state: PrState::Open,
            checks: Some(CheckCounts {
                passed: 3,
                running: 1,
                ..Default::default()
            }),
        };
        assert_eq!(first(touched(Some(&pr))), "#42, its 4 checks run again");
        pr.state = PrState::Merged;
        assert_eq!(touched(Some(&pr)).len(), 1);
        let push = rebased(Some(("a", false))).push.unwrap();
        assert_eq!(
            replaces(&push, "mine"),
            "3 commits replace 2 on origin/mine"
        );
        let ask = RebaseAsk {
            branch: "mine".into(),
            remote: "origin".into(),
            commits: 3,
            on_remote: 2,
        };
        let says = "Your next push must then replace the 2 commits on origin/mine.";
        assert_eq!(must_replace(&ask), says);
    }

    /// The answer to the question goes out as a request of its own, and the push names the commit
    /// that was seen.
    #[gpui_kit::test]
    fn a_pushed_branch_is_asked_about_and_then_pushed_with_force(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(&Default::default(), cx);
        });
        let (net, _) = async_channel::unbounded();
        let mut made = None;
        // With a `Root`, which holds the dialogs.
        let (_, cx) = cx.add_window_view(|window, cx| {
            let dir = std::env::temp_dir().join("bunshn-no-such-folder");
            let app = cx.new(|cx| BunshnApp::new(net, dir, Default::default(), window, cx));
            made = Some(app.clone());
            gpui_kit::component::Root::new(app, window, cx)
        });
        let app = made.unwrap();
        app.update(cx, |app, _| app.settings.unread = Some("a test".into()));
        let (net, sent) = async_channel::unbounded::<crate::net::Cmd>();
        let id = ThreadId("t1".into());
        let next = || {
            std::iter::from_fn(|| sent.try_recv().ok()).find(|c| {
                !matches!(
                    c.req,
                    Request::ListBranchesDetailed { .. }
                        | Request::GetGitStatus { .. }
                        | Request::GetDiff { .. }
                )
            })
        };
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.envs[0].cmds = net;
            app.put_project(env, drawn::project("p", "t1"));
            app.threads = vec![drawn::working(1)];
            app.threads[0].status = ThreadStatus::Idle;
            app.threads[0].branch = Some("mine".into());
            app.selected = Some(id.clone());
            app.sync_branch(id.clone(), Act::Update, true, window, cx);
        });
        let asked = next().unwrap();
        let ask = SyncOutcome::OnRemote(RebaseAsk {
            branch: "mine".into(),
            remote: "origin".into(),
            commits: 3,
            on_remote: 2,
        });
        asked.reply.try_send(Ok(Response::Sync(ask))).unwrap();
        cx.run_until_parked();
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
        assert!(next().is_none(), "nothing is done without an answer");
        app.update_in(cx, |app, window, cx| {
            let act = Act::By(MergeOf::Base, UpdateMethod::Rebase);
            app.sync_branch(id.clone(), act, true, window, cx);
        });
        let asked = next().unwrap();
        let bring = Request::BringIn {
            thread_id: id.clone(),
            what: MergeOf::Base,
            method: UpdateMethod::Rebase,
            stash: true,
        };
        assert_eq!(asked.req, bring);
        let done = Response::Sync(SyncOutcome::Done);
        asked.reply.try_send(Ok(done)).unwrap();
        cx.run_until_parked();

        let mut hear = |r: Rebased| {
            app.update(cx, |app, cx| {
                app.rebased_changed(&ProjectId("p".into()), vec![r], cx);
                let t = app.threads[0].clone();
                let expect = app.replacing(&t).map(|p| p.expect.clone());
                (app.rebased_on_screen().is_some(), expect)
            })
        };
        assert_eq!(hear(rebased(None)), (true, None));
        assert_eq!(hear(rebased(Some(("a", true)))), (true, None));
        assert_eq!(hear(rebased(Some(("a", false)))), (true, Some("a".into())));
        let mut other = rebased(None);
        other.branch = "other".into();
        assert_eq!(hear(other), (false, None));

        app.update_in(cx, |app, window, cx| {
            app.force_push(id.clone(), "a".into(), window, cx);
            app.force_push(id.clone(), "a".into(), window, cx);
        });
        let expect = "a".to_owned();
        let thread_id = id;
        assert_eq!(
            next().unwrap().req,
            Request::ForcePush { thread_id, expect }
        );
        assert!(next().is_none(), "one press, one push");
    }

    #[gpui_kit::test]
    fn the_questions_take_no_keyboard_from_a_text_box(cx: &mut TestAppContext) {
        let ask = RebaseAsk {
            branch: "mine".into(),
            remote: "origin".into(),
            commits: 3,
            on_remote: 2,
        };
        for asks in [SyncOutcome::OnRemote(ask), SyncOutcome::Replaced(2)] {
            drawn::asks_beside(
                cx,
                false,
                |app, window, cx| app.press_sync(ThreadId("t1".into()), Act::Update, window, cx),
                |req| {
                    let asked = matches!(req, Request::UpdateFromBase { .. });
                    asked.then(|| Response::Sync(asks.clone()))
                },
            );
        }
    }
}
