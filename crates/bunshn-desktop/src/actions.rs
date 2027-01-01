//! The project's actions: their buttons in the terminal drawer, the card of one that failed, and
//! their list in Settings > Projects. The server runs them (`actions.rs` there).

use bunshn_client::words::shorten_cmd;
use bunshn_protocol::{
    MAX_ACTION_NAME, MAX_ACTIONS, MessageTo, Project, ProjectAction, ProjectId, Request, Response,
    Run, SuggestedActions, ThreadId,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    notification::Notification,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::cards::{fmt_ms, glyph, mono};
use crate::panel::tip;
use crate::prefs::card;
use crate::settings::PanelTab;
use crate::sidebar::icon;
use crate::theme::{self, Palette, palette};
use crate::timeline::Item;
use crate::trust::Then;

/// What the open project's files offer, and for which actions of it that was asked.
#[derive(Default)]
pub(crate) struct Offered {
    asked: Option<(ProjectId, Vec<ProjectAction>)>,
    files: Vec<SuggestedActions>,
}

/// What "Run in every new worktree" also means: a branch can change what a command starts.
pub(crate) const BY_AGENTS: [&str; 2] = [
    "Also in worktrees that agents start, ",
    "with whatever the files of that branch hold",
];

/// The icon that fits what an action is called.
pub(crate) fn picture(name: &str) -> &'static str {
    const KNOWN: &[(&[&str], &str)] = &[
        (&["dev", "start", "serve", "watch", "run"], "monitor-play"),
        (&["test", "check", "e2e", "bench"], "flask-conical"),
        (&["build", "compile", "bundle"], "hammer"),
        (&["install", "setup", "download"], "download"),
        (&["lint", "format", "fmt", "clippy", "fix"], "brush"),
        (&["db", "seed", "migrate", "database"], "database"),
        (&["deploy", "release", "publish"], "rocket"),
    ];
    let name = name.to_lowercase();
    let mut words = name.split(|c: char| !c.is_alphanumeric());
    words
        .find_map(|w| KNOWN.iter().find(|(of, _)| of.contains(&w)))
        .map_or("play", |(_, icon)| icon)
}

pub(crate) fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// The names of the actions that run in these threads, as "Dev and Test".
fn names(runs: &[&Run]) -> Option<String> {
    let mut names: Vec<&str> = (runs.iter())
        .filter(|r| r.ended_at.is_none())
        .filter_map(|r| r.action.as_deref())
        .collect();
    names.dedup();
    let (last, rest) = names.split_last()?;
    Some(match rest {
        [] => (*last).to_owned(),
        rest => format!("{} and {last}", rest.join(", ")),
    })
}

impl BunshnApp {
    /// The actions that the open thread can run.
    pub(crate) fn actions_here(&self) -> &[ProjectAction] {
        let t = self.selected_thread().filter(|t| !t.archived);
        let p = t.and_then(|t| self.project(&t.project_id));
        p.map_or(&[], |p| &p.actions)
    }

    /// The open thread's run of this action that is on the list.
    fn run_of(&self, name: &str) -> Option<&Run> {
        let mut runs = self.runs_here().iter().rev();
        runs.find(|r| r.action.as_deref().is_some_and(|n| same(n, name)))
    }

    /// "Stops Dev and Test." for a dialog that ends what runs in the thread.
    pub(crate) fn stops_actions(&self, id: &ThreadId) -> Option<String> {
        let runs: Vec<&Run> = self.runs.get(id)?.iter().collect();
        names(&runs).map(|names| format!("Stops {names}."))
    }

    /// Start an action in the open thread and turn to its terminal. One that runs is only shown,
    /// and one of the repository that the user has not trusted asks first.
    pub(crate) fn run_action(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        if !self.in_main_window(window) {
            let name = name.to_owned();
            return self.show_in_main(window, cx, move |app, window, cx| {
                app.run_action(&name, window, cx)
            });
        }
        let going = self.run_of(name).filter(|r| r.ended_at.is_none());
        if let Some(id) = going.map(|r| r.id) {
            return self.pick_terminal(id, window, cx);
        }
        if self.untrusted(name) {
            return self.ask_trust(thread_id, Then::Run(name.to_owned()), window, cx);
        }
        // Its terminal gets the keyboard once it is there, and no other one before that.
        window.blur(cx);
        self.start_action(name, window, cx);
    }

