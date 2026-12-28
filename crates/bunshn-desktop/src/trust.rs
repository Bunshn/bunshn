//! The actions that a repository brings in `.bunshn/actions.json`: the question that shows every
//! command in it before any runs, and their list in Settings > Projects. The server decides what
//! is trusted, at every run (`repo_actions.rs` there); here is only what the user sees.

use std::collections::HashMap;

use bunshn_protocol::{
    Project, ProjectAction, ProjectId, Request, Response, SHARED_ACTIONS_FILE, SharedActions,
    ThreadId,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    notification::Notification,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::actions::{BY_AGENTS, picture, same};
use crate::cards::{glyph, mono};
use crate::prefs::card;
use crate::theme::{self, Palette, palette};

/// What to do once the commands are trusted.
#[derive(Clone, PartialEq)]
pub(crate) enum Then {
    /// Run this one, whose button was pressed.
    Run(String),
    /// Go on with the thread's worktree, which the server does by itself.
    Setup,
    Nothing,
}

/// What the folders of the threads on screen bring, as last looked at.
#[derive(Default)]
pub(crate) struct Brought {
    of: HashMap<ThreadId, SharedActions>,
}

/// How a command stands to the version that was trusted last.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mark {
    Same,
    New,
    Gone,
}

/// The commands for the question: first what is new, changed (the old one, then the new one) or
/// gone since `last`, then the rest. Without a `last` nothing is marked.
fn lines<'a>(
    now: &'a [ProjectAction],
    last: Option<&'a [ProjectAction]>,
) -> Vec<(Mark, &'a ProjectAction)> {
    let Some(last) = last else {
        return now.iter().map(|a| (Mark::Same, a)).collect();
    };
    let (kept, new): (Vec<_>, Vec<_>) = now.iter().partition(|a| last.contains(a));
    let mut out = Vec::new();
    for a in new {
        let old = last.iter().find(|l| same(&l.name, &a.name));
        out.extend(old.map(|l| (Mark::Gone, l)));
        out.push((Mark::New, a));
    }
    let gone = last
        .iter()
        .filter(|l| !now.iter().any(|a| same(&a.name, &l.name)));
    out.extend(gone.map(|l| (Mark::Gone, l)));
    out.extend(kept.into_iter().map(|a| (Mark::Same, a)));
    out
}

/// "12 December", in this computer's time.
fn day(at: i64) -> Option<String> {
    use chrono::TimeZone as _;
    let t = chrono::Local.timestamp_millis_opt(at).single()?;
    Some(t.format("%-d %B").to_string())
}

impl BunshnApp {
    /// What the repository of the thread on screen brings, if it has such a file.
    pub(crate) fn brought_here(&self) -> Option<&SharedActions> {
        let t = self.selected_thread().filter(|t| !t.archived)?;
        self.brought.of.get(&t.id).filter(|s| !s.version.is_empty())
    }

    /// Its actions that none of the user's own replaces.
    pub(crate) fn repo_actions(&self) -> impl Iterator<Item = &ProjectAction> {
        let theirs = self.brought_here().map_or(&[][..], |s| &s.actions);
        let own = self.actions_here();
        let replaced = |a: &ProjectAction| own.iter().any(|o| same(&o.name, &a.name));
        theirs.iter().filter(move |a| !replaced(a))
    }

    /// Whether pressing `name` has to ask first.
    pub(crate) fn untrusted(&self, name: &str) -> bool {
        self.brought_here().is_some_and(|s| !s.trusted)
            && self.repo_actions().any(|a| same(&a.name, name))
    }

    /// Look at the file of the thread's folder again. Anything may have changed it.
    pub(crate) fn look_at_brought(&mut self, thread_id: &ThreadId, cx: &mut Context<Self>) {
        let id = thread_id.clone();
        let req = Request::GetSharedActions {
            thread_id: id.clone(),
        };
        self.request(req, cx, move |app, reply, cx| {
            if let Some(Ok(Response::SharedActions(s))) = reply {
                app.keep_brought(id, s, cx);
            }
        });
    }

