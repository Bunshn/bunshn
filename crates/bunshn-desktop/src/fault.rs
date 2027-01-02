//! Trouble where it belongs: a failed turn says why at the end of its work, with the button that
//! helps, and an agent that is signed out is said above the message box, which keeps the message.
//! What else fails is said in one line there too, not in a window over the work.

use std::collections::{HashMap, HashSet};

use bunshn_client::words::{error_text, plain_error, signs_out};
use bunshn_protocol::{FailedTurn, MessageTo, Provider, Request, Thread, ThreadId};
use gpui_kit::component::{
    Disableable as _, Sizable as _, Size, WindowExt as _,
    button::{Button, ButtonVariants as _},
    notification::Notification,
};
use gpui_kit::*;

use crate::lines::Ready;
use crate::msgbox::Seat;
use crate::sidebar::icon;
use crate::theme::{Palette, glyph, palette, text};
use crate::{BunshnApp, providers};

#[derive(Default)]
pub(crate) struct Faults {
    /// The thread whose error card shows what the harness said.
    details: Option<ThreadId>,
    /// The threads whose last turn failed, as far as this app has heard.
    pub failed: HashSet<ThreadId>,
    /// "Try again" was pressed, and its turn is not over.
    pub trying: HashSet<ThreadId>,
    /// The main message box is drawn, with the line above it.
    pub on_show: bool,
    /// The last thing that failed, until it is put away.
    pub line: Option<SharedString>,
}

/// The app of each main window, for what fails where only the window is at hand.
#[derive(Default)]
struct Mains(HashMap<WindowId, WeakEntity<BunshnApp>>);

impl Global for Mains {}

pub(crate) fn watch(window: &Window, cx: &mut Context<BunshnApp>) {
    let app = cx.weak_entity();
    let id = window.window_handle().window_id();
    cx.default_global::<Mains>().0.insert(id, app);
}

/// Say that something failed: above the message box, or in a notification where that line is not
/// on show, as in the settings' window or behind a dialog.
pub(crate) fn failed(text: impl Into<SharedString>, window: &mut Window, cx: &mut App) {
    let text = text.into();
    // The app may be the caller.
    window.defer(cx, move |window, cx| {
        let mains = cx.try_global::<Mains>();
        let app = mains.and_then(|m| m.0.get(&window.window_handle().window_id())?.upgrade());
        match app.filter(|a| a.read(cx).faults.on_show && !window.has_active_dialog(cx)) {
            Some(app) => app.update(cx, |app, cx| {
                app.faults.line = Some(text);
                cx.notify();
            }),
            None => window.push_notification(Notification::error(text), cx),
        }
    });
}

impl BunshnApp {
    /// The agent of `to`, when it is known that nobody is signed in to it.
    pub(crate) fn signed_out_of(&self, to: &MessageTo) -> Option<(crate::env::EnvId, Provider)> {
        let (project, provider) = match to {
            MessageTo::Thread(id) => {
                let t = self.threads.iter().find(|t| &t.id == id)?;
                (&t.project_id, t.provider)
            }
            _ => {
                let d = self.draft.as_ref().filter(|d| &d.to() == to)?;
                (&d.project_id, d.provider)
            }
        };
        let env = self.env_of_project(project);
        (crate::lines::ready(env, provider) == Ready::SignIn)
            .then(|| (env.cfg.id.clone(), provider))
    }

    /// Of the message box of `seat`.
    fn signed_out(&self, seat: &Seat) -> Option<Provider> {
        let to = match seat {
            Seat::Main => self.unsent.to.clone()?,
            Seat::Panel(id) => MessageTo::Thread(id.clone()),
        };
        Some(self.signed_out_of(&to)?.1)
    }

    /// The open thread was read anew: the card of a failure that this app heard of comes back.
    pub(crate) fn fault_restore(&mut self) {
        if self.tl.turn_error.is_some() || self.loading {
            return;
        }
        let failed = self.turns.last().filter(|t| t.ok == Some(false));
        let known = failed.and_then(|t| self.turn_errors.get(&t.turn_id));
        self.tl.turn_error = known.cloned();
    }