    /// Start an action that has nothing to ask, as far as is known here, and show its terminal.
    pub(crate) fn start_action(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        let req = Request::RunAction {
            thread_id: thread_id.clone(),
            name: name.to_owned(),
        };
        self.request_in(req, window, cx, move |app, reply, window, cx| {
            match reply {
                Some(Ok(Response::Runs(runs))) => {
                    for run in runs {
                        let id = run.id;
                        // It may have ended before this came.
                        let known = app.runs.get(&thread_id).into_iter().flatten();
                        if !known.into_iter().any(|r| r.id == id) {
                            app.run_changed(thread_id.clone(), run, cx);
                        }
                        if app.selected.as_ref() == Some(&thread_id) && app.draft.is_none() {
                            app.show_started(id, window, cx);
                        }
                    }
                }
                Some(Err(e)) => {
                    window.push_notification(Notification::error(e), cx);
                    // The repository's file may be another one than was last seen here.
                    app.look_at_brought(&thread_id, cx);
                }
                other => app.on_reply(other, cx),
            }
        });
    }

    /// The terminal of an action that has started. It takes the keyboard unless the user went
    /// elsewhere, and does not come in front of one that they type in.
    pub(crate) fn show_started(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        // In a narrow window it would also take the place of the chat.
        let free = window.focused(cx).is_none_or(|at| at == self.focus);
        let covers = self.boards.narrow && !self.in_sight(PanelTab::Terminal) && !free;
        let typed = self.term_focus.is_focused(window);
        if covers || typed && self.term_at().is_none_or(|(_, at)| at != id) {
            self.offers.run = Some(id);
            return cx.notify();
        }
        self.show_terminal(id, cx);
        if free {
            window.focus(&self.term_focus, cx);
        }
    }