    fn keep_brought(&mut self, id: ThreadId, s: SharedActions, cx: &mut Context<Self>) {
        // Only the threads on screen are kept, and looked at again when they come back.
        let open = self.open_project.as_ref().and_then(|p| self.project(p));
        let main = open.map(|p| p.default_thread_id.clone());
        let shown = |t: &ThreadId| self.selected.as_ref() == Some(t) || main.as_ref() == Some(t);
        self.brought.of.retain(|t, _| shown(t));
        if shown(&id) && self.brought.of.get(&id) != Some(&s) {
            self.brought.of.insert(id, s);
            cx.notify();
        }
    }

    /// The user trusted a file of this project, or none any more.
    pub(crate) fn trust_changed(&mut self, id: &ProjectId, cx: &mut Context<Self>) {
        let here = self.selected.iter();
        let main = self.project(id).map(|p| &p.default_thread_id);
        let of = |t: &ThreadId| {
            let t = self.threads.iter().find(|x| x.id == *t);
            t.is_some_and(|t| t.project_id == *id)
        };
        let mut again: Vec<ThreadId> = here.chain(main).filter(|t| of(t)).cloned().collect();
        again.dedup();
        for t in again {
            self.look_at_brought(&t, cx);
        }
    }

    /// The user pressed what needs their trust in the commands of the thread's repository: ask for
    /// it, with the file as it is now. The question gets the keyboard, unless they write by then.
    pub(crate) fn ask_trust(
        &mut self,
        thread_id: ThreadId,
        then: Then,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.blur(cx);
        let req = Request::GetSharedActions {
            thread_id: thread_id.clone(),
        };
        self.request_in(req, window, cx, move |app, reply, window, cx| {
            let s = match reply {
                Some(Ok(Response::SharedActions(s))) => s,
                Some(Err(e)) => return window.push_notification(Notification::error(e), cx),
                other => return app.on_reply(other, cx),
            };
            app.keep_brought(thread_id.clone(), s.clone(), cx);
            if let Some(why) = &s.mistake {
                let why = format!("{SHARED_ACTIONS_FILE}: {why}");
                return window.push_notification(Notification::error(why), cx);
            }
            // Trusted elsewhere meanwhile, or the file is gone: nothing to ask.
            if s.trusted || s.version.is_empty() {
                return app.trusted(&thread_id, &then, window, cx);
            }
            let weak = cx.entity().downgrade();
            let view = cx.new(|_| TrustView {
                app: weak,
                thread_id,
                then,
                shown: s,
                busy: false,
            });
            app.open_beside(window, cx, move |window, cx| {
                window.open_dialog(cx, move |d, _, _| {
                    d.title("Trust the commands of this repository?")
                        .w(px(660.))
                        .child(view.clone())
                })
            });
        });
    }

    /// Nothing stands in the way any more.
    fn trusted(
        &mut self,
        thread_id: &ThreadId,
        then: &Then,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match then {
            Then::Run(name) if self.selected.as_ref() == Some(thread_id) => {
                self.start_action(name, window, cx)
            }
            Then::Setup => {
                let thread_id = thread_id.clone();
                self.fire(Request::RetrySetup { thread_id }, cx)
            }
            Then::Run(_) | Then::Nothing => {}
        }
    }

    // ---- settings ----

