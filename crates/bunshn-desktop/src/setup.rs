//! A new worktree being made ready: its card in the chat, under the first message that waits for
//! it, and what each new worktree gets in Settings > Projects. The server does the work
//! (`setup.rs` there).

use std::collections::HashSet;

use bunshn_client::words::{fmt_secs, shorten_cmd};
use bunshn_protocol::{
    MAX_COPY_PATTERNS, Project, ProjectId, ProjectSetup, QueuedPrompt, Request, Role, SetupState,
    SetupStep, SetupWork, StepState, ThreadId,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputState},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::cards::{glyph, mono};
use crate::prefs::{card, row};
use crate::sidebar::{icon, spinner};
use crate::theme::{self, Palette, palette};
use crate::timeline::{At, Item, Row, TlRow, now_ms};
use crate::trust::Then;

/// "Copied .env, .env.local and 3 more".
fn copied(files: &[String], count: u32) -> String {
    let more = count as usize - files.len().min(count as usize);
    let names = match (files, more) {
        ([], _) => return format!("Copied {count} files"),
        (files, 1..) => return format!("Copied {} and {more} more", files.join(", ")),
        ([one], 0) => one.clone(),
        ([rest @ .., last], 0) => format!("{} and {last}", rest.join(", ")),
    };
    format!("Copied {names}")
}

fn locked_step(s: &SetupStep) -> bool {
    s.state == StepState::Locked
}

/// The command of a step that waits for the user's trust.
fn locked(s: &SetupStep) -> Option<&str> {
    match &s.work {
        SetupWork::Shared { run, .. } if locked_step(s) => Some(run),
        _ => None,
    }
}

/// `rows` with the card of `s`: under the message that `waits`, else under the first one. At the
/// end, if the thread was `moved` into the worktree in the middle of its conversation.
fn with_setup(mut rows: Vec<TlRow>, waits: bool, moved: bool) -> Vec<TlRow> {
    let new = |row| TlRow { row, muted: false };
    let first = rows.iter().position(|r| matches!(r.row, Row::User(..)));
    match first.filter(|_| !moved) {
        // Its first message is further up than what is loaded.
        Some(_) if rows.iter().any(|r| r.row == Row::LoadEarlier) => {}
        Some(ix) => rows.insert(ix + 1, new(Row::Setup)),
        None => {
            if waits {
                rows.push(new(Row::Waiting));
            }
            rows.push(new(Row::Setup));
        }
    }
    rows
}

impl BunshnApp {
    pub(crate) fn put_setups(&mut self, of: &HashSet<ThreadId>, new: Vec<SetupState>) {
        self.setups.retain(|id, _| !of.contains(id));
        let new = new.into_iter().map(|s| (s.thread_id.clone(), s));
        self.setups.extend(new);
    }

    pub(crate) fn setup_changed(&mut self, id: ThreadId, setup: Option<SetupState>) {
        match setup {
            Some(s) => drop(self.setups.insert(id, s)),
            None => drop(self.setups.remove(&id)),
        }
    }

    /// The setup of the thread on screen.
    pub(crate) fn setup_here(&self) -> Option<&SetupState> {
        let id = self.selected.as_ref().filter(|_| self.draft.is_none())?;
        self.setups.get(id)
    }

    /// The first message of the thread on screen, while it waits for the worktree.
    pub(crate) fn first_waiting(&self) -> Option<&QueuedPrompt> {
        let s = self.setup_here().filter(|s| s.waits)?;
        self.queued.get(&s.thread_id)?.first()
    }

    /// The chat's rows with the card of the setup.
    pub(crate) fn setup_rows(&self, rows: Vec<TlRow>) -> Vec<TlRow> {
        match self.setup_here() {
            // Nothing had to be copied, and that was all.
            Some(s) if s.ok() && self.setup_steps(s).next().is_none() => rows,
            Some(s) => {
                let last = self.tl.items.iter().rev().find_map(|i| match i {
                    Item::Msg {
                        role: Role::User,
                        at,
                        ..
                    } => Some(*at),
                    _ => None,
                });
                let moved = last.is_some_and(|at| at < s.started_at);
                with_setup(rows, self.first_waiting().is_some(), moved)
            }
            None => rows,
        }
    }