    /// Beside the tabs of the terminal: a button for each action that has no tab, and one
    /// that adds an action.
    pub(crate) fn action_buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = self.selected_thread().filter(|t| !t.archived);
        let Some(p) = t.and_then(|t| self.project(&t.project_id)) else {
            return Vec::new();
        };
        let id = p.id.clone();
        let live = self.connected();
        let trusted = self.brought_here().is_some_and(|s| s.trusted);
        let own = p.actions.iter().map(|a| ("play", a, a.run.clone()));
        let theirs = self.repo_actions().map(|a| match trusted {
            true => (
                "folder-git-2",
                a,
                format!("{} (from the repository)", a.run),
            ),
            false => (
                "lock",
                a,
                format!("{} (from the repository, not trusted)", a.run),
            ),
        });
        let new = own.chain(theirs);
        let new = new.filter(|(_, a, _)| self.run_of(&a.name).is_none());
        let mut out: Vec<AnyElement> = new
            .map(|(mark, a, about)| {
                let name = a.name.clone();
                Button::new(SharedString::from(format!("action-{name}")))
                    .icon(icon(mark))
                    .label(name.clone())
                    .outline()
                    .xsmall()
                    .disabled(!live)
                    .tooltip(about)
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.run_action(&name, window, cx);
                    }))
                    .into_any_element()
            })
            .collect();
        out.push(
            Button::new("action-new")
                .icon(icon("plus"))
                .ghost()
                .xsmall()
                .disabled(!live)
                .tooltip("Add an action")
                .on_click(cx.listener(move |app, _, window, cx| {
                    app.edit_action(id.clone(), None, window, cx);
                }))
                .into_any_element(),
        );
        out
    }

    /// The drawer's button for an action that has ended.
    pub(crate) fn again_button(&self, run: &Run, cx: &mut Context<Self>) -> Option<Button> {
        let name = run.action.clone()?;
        // A script of the chat is no saved action: its own text runs again.
        let script = bunshn_client::script::script_of_run(run);
        let thread = self.selected.clone()?;
        Some(
            Button::new("action-again")
                .icon(icon("rotate-ccw"))
                .ghost()
                .xsmall()
                .disabled(!self.connected())
                .tooltip("Run again")
                .on_click(cx.listener(move |app, _, window, cx| match &script {
                    Some(s) => app.run_script(thread.clone(), s.clone(), window, cx),
                    None => app.run_action(&name, window, cx),
                })),
        )
    }

    /// The runs of actions that failed since the user's last message.
    pub(crate) fn failed_actions(&self) -> Vec<u64> {
        let wrote = self.tl.items.iter().rev().find_map(|i| match i {
            Item::Msg { at, .. } if i.is_user() => Some(*at),
            _ => None,
        });
        let failed = self.runs_here().iter().filter(|r| {
            r.action.is_some()
                && !r.is_script()
                && !r.setup
                && r.code.is_some_and(|c| c != 0)
                && r.ended_at >= wrote.or(Some(i64::MIN))
        });
        failed.map(|r| r.id).collect()
    }

    pub(crate) fn render_failed_action(&self, id: u64, cx: &mut Context<Self>) -> AnyElement {
        let (Some(run), Some(t)) = (self.run_here(id), self.selected_thread()) else {
            return div().into_any_element();
        };
        let (Some(name), Some(code)) = (run.action.clone(), run.code) else {
            return div().into_any_element();
        };
        let pal = palette(cx);
        let took = run.ended_at.unwrap_or(run.started_at) - run.started_at;
        let live = self.connected();
        // An action that is gone since cannot run again.
        let mut there = self.actions_here().iter().chain(self.repo_actions());
        let there = there.any(|a| same(&a.name, &name));
        let again = there.then(|| {
            let name = name.clone();
            Button::new(("failed-again", id))
                .label("Run again")
                .small()
                .disabled(!live)
                .on_click(cx.listener(move |app, _, window, cx| {
                    app.run_action(&name, window, cx);
                }))
        });
        let ask = Button::new(("failed-ask", id))
            .primary()
            .small()
            .icon(icon("sparkles"))
            .label(format!("Ask {}", t.provider.agent()))
            .disabled(!live || self.fixing.is_some())
            .tooltip("Writes a message with the output. You send it.")
            .on_click(cx.listener(move |app, _, window, cx| {
                cx.stop_propagation();
                app.ask_about_run(id, window, cx);
            }));
        div()
            .debug_selector(|| "failed-action".into())
            .id(("failed-action", id))
            .flex()
            .items_center()
            .gap(px(12.))
            .p(px(12.))
            .rounded(px(10.))
            .border_1()
            .border_color(pal.border)
            .bg(pal.card)
            .font_family(theme::sans())
            .text_size(px(theme::text::MD))
            .child(glyph("circle-x", theme::glyph::MD, pal.error_fg).flex_none())
            .child(
                div()
                    .id(("failed-open", id))
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(12.))
                    .cursor_pointer()
                    .tooltip(tip("Show the output".into()))
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.pick_terminal(id, window, cx);
                    }))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::MEDIUM)
                            .child(name),
                    )
                    .child(
                        mono(
                            shorten_cmd(&run.command, &self.thread_root()),
                            theme::text::SM,
                        )
                        .min_w_0()
                        .truncate()
                        .text_color(pal.muted_fg),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(pal.error_fg)
                            .child(format!("exit code {code} \u{b7} {}", fmt_ms(took))),
                    ),
            )
            .children(again)
            .child(ask)
            .into_any_element()
    }

    /// Put a message about an action that failed, with its output, into the thread's box.
    fn ask_about_run(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread_id) = self.selected.clone().filter(|_| self.fixing.is_none()) else {
            return;
        };
        if !self.in_main_window(window) {
            return self.show_in_main(window, cx, move |app, window, cx| {
                app.ask_about_run(id, window, cx)
            });
        }
        self.fixing = Some(thread_id.clone());
        self.input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
        let req = Request::PrepareRunFix {
            thread_id: thread_id.clone(),
            id,
        };
        self.request_in(req, window, cx, move |app, reply, window, cx| {
            app.fixing = None;
            match reply {
                Some(Ok(Response::CheckFix { text, files })) => {
                    app.add_typed(&MessageTo::Thread(thread_id), &text, &files, window, cx);
                }
                Some(Err(e)) => window.push_notification(Notification::error(e), cx),
                other => app.on_reply(other, cx),
            }
            cx.notify();
        });
    }

    // ---- settings ----

    /// Ask what the unfolded project's files offer, once for each state of its actions.
    pub(crate) fn sync_offered(&mut self, cx: &mut Context<Self>) {
        let open = self.open_project.clone();
        let Some(p) = open.and_then(|id| self.project(&id)) else {
            return;
        };
        let key = (p.id.clone(), p.actions.clone());
        let main = p.main_thread().cloned();
        let live = self.env_of_project(&p.id).connected();
        let old = &self.prefs.offered.asked;
        if !live || old.as_ref() == Some(&key) {
            return;
        }
        if old.as_ref().is_none_or(|(id, _)| *id != key.0) {
            self.prefs.offered.files.clear();
        }
        self.prefs.offered.asked = Some(key.clone());
        if let Some(main) = main {
            self.look_at_brought(&main, cx);
        }
        let project_id = key.0.clone();
        self.request(
            Request::SuggestActions { project_id },
            cx,
            move |app, reply, cx| {
                // Nothing to say about files that cannot be read.
                if let Some(Ok(Response::ActionSuggestions(files))) = reply
                    && app.prefs.offered.asked.as_ref() == Some(&key)
                {
                    app.prefs.offered.files = files;
                    cx.notify();
                }
            },
        );
    }

    fn set_actions(&self, id: ProjectId, actions: Vec<ProjectAction>, cx: &mut Context<Self>) {
        let project_id = id;
        self.fire(
            Request::SetProjectActions {
                project_id,
                actions,
            },
            cx,
        );
    }

    /// Change the action called `name`, if it is still there.
    fn change_actions(
        &self,
        id: &ProjectId,
        name: &str,
        change: impl FnOnce(&mut Vec<ProjectAction>, usize),
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.project(id) else { return };
        let mut actions = p.actions.clone();
        if let Some(ix) = actions.iter().position(|a| a.name == name) {
            change(&mut actions, ix);
            self.set_actions(id.clone(), actions, cx);
        }
    }

    /// The dialog for a new action, or for the one called `old`.
    pub(crate) fn edit_action(
        &mut self,
        id: ProjectId,
        old: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.project(&id) else { return };
        let was = old
            .as_ref()
            .and_then(|o| p.actions.iter().find(|a| a.name == *o));
        let new_worktree = was.is_some_and(|a| a.new_worktree);
        let (name, run) = was.map_or_else(Default::default, |a| (a.name.clone(), a.run.clone()));
        let mut field = |value: String, hint: &'static str, cx: &mut Context<Self>| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(value)
                    .placeholder(hint)
            })
        };
        let name = field(name, "Name", cx);
        let run = field(run, "Command", cx);
        let first = name.clone();
        let app = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, id, old) = (app.clone(), id.clone(), old.clone());
            let (name, run) = (name.clone(), run.clone());
            let new = old.is_none();
            alert
                .title(if new { "New action" } else { "Edit action" })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(Input::new(&name))
                        .child(Input::new(&run).font_family(theme::mono())),
                )
                .confirm()
                .ok_text(if new { "Add" } else { "Save" })
                .cancel_text("Cancel")
                .on_ok(move |_, window, cx| {
                    let action = ProjectAction {
                        name: name.read(cx).value().trim().to_owned(),
                        run: run.read(cx).value().trim().to_owned(),
                        new_worktree,
                    };
                    let kept = app.update(cx, |app, cx| {
                        app.keep_action(&id, old.as_deref(), action, cx)
                    });
                    if let Err(why) = kept {
                        window.push_notification(Notification::error(why), cx);
                        return false;
                    }
                    true
                })
        });
        first.update(cx, |i, cx| i.focus(window, cx));
    }

    /// Save an action from its dialog, in the place of the one called `old`.
    fn keep_action(
        &self,
        id: &ProjectId,
        old: Option<&str>,
        action: ProjectAction,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let p = self.project(id).ok_or("The project is gone")?;
        let mut actions = p.actions.clone();
        let at = old.and_then(|o| actions.iter().position(|a| a.name == o));
        if action.name.is_empty() || action.run.is_empty() {
            return Err("An action needs a name and a command".into());
        }
        if action.name.chars().count() > MAX_ACTION_NAME {
            return Err(format!("A name has at most {MAX_ACTION_NAME} characters"));
        }
        let mut others = actions.iter().enumerate().filter(|(ix, _)| Some(*ix) != at);
        if others.any(|(_, a)| same(&a.name, &action.name)) {
            return Err(format!("There is an action {} already", action.name));
        }
        match at {
            Some(ix) => actions[ix] = action,
            None if actions.len() >= MAX_ACTIONS => {
                return Err(format!("A project has at most {MAX_ACTIONS} actions"));
            }
            None => actions.push(action),
        }
        self.set_actions(id.clone(), actions, cx);
        Ok(())
    }

    /// The project's actions, and what its files offer.
    pub(crate) fn action_settings(
        &self,
        pal: &Palette,
        p: &Project,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = p.actions.len();
        let git = self.has_git(&p.id);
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
        let mut rows: Vec<AnyElement> = (p.actions.iter().enumerate())
            .map(|(ix, a)| {
                line()
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(26.))
                            .rounded(px(6.))
                            .bg(pal.accent)
                            .child(glyph(picture(&a.name), theme::glyph::MD, pal.foreground)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(110.))
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(a.name.clone()),
                    )
                    .child(
                        mono(a.run.clone(), theme::text::SM)
                            .id(("action-run", ix))
                            .tooltip(crate::panel::tip(a.run.clone()))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(pal.muted_fg),
                    )
                    .when(a.new_worktree, |d| {
                        d.child(
                            div()
                                .id(("action-everywhere", ix))
                                .tooltip(crate::panel::tip(BY_AGENTS.concat()))
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap(px(5.))
                                .px(px(8.))
                                .py(px(2.))
                                .rounded_full()
                                .bg(pal.primary.opacity(0.15))
                                .text_size(px(theme::text::SM))
                                .text_color(pal.primary)
                                .child(glyph("git-branch-plus", theme::glyph::SM, pal.primary))
                                .child("every new worktree"),
                        )
                    })
                    .child(self.action_menu(&p.id, ix, a, count, git, cx))
                    .into_any_element()
            })
            .collect();
        let id = p.id.clone();
        let add = Button::new("action-add")
            .icon(icon("plus"))
            .label("Add")
            .ghost()
            .small()
            .disabled(count >= MAX_ACTIONS)
            .on_click(cx.listener(move |app, _, window, cx| {
                app.edit_action(id.clone(), None, window, cx);
            }));
        let its = self.prefs.offered.asked.as_ref();
        let its = its.is_some_and(|(id, _)| *id == p.id);
        let files = self.prefs.offered.files.iter().filter(|_| its);
        let offers = files.map(|f| {
            let chips = f.actions.iter().map(|a| {
                let (id, action) = (p.id.clone(), a.clone());
                Button::new(SharedString::from(format!("offer-{}-{}", f.file, a.name)))
                    .icon(icon("plus"))
                    .label(a.name.clone())
                    .outline()
                    .xsmall()
                    .tooltip(a.run.clone())
                    .on_click(cx.listener(move |app, _, window, cx| {
                        if let Err(why) = app.keep_action(&id, None, action.clone(), cx) {
                            window.push_notification(Notification::error(why), cx);
                        }
                    }))
            });
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(theme::text::SM))
                        .text_color(pal.muted_fg)
                        .child(format!("Found in {}", f.file)),
                )
                .children(chips)
        });
        rows.push(
            line()
                .py(px(8.))
                .items_start()
                .child(add.flex_none())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(6.))
                        .children(offers),
                )
                .into_any_element(),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(16.))
            .py(px(8.))
            .child(
                div()
                    .text_size(px(theme::text::MD))
                    .font_weight(FontWeight::MEDIUM)
                    .child("Actions"),
            )
            .child(
                div()
                    .text_size(px(theme::text::SM))
                    .text_color(pal.muted_fg)
                    .child("Commands behind a button in the terminal. They run in the thread's own folder"),
            )
            .child(card(pal, rows))
            .into_any_element()
    }

    fn action_menu(
        &self,
        id: &ProjectId,
        ix: usize,
        a: &ProjectAction,
        count: usize,
        git: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let app = cx.entity();
        let (id, name, marked) = (id.clone(), a.name.clone(), a.new_worktree);
        Button::new(("action-menu", ix))
            .icon(icon("ellipsis"))
            .ghost()
            .xsmall()
            .dropdown_menu(move |menu, _, _| {
                let item = |label: &'static str,
                            glyph: &str,
                            act: fn(
                    &mut Self,
                    &ProjectId,
                    &str,
                    &mut Window,
                    &mut Context<Self>,
                )| {
                    let (app, id, name) = (app.clone(), id.clone(), name.clone());
                    PopupMenuItem::new(label)
                        .icon(icon(glyph))
                        .on_click(move |_, window, cx| {
                            app.update(cx, |app, cx| act(app, &id, &name, window, cx))
                        })
                };
                menu.item(item(
                    "Edit\u{2026}",
                    "pencil",
                    |app, id, name, window, cx| {
                        app.edit_action(id.clone(), Some(name.to_owned()), window, cx)
                    },
                ))
                .when(ix > 0, |m| {
                    m.item(item("Move up", "arrow-up", |app, id, name, _, cx| {
                        app.change_actions(id, name, |a, ix| a.swap(ix, ix.max(1) - 1), cx)
                    }))
                })
                .when(ix + 1 < count, |m| {
                    m.item(item("Move down", "arrow-down", |app, id, name, _, cx| {
                        let down = |a: &mut Vec<ProjectAction>, ix: usize| {
                            let last = a.len() - 1;
                            a.swap(ix, last.min(ix + 1))
                        };
                        app.change_actions(id, name, down, cx)
                    }))
                })
                .when(git || marked, |m| {
                    let mark = item(
                        "Run in every new worktree",
                        "git-branch-plus",
                        |app, id, name, _, cx| {
                            let mark = |a: &mut Vec<ProjectAction>, ix: usize| {
                                a[ix].new_worktree = !a[ix].new_worktree
                            };
                            app.change_actions(id, name, mark, cx)
                        },
                    );
                    let m = m.separator().item(mark.checked(marked));
                    BY_AGENTS.iter().fold(m, |m, line| m.label(line.trim()))
                })
                .separator()
                .item(item("Remove", "trash", |app, id, name, _, cx| {
                    let remove = |a: &mut Vec<ProjectAction>, ix: usize| _ = a.remove(ix);
                    app.change_actions(id, name, remove, cx)
                }))
            })
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{ProjectAction, Request, Response, Role, Run, ThreadId};
    use gpui_kit::TestAppContext;

    use super::{names, picture};
    use crate::drawn;
    use crate::settings::PanelTab;
    use crate::timeline::{Item, Row};

    fn run(id: u64, name: &str, ended: Option<(i64, i32)>) -> Run {
        Run {
            id,
            command: "cargo test".into(),
            started_at: 0,
            ended_at: ended.map(|(at, _)| at),
            code: ended.map(|(_, code)| code),
            last_line: String::new(),
            action: Some(name.into()),
            setup: false,
        }
    }

    #[core::prelude::v1::test]
    fn an_action_gets_a_fitting_picture() {
        assert_eq!(picture("Dev"), "monitor-play");
        assert_eq!(picture("Test:unit"), "flask-conical");
        assert_eq!(picture("Storybook"), "play");
    }

    #[core::prelude::v1::test]
    fn a_dialog_names_only_what_runs() {
        let (dev, test, old) = (
            run(1, "Dev", None),
            run(2, "Test", None),
            run(3, "Lint", Some((1, 0))),
        );
        assert_eq!(names(&[&dev, &old]).unwrap(), "Dev");
        assert_eq!(names(&[&dev, &test]).unwrap(), "Dev and Test");
        assert_eq!(names(&[&old]), None);
    }

    #[gpui_kit::test]
    fn a_press_starts_an_action_once_and_a_failure_gets_a_card(cx: &mut TestAppContext) {
        let (app, cx) = drawn::app(cx);
        let here = ThreadId("t1".into());
        let (cmds, asked) = async_channel::unbounded();
        app.update(cx, |app, _| {
            app.envs[0].cmds = cmds;
            let mut p = drawn::project("p", "t1");
            p.actions = vec![ProjectAction {
                name: "Test".into(),
                run: "cargo test".into(),
                new_worktree: false,
            }];
            app.projects = vec![p];
            app.threads = vec![drawn::working(1)];
            app.selected = Some(here.clone());
            app.tl.items = vec![Item::message(Role::User, "Hello".into(), 5)];
        });
        let presses = |cx: &mut gpui_kit::VisualTestContext| {
            app.update_in(cx, |app, window, cx| app.run_action("Test", window, cx));
            let mut n = 0;
            while let Ok(cmd) = asked.try_recv() {
                let answer = match &cmd.req {
                    Request::RunAction { name, .. } => {
                        assert_eq!(name, "Test");
                        n += 1;
                        Response::Runs(vec![run(7, "Test", None)])
                    }
                    _ => Response::Ok,
                };
                let _ = cmd.reply.try_send(Ok(answer));
            }
            cx.run_until_parked();
            n
        };
        assert_eq!(presses(cx), 1);
        app.read_with(cx, |app, _| {
            assert_eq!(app.term_at(), Some((here.clone(), 7)));
            assert!(app.failed_actions().is_empty());
        });
        // It runs: the next press only shows it.
        assert_eq!(presses(cx), 0);

        let mut ends = |at, code| {
            app.update(cx, |app, cx| {
                app.run_changed(here.clone(), run(7, "Test", Some((at, code))), cx);
                app.sync_timeline(false);
                app.tl_rows.iter().any(|r| r.row == Row::Failed(7))
            })
        };
        assert!(ends(9, 101));
        assert!(!ends(9, 0), "success adds nothing");
        assert!(!ends(4, 101), "the user has written since");
    }

    #[gpui_kit::test]
    fn a_late_answer_takes_no_keyboard(cx: &mut TestAppContext) {
        let mut b = crate::toolwin::tests::Bunshn::new(cx);
        let front = b.late(
            |app, window, cx| app.ask_about_run(1, window, cx),
            |req| {
                matches!(req, Request::PrepareRunFix { .. }).then(|| Response::CheckFix {
                    text: "It failed.".into(),
                    files: Vec::new(),
                })
            },
        );
        assert_eq!(front, Some(b.main), "the press shows the message box");
        b.act(|app, _, cx| assert_eq!(app.input.read(cx).value(), "It failed."));
    }

    #[gpui_kit::test]
    fn a_started_action_takes_no_keyboard_from_a_text_box(cx: &mut TestAppContext) {
        use gpui_kit::Focusable as _;
        let (app, asked, cx) = crate::goal::tests::app(cx);
        let mut id = 6;
        // A terminal is open or not, and where the user goes meanwhile: nowhere, to the message
        // box, or to that terminal.
        let cases = [false, true]
            .into_iter()
            .flat_map(|open| [0, 1, 2].map(|goes| (open, goes)))
            .filter(|(open, goes)| *open || *goes != 2);
        for ((open, goes), fails) in cases.flat_map(|c| [(c, false), (c, true)]) {
            let what = format!("open {open}, goes {goes}, fails {fails}");
            id += 1;
            app.update_in(cx, |app, window, cx| {
                app.runs.clear();
                app.term_front.clear();
                app.offers.run = None;
                if open {
                    app.runs
                        .insert(ThreadId("t1".into()), vec![run(1, "Dev", None)]);
                    app.show_terminal(1, cx);
                }
                if !open {
                    app.settings.places.close(PanelTab::Terminal);
                }
                app.input.update(cx, |i, cx| i.focus(window, cx));
                app.run_action("Test", window, cx);
            });
            cx.run_until_parked();
            app.update_in(cx, |app, window, cx| {
                assert!(!app.term_focus.is_focused(window), "waiting: {what}");
                match goes {
                    1 => app.input.update(cx, |i, cx| i.focus(window, cx)),
                    2 => window.focus(&app.term_focus, cx),
                    _ => {}
                }
            });
            while let Ok(cmd) = asked.try_recv() {
                if matches!(cmd.req, Request::RunAction { .. }) {
                    let runs = if fails {
                        Vec::new()
                    } else {
                        vec![run(id, "Test", None)]
                    };
                    cmd.reply.try_send(Ok(Response::Runs(runs))).unwrap();
                }
            }
            cx.run_until_parked();
            app.update_in(cx, |app, window, cx| {
                assert_eq!(app.in_sight(PanelTab::Terminal), open || !fails, "{what}");
                let writing = app.input.read(cx).focus_handle(cx).is_focused(window);
                assert_eq!(writing, goes == 1, "{what}");
                let typing = app.term_focus.is_focused(window);
                assert_eq!(typing, goes == 2 || goes == 0 && !fails, "{what}");
                assert_eq!(app.focus.is_focused(window), goes == 0 && fails, "{what}");
                // What the user types into keeps its place; the new one gets a dot.
                let front = app.term_at().map_or(0, |(_, run)| run);
                let new = !fails && goes != 2;
                assert_eq!(front, if new { id } else { u64::from(open) }, "{what}");
                assert_eq!(
                    app.offers.run,
                    (!fails && goes == 2).then_some(id),
                    "{what}"
                );
            });
        }
    }
}