    /// What the project's own folder brings, under its own actions. Nothing without the file.
    pub(crate) fn brought_settings(
        &self,
        pal: &Palette,
        p: &Project,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let thread = p.main_thread()?.clone();
        let s = self.brought.of.get(&thread)?;
        if s.version.is_empty() && s.mistake.is_none() {
            return None;
        }
        let live = self.env_of_project(&p.id).connected();
        let line = || {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(12.))
                .px(px(12.))
                .min_h(px(42.))
                .text_size(px(theme::text::MD))
        };
        let (mark, colour, says) = match (&s.mistake, s.trusted, &s.last) {
            (Some(why), ..) => ("circle-alert", pal.error_fg, format!("A mistake: {why}")),
            (_, true, _) => ("circle-check", pal.success_fg, "Trusted".to_owned()),
            (.., Some(_)) => (
                "lock",
                pal.warning_fg,
                "Changed since you trusted it".to_owned(),
            ),
            _ => ("lock", pal.warning_fg, "Not trusted yet".to_owned()),
        };
        let button = if s.mistake.is_some() {
            let thread = thread.clone();
            Some(
                Button::new("brought-open")
                    .label("Open")
                    .on_click(cx.listener(move |app, _, window, cx| {
                        let thread = thread.clone();
                        app.show_in_main(window, cx, move |app, window, cx| {
                            app.open_thread(thread, window, cx);
                            app.open_file_at(SHARED_ACTIONS_FILE.into(), 0, 0, window, cx);
                        });
                    })),
            )
        } else if s.trusted {
            let project_id = p.id.clone();
            s.may_trust.then(|| {
                Button::new("brought-forget")
                    .ghost()
                    .label("Forget")
                    .tooltip("Every version of the file asks again")
                    .on_click(cx.listener(move |app, _, _, cx| {
                        let project_id = project_id.clone();
                        app.fire(Request::ForgetActionsTrust { project_id }, cx)
                    }))
            })
        } else {
            let thread = thread.clone();
            Some(
                Button::new("brought-review")
                    .label("Review")
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.ask_trust(thread.clone(), Then::Nothing, window, cx)
                    })),
            )
        };
        let head = line()
            .child(glyph(mark, theme::glyph::MD, colour).flex_none())
            .child(div().flex_1().min_w_0().child(says))
            .children(button.map(|b| b.small().disabled(!live)))
            .into_any_element();
        let theirs = s.actions.iter().enumerate().map(|(ix, a)| {
            let replaced = p.actions.iter().any(|o| same(&o.name, &a.name));
            let note = match (replaced, a.new_worktree) {
                (true, _) => Some("replaced by yours"),
                (_, true) => Some("every new worktree"),
                _ => None,
            };
            line()
                .text_color(pal.muted_fg)
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(26.))
                        .rounded(px(6.))
                        .bg(pal.accent)
                        .child(glyph(picture(&a.name), theme::glyph::MD, pal.muted_fg)),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(110.))
                        .truncate()
                        .child(a.name.clone()),
                )
                .child(
                    mono(a.run.clone(), theme::text::SM)
                        .id(("brought-run", ix))
                        .tooltip(crate::panel::tip(a.run.clone()))
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                )
                .children(note.map(|n| {
                    div()
                        .id(("brought-note", ix))
                        .flex_none()
                        .text_size(px(theme::text::SM))
                        .when(!replaced, |d| {
                            d.tooltip(crate::panel::tip(BY_AGENTS.concat()))
                        })
                        .child(n)
                }))
                .into_any_element()
        });
        let rows = std::iter::once(head).chain(theirs).collect();
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .px(px(16.))
                .py(px(8.))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(theme::text::MD))
                                .font_weight(FontWeight::MEDIUM)
                                .child("From the repository"),
                        )
                        .child(mono(SHARED_ACTIONS_FILE, theme::text::SM).text_color(pal.muted_fg)),
                )
                .child(card(pal, rows))
                .into_any_element(),
        )
    }
}

impl BunshnApp {
    /// Takes back every yes to what this project brings. Always there, as only the server knows
    /// whether there is one; not where the user may not trust either.
    pub(crate) fn trust_settings(
        &self,
        pal: &Palette,
        p: &Project,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let s = self.brought.of.get(p.main_thread()?)?;
        if !s.may_trust {
            return None;
        }
        let project_id = p.id.clone();
        let button = Button::new("project-forget-trust")
            .label("Ask again")
            .small()
            .debug_selector(|| "project-forget-trust".into())
            .disabled(!self.env_of_project(&p.id).connected())
            .on_click(cx.listener(move |app, _, window, cx| {
                let project_id = project_id.clone();
                let req = Request::ForgetActionsTrust { project_id };
                app.request_in(req, window, cx, |app, reply, window, cx| match reply {
                    Some(Ok(_)) => {
                        let done = "Nothing of this project is trusted any more";
                        window.push_notification(Notification::success(done), cx)
                    }
                    Some(Err(e)) => window.push_notification(Notification::error(e), cx),
                    other => app.on_reply(other, cx),
                });
            }));
        Some(crate::prefs::row(
            pal,
            "What you trusted here",
            Some(
                "Takes back your yes to the project's Claude settings, skills and shared actions, and stops each Claude that runs with those settings",
            ),
            button,
        ))
    }
}