    /// The server of `env` says on a new connection which of its threads failed last: all of
    /// them, so its other marks are out of date.
    pub(crate) fn faults_told(
        &mut self,
        env: &crate::env::EnvId,
        failed: Vec<FailedTurn>,
        cx: &mut Context<Self>,
    ) {
        let here = |t: &&Thread| self.env_of_project(&t.project_id).cfg.id == *env;
        let here: Vec<ThreadId> = (self.threads.iter().filter(here))
            .map(|t| t.id.clone())
            .collect();
        self.faults.failed.retain(|id| !here.contains(id));
        for f in failed {
            self.turn_errors.insert(f.turn_id, f.error.clone());
            self.fault_heard(&f.thread_id, &f.error, cx);
        }
        self.fault_restore();
        cx.notify();
    }

    /// In place of the age on the thread's row.
    pub(crate) fn fail_mark(&self, id: &ThreadId, pal: &Palette) -> Option<AnyElement> {
        self.faults.failed.contains(id).then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(px(text::XS))
                .text_color(pal.error_fg)
                .child(icon("triangle-alert").with_size(Size::Size(px(glyph::SM))))
                .child("failed")
                .into_any_element()
        })
    }

    /// A turn failed with `error`: one of a signed-out agent has its account looked at again.
    pub(crate) fn fault_heard(&mut self, thread: &ThreadId, error: &str, cx: &mut Context<Self>) {
        if error == "interrupted" {
            return;
        }
        self.faults.failed.insert(thread.clone());
        if !signs_out(error) {
            return;
        }
        let Some(t) = self.threads.iter().find(|t| &t.id == thread) else {
            return;
        };
        let env = self.env_of_project(&t.project_id).cfg.id.clone();
        self.limits_ask(&env, t.provider, true, true, cx);
    }

    /// Above the message box of `seat`.
    pub(crate) fn render_signed_out(
        &self,
        seat: &Seat,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let p = self.signed_out(seat)?;
        let of = seat.clone();
        let pal = palette(cx);
        let other = Button::new("use-another")
            .debug_selector(|| "use-another".into())
            .label("Use another agent")
            .small()
            .on_click(cx.listener(move |app, _, window, cx| {
                app.open_model_pick_of(of.clone(), window, cx);
            }));
        let sign_in = Button::new("signed-out-sign-in")
            .debug_selector(|| "signed-out-sign-in".into())
            .label("Sign in")
            .small()
            .primary()
            .on_click(cx.listener(move |app, _, _, cx| app.sign_in(p, cx)));
        Some(
            div()
                .debug_selector(|| "signed-out".into())
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .mb(px(6.))
                .px_3()
                .py(px(6.))
                .rounded(px(10.))
                .border_1()
                .border_color(pal.border)
                .bg(pal.card)
                .text_size(px(text::MD))
                .child(
                    icon("triangle-alert")
                        .with_size(Size::Size(px(glyph::MD)))
                        .text_color(pal.warning_fg),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(format!("{} is signed out.", providers::label(p))),
                )
                .child(other)
                .child(sign_in)
                .into_any_element(),
        )
    }

    /// Above the message box: what failed last.
    pub(crate) fn render_failed(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let said = self.faults.line.clone()?;
        let pal = palette(cx);
        Some(
            div()
                .debug_selector(|| "failed-line".into())
                .flex()
                .items_center()
                .gap(px(8.))
                .mb(px(6.))
                .pl_3()
                .pr_1()
                .py(px(4.))
                .rounded(px(10.))
                .border_1()
                .border_color(pal.border)
                .bg(pal.card)
                .text_size(px(text::MD))
                .child(
                    icon("triangle-alert")
                        .with_size(Size::Size(px(glyph::MD)))
                        .text_color(pal.error_fg),
                )
                .child(div().flex_1().min_w_0().line_clamp(3).child(said))
                .child(
                    Button::new("failed-close")
                        .debug_selector(|| "failed-close".into())
                        .icon(icon("x"))
                        .ghost()
                        .xsmall()
                        .tooltip("Put away")
                        .on_click(cx.listener(|app, _, _, cx| {
                            app.faults.line = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    /// At the end of the work of a turn that failed with `error`.
    pub(crate) fn render_error_card(&self, error: &str, cx: &mut Context<Self>) -> AnyElement {
        // The line above the box says it, and has the way out.
        if self.signed_out(&Seat::Main).is_some() && signs_out(error) {
            return div().into_any_element();
        }
        let pal = palette(cx);
        let Some(id) = self.selected.clone() else {
            return div().into_any_element();
        };
        let open = self.faults.details.as_ref() == Some(&id);
        let ready = self.idle() && self.connected() && !self.faults.trying.contains(&id);
        let details = {
            let id = id.clone();
            Button::new("error-details")
                .debug_selector(|| "error-details".into())
                .label(if open { "Hide details" } else { "Details" })
                .small()
                .ghost()
                .on_click(cx.listener(move |app, _, _, cx| {
                    let d = &mut app.faults.details;
                    *d = (d.as_ref() != Some(&id)).then(|| id.clone());
                    cx.notify();
                }))
        };
        let again = Button::new("try-again")
            .debug_selector(|| "try-again".into())
            .label("Try again")
            .small()
            .disabled(!ready)
            .on_click(cx.listener(move |app, _, _, cx| app.try_again(id.clone(), cx)));
        div()
            .debug_selector(|| "error-card".into())
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(12.))
            .rounded(px(10.))
            .border_1()
            .border_color(pal.border)
            .bg(pal.card)
            .text_size(px(text::MD))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        icon("triangle-alert")
                            .with_size(Size::Size(px(glyph::MD)))
                            .text_color(pal.error_fg),
                    )
                    .child(div().flex_1().min_w(px(200.)).child(plain_error(error)))
                    .child(details)
                    .child(again),
            )
            .children(open.then(|| {
                div()
                    .debug_selector(|| "error-said".into())
                    .text_color(pal.muted_fg)
                    .child(error_text(error))
            }))
            .into_any_element()
    }

    /// Goes on in Bunshn's words, so the user's message is not sent a second time.
    fn try_again(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        if self.faults.trying.contains(&id) {
            return;
        }
        let req = Request::GoOn {
            thread_id: id.clone(),
            provider: None,
        };
        let Some(rx) = self.dispatch(req) else {
            return;
        };
        self.faults.trying.insert(id.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let reply = rx.recv().await.ok();
            this.update(cx, |app, cx| {
                // Its turn takes the card away.
                if !matches!(reply, Some(Ok(_))) {
                    app.faults.trying.remove(&id);
                    app.on_reply(reply, cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{
        AccountLimits, EphemeralEvent, Event, FailedTurn, LimitState, MessageTo, Provider, Request,
        ThreadId, ThreadStatus, TurnId, TurnInfo,
    };
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use crate::{BunshnApp, drawn, net::NetEvent, net::Status};

    type Sent = async_channel::Receiver<crate::net::Cmd>;

    /// Thread "t1", whose turn failed with `error`.
    fn failed<'a>(
        error: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<BunshnApp>, &'a mut VisualTestContext, Sent) {
        let (app, cx) = drawn::app(cx);
        let (cmds, sent) = async_channel::unbounded();
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.envs[0].cmds = cmds;
            app.envs[0].status = Status::Connected;
            app.put_project(env.clone(), drawn::project("p", "t1"));
            app.threads = vec![drawn::working(1)];
            app.threads[0].status = ThreadStatus::Idle;
            app.selected = Some(ThreadId("t1".into()));
            app.write_to(MessageTo::Thread(ThreadId("t1".into())), window, cx);
            let thread_id = ThreadId("t1".into());
            let turn_id = TurnId("u".into());
            let begun = Event::TurnStarted {
                thread_id: thread_id.clone(),
                turn_id: turn_id.clone(),
            };
            let ended = Event::TurnCompleted {
                thread_id,
                turn_id,
                ok: false,
                error: Some(error.into()),
                usage: None,
            };
            app.apply(env.clone(), NetEvent::Event(begun), window, cx);
            app.apply(env, NetEvent::Event(ended), window, cx);
            cx.notify();
        });
        cx.run_until_parked();
        (app, cx, sent)
    }

    fn goes(sent: &Sent) -> Vec<Request> {
        let mut all = Vec::new();
        while let Ok(cmd) = sent.try_recv() {
            if matches!(cmd.req, Request::GoOn { .. } | Request::SendMessage { .. }) {
                all.push(cmd.req);
            }
            std::mem::forget(cmd.reply);
        }
        all
    }

    #[gpui_kit::test]
    fn a_failed_turn_is_tried_again_once_and_not_by_a_second_message(cx: &mut TestAppContext) {
        let (app, cx, sent) = failed("API Error: overloaded", cx);
        assert!(cx.debug_bounds("error-card").is_some());
        assert!(cx.debug_bounds("error-said").is_none());
        app.update(cx, |app, cx| {
            let id = ThreadId("t1".into());
            app.try_again(id.clone(), cx);
            app.try_again(id, cx);
        });
        let want = Request::GoOn {
            thread_id: ThreadId("t1".into()),
            provider: None,
        };
        assert_eq!(goes(&sent), [want]);
    }

    /// As after a restart of the app: no event of the failure was heard, only what the server
    /// says on a new connection.
    #[gpui_kit::test]
    fn a_new_connection_shows_the_mark_and_the_card_of_a_failed_turn(cx: &mut TestAppContext) {
        let (app, cx) = drawn::app(cx);
        let (cmds, sent) = async_channel::unbounded();
        let id = ThreadId("t1".into());
        let tell = |failed: Vec<FailedTurn>, cx: &mut VisualTestContext| {
            app.update_in(cx, |app, window, cx| {
                let env = app.envs[0].cfg.id.clone();
                let told = EphemeralEvent::FailedTurns(failed);
                app.apply(env, NetEvent::Ephemeral(told), window, cx);
                cx.notify();
            });
            cx.run_until_parked();
        };
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.envs[0].cmds = cmds;
            app.envs[0].status = Status::Connected;
            app.put_project(env, drawn::project("p", "t1"));
            app.threads = vec![drawn::working(1)];
            app.threads[0].status = ThreadStatus::Idle;
            app.selected = Some(id.clone());
            app.write_to(MessageTo::Thread(id.clone()), window, cx);
            app.turns = vec![TurnInfo {
                turn_id: TurnId("u".into()),
                thread_id: id.clone(),
                started_at: 1,
                finished_at: Some(2),
                ok: Some(false),
                has_checkpoint: false,
                reverted: false,
                files_changed: 0,
                additions: 0,
                deletions: 0,
                usage: None,
            }];
        });
        let failed = FailedTurn {
            thread_id: id.clone(),
            turn_id: TurnId("u".into()),
            error: "API Error: overloaded".into(),
        };
        tell(vec![failed], cx);
        assert!(app.update(cx, |app, _| app.faults.failed.contains(&id)));
        assert!(cx.debug_bounds("error-card").is_some());
        app.update(cx, |app, cx| {
            app.try_again(id.clone(), cx);
            app.try_again(id.clone(), cx);
        });
        assert_eq!(goes(&sent).len(), 1);
        // The server has none any more: the mark is out of date.
        tell(Vec::new(), cx);
        assert!(app.update(cx, |app, _| app.faults.failed.is_empty()));
    }

    #[gpui_kit::test]
    fn what_fails_is_said_in_a_line_above_the_box_until_put_away(cx: &mut TestAppContext) {
        let (app, cx) = drawn::main_window(cx);
        app.update(cx, |app, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, drawn::project("p", "t1"));
            app.threads = vec![drawn::working(1)];
            app.selected = Some(ThreadId("t1".into()));
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| super::failed("Could not merge", window, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("failed-line").is_some());
        app.update(cx, |app, cx| {
            assert_eq!(app.faults.line.as_deref(), Some("Could not merge"));
            app.faults.line = None;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("failed-line").is_none());
    }

    #[gpui_kit::test]
    fn a_signed_out_agent_is_said_above_the_box_which_keeps_the_message(cx: &mut TestAppContext) {
        let (app, cx, sent) = failed("Not logged in \u{b7} Please run /login", cx);
        assert!(cx.debug_bounds("signed-out").is_none(), "not known yet");
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            let limits = AccountLimits {
                provider: Provider::ClaudeCode,
                plan: None,
                state: LimitState::Unknown("Claude Code is not signed in.".into()),
                read_at: 1,
                now: 1,
                account: None,
            };
            app.limits_got(&env, limits, cx);
            app.input
                .update(cx, |i, cx| i.set_value("Now the docs", window, cx));
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("signed-out").is_some());
        assert!(cx.debug_bounds("error-card").is_none(), "said once");
        app.update_in(cx, |app, window, cx| app.send(window, cx));
        cx.run_until_parked();
        assert!(goes(&sent).is_empty());
        app.update(cx, |app, cx| {
            assert_eq!(app.input.read(cx).value(), "Now the docs");
        });
    }
}