    /// The steps that did or will do something.
    fn setup_steps<'a>(&self, s: &'a SetupState) -> impl Iterator<Item = &'a SetupStep> {
        s.steps.iter().filter(|s| {
            let nothing = matches!(s.work, SetupWork::Copy { count: 0, .. });
            !(nothing && s.state == StepState::Done)
        })
    }

    /// In place of the age on the thread's row: its message waits for the worktree, or for the
    /// user to say what now.
    pub(crate) fn setup_mark(&self, id: &ThreadId, pal: &Palette) -> Option<AnyElement> {
        let s = self.setups.get(id).filter(|s| s.waits)?;
        Some(match s.ended_at {
            None => spinner(pal, theme::glyph::SM),
            Some(_) => div()
                .size(px(7.))
                .rounded_full()
                .bg(pal.warning_fg)
                .into_any_element(),
        })
    }

    pub(crate) fn render_waiting(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(p) = self.first_waiting() else {
            return div().into_any_element();
        };
        let nowhere = At {
            ix: usize::MAX,
            key: u64::MAX,
        };
        self.render_steered_msg(nowhere, &p.text, now_ms(), cx)
    }

    pub(crate) fn render_setup(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(s) = self.setup_here() else {
            return div().into_any_element();
        };
        let pal = palette(cx);
        let ok = s.ok();
        let locked: Vec<&str> = s.steps.iter().filter_map(locked).collect();
        // Nothing went wrong: only the user has not trusted the repository's commands.
        let asks = s.ended_at.is_some()
            && !locked.is_empty()
            && !s
                .steps
                .iter()
                .any(|s| matches!(s.state, StepState::Failed(_)));
        let failed = s.ended_at.is_some() && !ok && !asks;
        let took = (s.ended_at.unwrap_or_else(now_ms) - s.started_at).max(0) / 1000;
        let mark = |name, colour| glyph(name, theme::glyph::MD, colour).flex_none();
        let ready = s.ended_at.is_some() && (ok || asks && !s.waits);
        let (lead, title) = match (ready, failed) {
            _ if asks && s.waits => (
                mark("lock", pal.warning_fg).into_any_element(),
                "The worktree is not ready",
            ),
            (true, _) => (
                mark("circle-check", pal.success_fg).into_any_element(),
                "Worktree ready",
            ),
            (_, true) => (
                mark("circle-x", pal.error_fg).into_any_element(),
                "The worktree is not ready",
            ),
            _ => (
                spinner(&pal, theme::glyph::MD),
                "Getting the worktree ready",
            ),
        };
        let small = |d: Div| d.text_size(px(theme::text::SM)).text_color(pal.muted_fg);
        let head = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(lead)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .when(took > 0, |d| d.child(small(div()).child(fmt_secs(took))));
        let frame = div()
            .debug_selector(|| "setup-card".into())
            .flex()
            .flex_col()
            .gap(px(10.))
            .px(px(14.))
            .py(px(if ok { 8. } else { 14. }))
            .rounded(px(10.))
            .border_1()
            .border_color(pal.border)
            .font_family(theme::sans())
            .text_size(px(theme::text::MD))
            .child(head);
        if ok {
            return frame.into_any_element();
        }
        // They wait for one answer, so they are one line.
        let asked = match (&locked[..], s.waits) {
            ([], _) => None,
            ([_], true) => Some("1 command from the repository".to_owned()),
            (all, true) => Some(format!("{} commands from the repository", all.len())),
            (all, false) => Some(format!("Not run: {}", all.join(", "))),
        };
        let asked = asked.map(|text| {
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(mark("lock", pal.warning_fg))
                .child(small(div()).min_w_0().truncate().child(text))
        });
        let mut before: Vec<Div> = Vec::new();
        let mut after: Vec<Div> = Vec::new();
        let first = s.steps.iter().position(locked_step);
        let shown = self.setup_steps(s).filter(|s| !locked_step(s));
        for step in shown {
            let ix = s.steps.iter().position(|x| std::ptr::eq(x, step));
            let lead = match &step.state {
                StepState::Waits => mark("circle", pal.muted_fg).into_any_element(),
                StepState::Runs => spinner(&pal, theme::glyph::MD),
                StepState::Done => mark("circle-check", pal.success_fg).into_any_element(),
                StepState::Failed(_) => mark("circle-x", pal.error_fg).into_any_element(),
                StepState::Locked => mark("lock", pal.warning_fg).into_any_element(),
            };
            let what = match (&step.work, &step.state) {
                (SetupWork::Copy { files, count }, StepState::Done) => {
                    small(div()).child(copied(files, *count))
                }
                (SetupWork::Copy { .. }, _) => small(div()).child("Copy files"),
                (SetupWork::Action { run, .. } | SetupWork::Shared { run, .. }, _) => {
                    div().child(mono(shorten_cmd(run, &self.thread_root()), theme::text::SM))
                }
            };
            let command = match &step.work {
                SetupWork::Action { run, .. } | SetupWork::Shared { run, .. } => Some(run.clone()),
                SetupWork::Copy { .. } => None,
            };
            let run = step.run.and_then(|id| self.run_here(id));
            let says = match &step.state {
                StepState::Failed(why) => {
                    Some(small(div()).text_color(pal.error_fg).child(why.clone()))
                }
                StepState::Runs => run
                    .filter(|r| !r.last_line.is_empty())
                    .map(|r| small(div()).child(r.last_line.clone())),
                _ => None,
            };
            let line = div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(lead)
                .child(
                    what.min_w_0()
                        .max_w(relative(0.6))
                        .truncate()
                        .id(("setup-step", ix.unwrap_or(0)))
                        .when_some(command, |d, run| d.tooltip(crate::panel::tip(run))),
                )
                .children(says.map(|d| d.flex_1().min_w_0().truncate()));
            match ix < first || first.is_none() {
                true => before.push(line),
                false => after.push(line),
            }
        }
        let steps = before.into_iter().chain(asked).chain(after);
        let live = self.connected();
        let id = s.thread_id.clone();
        let send = |retry: bool| {
            let thread_id = id.clone();
            cx.listener(move |app: &mut Self, _: &ClickEvent, _, cx| {
                let thread_id = thread_id.clone();
                let req = match retry {
                    true => Request::RetrySetup { thread_id },
                    false => Request::SkipSetup { thread_id },
                };
                app.fire(req, cx)
            })
        };
        let review = asks.then(|| {
            let id = s.thread_id.clone();
            Button::new("setup-review")
                .primary()
                .small()
                .label("Review")
                .disabled(!live)
                .on_click(cx.listener(move |app, _, window, cx| {
                    app.ask_trust(id.clone(), Then::Setup, window, cx)
                }))
        });
        let again = failed.then(|| {
            Button::new("setup-again")
                .primary()
                .small()
                .label("Run again")
                .disabled(!live)
                .on_click(send(true))
        });
        let skip = s.waits.then(|| {
            Button::new("setup-skip")
                .small()
                .label("Start anyway")
                .tooltip("Sends your message now, and stops copying files")
                .disabled(!live)
                .on_click(send(false))
        });
        let run = s.steps.iter().rev().filter_map(|s| s.run);
        let run = run.into_iter().find(|id| self.run_here(*id).is_some());
        let output = run.map(|id| {
            Button::new("setup-output")
                .ghost()
                .small()
                .label("Show output")
                .on_click(cx.listener(move |app, _, window, cx| app.pick_terminal(id, window, cx)))
        });
        let buttons: Vec<Button> = again
            .into_iter()
            .chain(review)
            .chain(skip)
            .chain(output)
            .collect();
        frame
            .child(
                div()
                    .pl(px(26.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .children(steps)
                    .when(!buttons.is_empty(), |d| {
                        d.child(div().flex().gap(px(8.)).pt(px(2.)).children(buttons))
                    }),
            )
            .into_any_element()
    }

    // ---- settings ----

    /// Whether the project is a git repository, as far as its threads tell.
    pub(crate) fn has_git(&self, id: &ProjectId) -> bool {
        let mut threads = self.threads.iter();
        threads.any(|t| t.project_id == *id && t.branch.is_some())
    }

    fn set_copy(&self, project_id: ProjectId, copy: Vec<String>, cx: &mut Context<Self>) {
        let setup = ProjectSetup { copy };
        self.fire(Request::SetProjectSetup { project_id, setup }, cx);
    }

    /// The files each new worktree gets. Nothing without git.
    pub(crate) fn copy_settings(
        &self,
        pal: &Palette,
        p: &Project,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.has_git(&p.id) {
            return None;
        }
        let live = self.env_of_project(&p.id).connected();
        let chips = p.setup.copy.iter().enumerate().map(|(ix, name)| {
            let (id, copy, gone) = (p.id.clone(), p.setup.copy.clone(), name.clone());
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .pl(px(8.))
                .pr(px(2.))
                .py(px(1.))
                .rounded(px(6.))
                .border_1()
                .border_color(pal.border)
                .bg(pal.accent)
                .child(mono(name.clone(), theme::text::SM))
                .child(
                    Button::new(("copy-x", ix))
                        .icon(icon("x"))
                        .ghost()
                        .xsmall()
                        .disabled(!live)
                        .on_click(cx.listener(move |app, _, _, cx| {
                            let mut copy = copy.clone();
                            copy.retain(|c| *c != gone);
                            app.set_copy(id.clone(), copy, cx);
                        })),
                )
        });
        let id = p.id.clone();
        let add = Button::new("copy-add")
            .icon(icon("plus"))
            .ghost()
            .xsmall()
            .tooltip("Add a file, folder or pattern")
            .disabled(!live || p.setup.copy.len() >= MAX_COPY_PATTERNS)
            .on_click(cx.listener(move |app, _, window, cx| {
                app.ask_copy(id.clone(), window, cx);
            }));
        let list = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .items_center()
            .max_w(px(420.))
            .gap(px(6.))
            .children(chips)
            .child(add);
        let line = row(
            pal,
            "Copy into new worktrees",
            Some("Files that Git ignores. A .worktreeinclude in the repository counts instead"),
            list,
        );
        Some(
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
                        .child("Git"),
                )
                .child(card(pal, vec![line]))
                .into_any_element(),
        )
    }

    fn ask_copy(&mut self, id: ProjectId, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(".env*"));
        let first = name.clone();
        let app = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, id, name) = (app.clone(), id.clone(), name.clone());
            alert
                .title("Copy into new worktrees")
                .child(Input::new(&name).font_family(theme::mono()))
                .confirm()
                .ok_text("Add")
                .cancel_text("Cancel")
                .on_ok(move |_, _, cx| {
                    let new = name.read(cx).value().trim().to_owned();
                    app.update(cx, |app, cx| {
                        let had = app.project(&id).map(|p| p.setup.copy.clone());
                        if let Some(mut copy) = had
                            && !new.is_empty()
                            && !copy.contains(&new)
                        {
                            copy.push(new.clone());
                            app.set_copy(id.clone(), copy, cx);
                        }
                    });
                    !new.is_empty()
                })
        });
        first.update(cx, |i, cx| i.focus(window, cx));
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{
        QueuedPrompt, Request, Response, SetupState, SetupStep, SetupWork, StepState, ThreadId,
        ThreadStatus,
    };
    use gpui_kit::TestAppContext;

    use super::{copied, with_setup};
    use crate::drawn;
    use crate::timeline::{At, Row, TlRow};

    /// After a move the conversation is long, and its first message far up or not loaded.
    #[core::prelude::v1::test]
    fn the_setup_of_a_moved_thread_stands_at_the_end() {
        let rows = |first: Row| {
            let rows = [first, Row::User(At { ix: 0, key: 0 }, 0)];
            rows.map(|row| TlRow { row, muted: false }).to_vec()
        };
        let place = |first, moved| {
            let rows = with_setup(rows(first), true, moved);
            rows.iter().position(|r| r.row == Row::Setup)
        };
        assert_eq!(place(Row::LoadEarlier, false), None);
        assert_eq!(place(Row::LoadEarlier, true), Some(3));
        assert_eq!(place(Row::Error, true), Some(3));
    }

    #[core::prelude::v1::test]
    fn copied_files_are_named_as_far_as_there_is_room() {
        let list = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(copied(&list(&[".env"]), 1), "Copied .env");
        assert_eq!(copied(&list(&["a", "b", "c"]), 3), "Copied a, b and c");
        assert_eq!(
            copied(&list(&["a", "b", "c"]), 9),
            "Copied a, b, c and 6 more"
        );
    }

    #[gpui_kit::test]
    fn the_first_message_waits_in_sight_and_goes_only_once_told(cx: &mut TestAppContext) {
        let (app, cx) = drawn::app(cx);
        let here = ThreadId("t1".into());
        let (cmds, asked) = async_channel::unbounded();
        let state = |state: StepState, ended: Option<i64>, waits| SetupState {
            thread_id: ThreadId("t1".into()),
            steps: vec![SetupStep {
                work: SetupWork::Action {
                    name: "Install".into(),
                    run: "npm ci".into(),
                },
                state,
                run: None,
            }],
            started_at: 0,
            ended_at: ended,
            waits,
        };
        app.update(cx, |app, _| {
            app.envs[0].cmds = cmds;
            app.projects = vec![drawn::project("p", "t1")];
            app.threads = vec![drawn::working(1)].into();
            app.threads[0].status = ThreadStatus::Idle;
            app.selected = Some(here.clone());
            app.queued.insert(
                here.clone(),
                vec![QueuedPrompt {
                    thread_id: here.clone(),
                    id: 1,
                    text: "Hello".into(),
                    user: true,
                }],
            );
        });
        let mut rows = |s: SetupState| {
            app.update(cx, |app, cx| {
                app.setup_changed(here.clone(), Some(s));
                app.sync_timeline(false);
                cx.notify();
                app.tl_rows.iter().map(|r| r.row).collect::<Vec<_>>()
            })
        };
        assert_eq!(
            rows(state(StepState::Runs, None, true)),
            [Row::Waiting, Row::Setup]
        );
        // Told to go, the message is the agent's and no longer shown from the queue.
        assert_eq!(rows(state(StepState::Runs, None, false)), [Row::Setup]);
        let failed = StepState::Failed("exit code 1".into());
        assert_eq!(
            rows(state(failed, Some(9), true)),
            [Row::Waiting, Row::Setup]
        );
        cx.run_until_parked();
        assert!(cx.debug_bounds("setup-card").is_some());
        let mut sent = 0;
        while let Ok(cmd) = asked.try_recv() {
            sent += matches!(
                cmd.req,
                Request::SkipSetup { .. } | Request::RetrySetup { .. }
            ) as u32;
            let _ = cmd.reply.try_send(Ok(Response::Ok));
        }
        assert_eq!(sent, 0, "nothing goes by itself");
    }
}