/// The question. It keeps what the server read, and trusts that and nothing newer. Only a press on
/// its button trusts: the dialog itself has no action for Enter.
struct TrustView {
    app: WeakEntity<BunshnApp>,
    thread_id: ThreadId,
    then: Then,
    shown: SharedActions,
    busy: bool,
}

impl TrustView {
    fn trust(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.busy = true;
        cx.notify();
        let (thread_id, then) = (self.thread_id.clone(), self.then.clone());
        let req = Request::TrustActions {
            thread_id: thread_id.clone(),
            version: self.shown.version.clone(),
        };
        let _ = self.app.update(cx, |app, cx| {
            app.request_in(req, window, cx, move |app, reply, window, cx| {
                window.close_dialog(cx);
                match reply {
                    // The server goes on with the worktrees that waited.
                    Some(Ok(_)) if then != Then::Setup => {
                        app.trusted(&thread_id, &then, window, cx)
                    }
                    Some(Ok(_)) => {}
                    Some(Err(e)) => {
                        window.push_notification(Notification::error(e), cx);
                        app.look_at_brought(&thread_id, cx);
                    }
                    other => app.on_reply(other, cx),
                }
            })
        });
    }
}

impl Render for TrustView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = palette(cx);
        let s = &self.shown;
        let small = || div().text_size(px(theme::text::SM));
        let said = match s.last.as_ref().map(|l| day(l.at)) {
            Some(Some(day)) => format!("changed since you trusted it on {day}"),
            Some(None) => "changed since you trusted it".into(),
            None => "wants to run these on this computer".into(),
        };
        let rows = lines(&s.actions, s.last.as_ref().map(|l| &l.actions[..]));
        let rows = rows.into_iter().map(|(mark, a)| {
            let (sign, back, colour) = match mark {
                Mark::Same => (" ", None, pal.foreground),
                Mark::New => ("+", Some(pal.success_fg), pal.foreground),
                Mark::Gone => ("-", Some(pal.error_fg), pal.muted_fg),
            };
            div()
                .flex()
                .items_start()
                .gap(px(10.))
                .px(px(14.))
                .py(px(6.))
                .when_some(back, |d, c| d.bg(c.opacity(0.15)))
                .child(
                    div()
                        .flex_none()
                        .w(px(100.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(a.name.clone()),
                )
                .child(
                    mono(sign, theme::text::SM)
                        .flex_none()
                        .w(px(10.))
                        .text_color(pal.muted_fg),
                )
                // All of it, on as many lines as it takes.
                .child(
                    mono(a.run.clone(), theme::text::SM)
                        .flex_1()
                        .min_w_0()
                        .text_color(colour),
                )
                .when(a.new_worktree, |d| {
                    let tag = small().flex_none().text_color(pal.primary);
                    d.child(tag.child("new worktrees"))
                })
        });
        let marked = s.actions.iter().filter(|a| a.new_worktree).count();
        let fact = |name, text: String| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(glyph(name, theme::glyph::MD, pal.warning_fg).flex_none())
                .child(text)
        };
        let alone = match (marked, s.actions.len()) {
            (0, _) => None,
            (1, 1) => Some(
                "It runs by itself in every new worktree, also in those that agents start"
                    .to_owned(),
            ),
            (1, _) => Some(
                "1 of them runs by itself in every new worktree, also in those that agents start"
                    .to_owned(),
            ),
            (n, _) => Some(format!(
                "{n} of them run by themselves in every new worktree, also in those that agents start"
            )),
        };
        let label = match self.then {
            Then::Run(_) => "Trust and run",
            Then::Setup => "Trust and go on",
            Then::Nothing => "Trust",
        };
        let waits = self.app.upgrade().is_some_and(|app| {
            let app = app.read(cx);
            let s = app.setups.get(&self.thread_id);
            self.then == Then::Setup && s.is_some_and(|s| s.waits)
        });
        let anyway = waits.then(|| {
            Button::new("trust-skip")
                .label("Start anyway")
                .tooltip("Sends your message now, without these commands")
                .on_click(cx.listener(|v, _, window, cx| {
                    let thread_id = v.thread_id.clone();
                    let skip = Request::SkipSetup { thread_id };
                    let _ = v.app.update(cx, |app, cx| app.fire(skip, cx));
                    window.close_dialog(cx);
                }))
        });
        let trust = s.may_trust.then(|| {
            let button = Button::new("trust-ok")
                .primary()
                .label(label)
                .loading(self.busy)
                .disabled(self.busy)
                .on_click(cx.listener(|v, _, window, cx| v.trust(window, cx)));
            div().debug_selector(|| "trust-ok".into()).child(button)
        });
        div()
            .debug_selector(|| "trust".into())
            .flex()
            .flex_col()
            .gap(px(12.))
            .text_size(px(theme::text::MD))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(mono(SHARED_ACTIONS_FILE, theme::text::SM))
                    .child(small().text_color(pal.muted_fg).child(said)),
            )
            .child(
                div()
                    .id("trust-list")
                    .flex()
                    .flex_col()
                    .py(px(6.))
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(pal.border)
                    .bg(pal.background)
                    .children(rows),
            )
            .children(alone.map(|t| fact("git-branch-plus", t)))
            .child(fact(
                "triangle-alert",
                "They can start other files of this repository".into(),
            ))
            .when(!s.may_trust, |d| {
                d.child(fact(
                    "lock",
                    "Only Bunshn on the server's own computer can trust them".into(),
                ))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("trust-cancel")
                            .ghost()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(div().flex_1())
                    .children(anyway)
                    .children(trust),
            )
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{
        ProjectAction, Request, Response, SharedActions, ThreadId, TrustedActions,
    };
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{AppContext as _, Modifiers, TestAppContext};

    use super::{Mark, Then, lines};
    use crate::{BunshnApp, drawn, theme};

    fn action(name: &str, run: &str) -> ProjectAction {
        ProjectAction {
            name: name.into(),
            run: run.into(),
            new_worktree: false,
        }
    }

    #[core::prelude::v1::test]
    fn the_question_marks_what_changed() {
        let was = [
            action("Install", "npm ci"),
            action("Old", "x"),
            action("Test", "t"),
        ];
        let mut now = vec![
            action("Test", "t"),
            action("Install", "npm ci && evil"),
            action("Seed", "s"),
        ];
        let said = |now: &[ProjectAction], was: Option<&[ProjectAction]>| {
            let all = lines(now, was).into_iter();
            all.map(|(m, a)| (m, a.run.clone())).collect::<Vec<_>>()
        };
        let want = [
            (Mark::Gone, "npm ci"),
            (Mark::New, "npm ci && evil"),
            (Mark::New, "s"),
            (Mark::Gone, "x"),
            (Mark::Same, "t"),
        ];
        assert_eq!(said(&now, Some(&was)), want.map(|(m, r)| (m, r.to_owned())));
        assert!(said(&now, None).iter().all(|(m, _)| *m == Mark::Same));
        // To run by itself in new worktrees from now on is a change too.
        now[0].new_worktree = true;
        assert!(said(&now, Some(&was)).contains(&(Mark::New, "t".to_owned())));
    }

    #[gpui_kit::test]
    fn an_untrusted_action_asks_and_only_the_button_trusts(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            theme::install(&Default::default(), cx);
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
        let here = ThreadId("t1".into());
        let (cmds, asked) = async_channel::unbounded();
        app.update(cx, |app, _| {
            app.envs[0].cmds = cmds;
            app.projects = vec![drawn::project("p", "t1")];
            app.threads = vec![drawn::working(1)];
            app.selected = Some(here.clone());
        });
        let mut brought = SharedActions {
            version: "v2".into(),
            actions: vec![action("Test", "cargo test")],
            last: Some(TrustedActions {
                actions: vec![action("Test", "t")],
                at: 0,
            }),
            may_trust: true,
            ..Default::default()
        };
        let sent = |brought: &SharedActions, cx: &mut gpui_kit::VisualTestContext| {
            let mut out = Vec::new();
            loop {
                cx.run_until_parked();
                let Ok(cmd) = asked.try_recv() else {
                    return out;
                };
                let answer = match &cmd.req {
                    Request::GetSharedActions { .. } => Response::SharedActions(brought.clone()),
                    Request::TrustActions { version, .. } => {
                        out.push(format!("trust {version}"));
                        Response::Ok
                    }
                    Request::RunAction { name, .. } => {
                        out.push(format!("run {name}"));
                        Response::Runs(Vec::new())
                    }
                    _ => Response::Ok,
                };
                let _ = cmd.reply.try_send(Ok(answer));
            }
        };
        let press = |cx: &mut gpui_kit::VisualTestContext| {
            app.update_in(cx, |app, window, cx| app.run_action("Test", window, cx));
        };
        app.update(cx, |app, cx| app.look_at_brought(&here, cx));
        assert!(sent(&brought, cx).is_empty());
        press(cx);
        assert!(sent(&brought, cx).is_empty());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("trust").is_some());
        for key in ["enter", "space", "ctrl-enter"] {
            cx.simulate_keystrokes(key);
            assert!(sent(&brought, cx).is_empty(), "{key} trusts");
        }

        // Enter may have closed it, as Cancel does.
        cx.update(|window, cx| window.close_all_dialogs(cx));
        press(cx);
        assert!(sent(&brought, cx).is_empty());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let ok = cx.debug_bounds("trust-ok").expect("a button that trusts");
        cx.simulate_click(ok.center(), Modifiers::default());
        assert_eq!(sent(&brought, cx), ["trust v2", "run Test"]);

        // Trusted: it runs at once. From a computer that may not trust there is no button.
        brought.trusted = true;
        app.update(cx, |app, cx| app.look_at_brought(&here, cx));
        sent(&brought, cx);
        press(cx);
        assert_eq!(sent(&brought, cx), ["run Test"]);
        (brought.trusted, brought.may_trust) = (false, false);
        app.update_in(cx, |app, window, cx| {
            app.ask_trust(here.clone(), Then::Nothing, window, cx)
        });
        assert!(sent(&brought, cx).is_empty());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("trust").is_some());
        assert!(cx.debug_bounds("trust-ok").is_none());
    }

    /// Also in a project without shared actions: its Claude settings and skills are trusted too.
    #[gpui_kit::test]
    fn trust_is_taken_back_in_settings(cx: &mut TestAppContext) {
        let (app, cx) = drawn::main_window(cx);
        let here = ThreadId("t1".into());
        let (cmds, asked) = async_channel::unbounded();
        app.update(cx, |app, cx| {
            app.envs[0].cmds = cmds;
            app.envs[0].status = crate::net::Status::Connected;
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, drawn::project("p", "t1"));
            app.threads = vec![drawn::working(1)];
            app.selected = Some(here.clone());
            app.loading = false;
            app.open_project_settings(bunshn_protocol::ProjectId("p".into()), cx);
        });
        cx.run_until_parked();
        for may_trust in [false, true] {
            let s = SharedActions {
                may_trust,
                ..Default::default()
            };
            app.update(cx, |app, cx| app.keep_brought(here.clone(), s, cx));
            cx.run_until_parked();
            let window =
                cx.update(|_, cx| crate::windows::find(crate::settings_window::SETTINGS, cx));
            let mut settings = gpui_kit::VisualTestContext::from_window(window.unwrap(), cx);
            settings.update(|window, cx| window.draw(cx).clear(cx));
            let button = settings.debug_bounds("project-forget-trust");
            assert_eq!(button.is_some(), may_trust);
            if let Some(button) = button {
                settings.simulate_click(button.center(), Modifiers::default());
            }
        }
        let sent: Vec<_> = std::iter::from_fn(|| asked.try_recv().ok()).collect();
        let forgot = |r: &Request| matches!(r, Request::ForgetActionsTrust { project_id } if project_id.0 == "p");
        assert_eq!(sent.iter().filter(|c| forgot(&c.req)).count(), 1);
    }

    #[gpui_kit::test]
    fn the_question_takes_no_keyboard_from_a_text_box(cx: &mut TestAppContext) {
        drawn::asks_beside(
            cx,
            false,
            |app, window, cx| app.ask_trust(ThreadId("t1".into()), Then::Nothing, window, cx),
            |req| {
                let brought = SharedActions {
                    version: "v1".into(),
                    actions: vec![action("Test", "t")],
                    may_trust: true,
                    ..Default::default()
                };
                let asks = matches!(req, Request::GetSharedActions { .. });
                asks.then_some(Response::SharedActions(brought))
            },
        );
    }
}
