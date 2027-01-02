//! Trouble where it belongs: a failed turn says why at the end of its work, with the button that
//! helps, and an agent that is signed out is said above the message box, which keeps the message.
//! What else fails is said in one line there too, not in a window over the work.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use bunshn_client::words::{error_text, plain_error, signs_out};
use bunshn_protocol::{
    ChildOf, FailedTurn, MessageTo, Provider, Request, Thread, ThreadId, ThreadStatus,
};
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
use crate::{BunshnApp, clock, providers};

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
    /// What failed, the oldest first, until it was read in its own thread or is put away.
    pub lines: Vec<Fault>,
}

/// One thing that failed.
pub(crate) struct Fault {
    text: SharedString,
    /// The box or thread it is about.
    about: Option<MessageTo>,
    /// Since when it is on show in its own thread.
    since: Option<Instant>,
}

/// Time to read a line.
const READ: Duration = Duration::from_secs(1);

impl Faults {
    fn add(&mut self, about: Option<MessageTo>, text: SharedString) {
        let same = |f: &Fault| f.text == text && f.about == about;
        if !self.lines.iter().any(same) {
            self.lines.push(Fault {
                text,
                about,
                since: None,
            });
        }
    }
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

/// What was open as the user asked for something, while its reply is dealt with.
#[derive(Default)]
struct AskedIn(Option<MessageTo>);

impl Global for AskedIn {}

/// From now on what fails is about `from`, until this is called with `None`.
pub(crate) fn asked_in(from: Option<MessageTo>, cx: &mut App) {
    cx.set_global(AskedIn(from));
}

pub(crate) fn asked_from(cx: &App) -> Option<MessageTo> {
    cx.try_global::<AskedIn>()?.0.clone()
}

/// Say that something failed: above the message box, or in a notification where that line is not
/// on show, as in the settings' window or behind a dialog.
pub(crate) fn failed(text: impl Into<SharedString>, window: &mut Window, cx: &mut App) {
    let (text, from) = (text.into(), asked_from(cx));
    // The app may be the caller.
    window.defer(cx, move |window, cx| {
        let mains = cx.try_global::<Mains>();
        let app = mains.and_then(|m| m.0.get(&window.window_handle().window_id())?.upgrade());
        match app.filter(|a| a.read(cx).faults.on_show && !window.has_active_dialog(cx)) {
            Some(app) => app.update(cx, |app, cx| {
                let about = app.unsent.to.clone();
                let open = app.selected.clone().map(MessageTo::Thread);
                app.faults.add(from.or(open).or(about), text);
                cx.notify();
            }),
            None => window.push_notification(Notification::error(text), cx),
        }
    });
}

impl BunshnApp {
    /// Say what failed in the box or thread `about`, whatever is open. It waits above the message
    /// box, and a notification says it where that is not on show. `None`: what is lost for good,
    /// so only the user puts it away.
    pub(crate) fn failed_in(
        &mut self,
        about: Option<MessageTo>,
        text: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = text.into();
        if !self.faults.on_show || window.has_active_dialog(cx) {
            let said = match about.as_ref().and_then(|to| self.box_name(to)) {
                Some(name) => format!("{name}: {text}").into(),
                None => text.clone(),
            };
            window.push_notification(Notification::error(said), cx);
        }
        self.faults.add(about, text);
        cx.notify();
    }

    /// Where a message box writes to, in words; `None` when that is gone.
    fn box_name(&self, to: &MessageTo) -> Option<String> {
        let title = |id: &ThreadId| {
            let t = self.threads.iter().find(|t| t.id == *id);
            t.map(|t| t.title.clone())
        };
        Some(match to {
            MessageTo::Thread(id) | MessageTo::Answer(id, _) => title(id)?,
            MessageTo::Child(of) => {
                let what = match of {
                    ChildOf::Spawn(_) => "New sub-thread",
                    ChildOf::Fork(..) => "New fork",
                    ChildOf::Side(_) => "New side chat",
                };
                format!("{what} of {}", title(to.thread()?)?)
            }
            MessageTo::New(id) => format!("New thread in {}", self.project(id)?.name),
        })
    }

    /// The box `to` is the one below the line.
    fn is_open(&self, to: &MessageTo) -> bool {
        match to {
            MessageTo::Thread(id) | MessageTo::Answer(id, _) => self.selected.as_ref() == Some(id),
            _ => self.unsent.to.as_ref() == Some(to),
        }
    }

    /// The user reads it in its own thread: as the chat, or in a panel beside it.
    fn fault_here(&self, f: &Fault, cx: &App) -> bool {
        let beside = |to: &MessageTo| match to {
            MessageTo::Thread(id) => self.kid_beside(id, cx),
            _ => false,
        };
        (f.about.as_ref()).is_some_and(|to| self.is_open(to) || beside(to))
    }

    /// The line on show: of the open thread, else the oldest.
    fn fault_shown(&self, cx: &App) -> Option<usize> {
        let own = self
            .faults
            .lines
            .iter()
            .position(|f| self.fault_here(f, cx));
        own.or((!self.faults.lines.is_empty()).then_some(0))
    }

    /// On every frame: the user can read the line from now on.
    pub(crate) fn fault_seen(&mut self, window: &Window, cx: &App) {
        let seen = self.chat_seen() && window.is_window_active();
        let shown = self.fault_shown(cx).filter(|_| seen);
        let shown = shown.filter(|ix| self.fault_here(&self.faults.lines[*ix], cx));
        for (ix, f) in self.faults.lines.iter_mut().enumerate() {
            if shown == Some(ix) {
                f.since.get_or_insert_with(clock::now);
            } else {
                // A glance does not count, and does not add up with the next one.
                f.since
                    .take_if(|at| clock::now().duration_since(*at) < READ);
            }
        }
    }

    /// The user goes on, to another thread or with a message: what they have read goes.
    pub(crate) fn fault_leave(&mut self, cx: &App) {
        let read = |f: &Fault| {
            f.since
                .is_some_and(|at| clock::now().duration_since(at) >= READ)
        };
        let keep = |f: &Fault| !(read(f) && self.fault_here(f, cx));
        let keep: Vec<bool> = self.faults.lines.iter().map(keep).collect();
        let mut keep = keep.into_iter();
        self.faults.lines.retain(|_| keep.next() == Some(true));
    }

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
                .debug_selector(|| format!("failed-{}", id.0))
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

    /// Above the message box: what failed, one at a time.
    pub(crate) fn render_failed(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ix = self.fault_shown(cx)?;
        let f = &self.faults.lines[ix];
        let other = f.about.as_ref().filter(|to| !self.is_open(to));
        let name = other.and_then(|to| self.box_name(to));
        let open = name.is_some().then(|| other.cloned()).flatten().map(|to| {
            Button::new("failed-open")
                .debug_selector(|| "failed-open".into())
                .label("Open")
                .ghost()
                .xsmall()
                .on_click(cx.listener(move |app, _, window, cx| app.open_box(&to, window, cx)))
        });
        let said: SharedString = match &name {
            Some(name) => format!("{name}: {}", f.text).into(),
            None => f.text.clone(),
        };
        // Nothing else has what the user wrote.
        let copy = f.about.is_none().then(|| {
            let text = f.text.to_string();
            Button::new("failed-copy")
                .icon(icon("copy"))
                .ghost()
                .xsmall()
                .tooltip("Copy")
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                })
        });
        let more = self.faults.lines.len() - 1;
        let (about, words) = (f.about.clone(), f.text.clone());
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
                .child(
                    div()
                        .debug_selector({
                            let said = said.clone();
                            move || format!("says: {said}")
                        })
                        .flex_1()
                        .min_w_0()
                        .line_clamp(3)
                        .child(said),
                )
                .children((more > 0).then(|| {
                    div()
                        .flex_none()
                        .text_size(px(text::SM))
                        .text_color(pal.muted_fg)
                        .child(format!("{more} more"))
                }))
                .children(open)
                .children(copy)
                .child(
                    Button::new("failed-close")
                        .debug_selector(|| "failed-close".into())
                        .icon(icon("x"))
                        .ghost()
                        .xsmall()
                        .tooltip("Put away")
                        .on_click(cx.listener(move |app, _, _, cx| {
                            let its = |f: &Fault| f.about == about && f.text == words;
                            app.faults.lines.retain(|f| !its(f));
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    /// Its agent has nothing to do, and its server hears of more.
    pub(crate) fn takes_more(&self, t: &Thread) -> bool {
        t.status == ThreadStatus::Idle && self.env_of_project(&t.project_id).connected()
    }

    /// At the end of the work of a turn of `thread` that failed with `error`. `seat`: where its
    /// chat is.
    pub(crate) fn render_error_card(
        &self,
        thread: &Thread,
        seat: &Seat,
        error: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The line above the box says it, and has the way out.
        if self.signed_out(seat).is_some() && signs_out(error) {
            return div().into_any_element();
        }
        let (pal, id) = (palette(cx), thread.id.clone());
        let open = self.faults.details.as_ref() == Some(&id);
        let ready = self.takes_more(thread) && !self.faults.trying.contains(&id);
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
            app.threads = vec![drawn::working(1)].into();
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
            app.threads = vec![drawn::working(1)].into();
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
            app.threads = vec![drawn::working(1)].into();
            app.selected = Some(ThreadId("t1".into()));
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| super::failed("Could not merge", window, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("failed-line").is_some());
        app.update(cx, |app, cx| {
            assert_eq!(app.faults.lines[0].text.as_ref(), "Could not merge");
            app.faults.lines.clear();
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("failed-line").is_none());
    }

    /// The main window with the threads t1 (open) and t2, and t3 below t2.
    fn three(cx: &mut TestAppContext) -> (Entity<BunshnApp>, &mut VisualTestContext) {
        let (app, cx) = drawn::main_window(cx);
        cx.update(|window, _| window.activate_window());
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, drawn::project("p", "main"));
            app.threads = (1..4).map(drawn::working).collect::<Vec<_>>().into();
            app.threads[2].parent_id = Some(ThreadId("t2".into()));
            app.select(ThreadId("t1".into()), window, cx);
        });
        cx.run_until_parked();
        (app, cx)
    }

    fn go(app: &Entity<BunshnApp>, id: &str, cx: &mut VisualTestContext) {
        app.update_in(cx, |app, window, cx| {
            app.select(ThreadId(id.into()), window, cx)
        });
        cx.run_until_parked();
    }

    fn say(text: &'static str, cx: &mut VisualTestContext) {
        cx.update(|window, cx| super::failed(text, window, cx));
        cx.run_until_parked();
    }

    fn says(text: &str, cx: &mut VisualTestContext) -> bool {
        cx.debug_bounds(format!("says: {text}").leak()).is_some()
    }

    fn put_away(cx: &mut VisualTestContext) {
        let at = cx.debug_bounds("failed-close").expect("a line").center();
        cx.simulate_click(at, Default::default());
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn what_fails_second_waits_behind_the_first(cx: &mut TestAppContext) {
        let (_app, cx) = three(cx);
        say("Could not merge", cx);
        say("Could not archive", cx);
        say("Could not archive", cx);
        assert!(says("Could not merge", cx));
        put_away(cx);
        assert!(says("Could not archive", cx));
        put_away(cx);
        assert!(cx.debug_bounds("failed-line").is_none(), "said once");
    }

    /// The user is gone before they can have read it.
    #[gpui_kit::test]
    fn what_failed_goes_with_the_user_until_they_have_seen_it(cx: &mut TestAppContext) {
        let (app, cx) = three(cx);
        say("Could not merge", cx);
        go(&app, "t2", cx);
        assert!(says("Thread 1: Could not merge", cx));
        // There it is not seen in its own thread, however long it stands.
        crate::clock::pass(super::READ + std::time::Duration::from_millis(20));
        go(&app, "t1", cx);
        assert!(says("Could not merge", cx));
        crate::clock::pass(super::READ + std::time::Duration::from_millis(20));
        go(&app, "t2", cx);
        assert!(cx.debug_bounds("failed-line").is_none());
    }

    /// The reply comes when another thread is open.
    #[gpui_kit::test]
    fn what_fails_late_is_about_the_thread_it_was_asked_in(cx: &mut TestAppContext) {
        let (app, cx) = three(cx);
        let (cmds, asked) = async_channel::unbounded();
        app.update_in(cx, |app, window, cx| {
            app.envs[0].cmds = cmds;
            app.envs[0].status = crate::net::Status::Connected;
            app.archive(ThreadId("t3".into()), true, cx);
            let pin = Request::PinThread {
                thread_id: ThreadId("t3".into()),
                pinned: true,
            };
            app.request_in(pin, window, cx, |_, _, window, cx| {
                super::failed("Not pinned", window, cx)
            });
        });
        go(&app, "t2", cx);
        while asked.try_recv().is_ok() {}
        cx.run_until_parked();
        app.read_with(cx, |app, _| {
            let t1 = Some(MessageTo::Thread(ThreadId("t1".into())));
            let about = |f: &super::Fault| (f.about.clone(), f.text.to_string());
            let mut all: Vec<_> = app.faults.lines.iter().map(about).collect();
            all.sort_by_key(|(_, text)| text.clone());
            all.retain(|(_, text)| text.contains("may not have") || text == "Not pinned");
            let lost = "Connection lost, this may not have been done".to_owned();
            assert_eq!(all, [(t1.clone(), lost), (t1, "Not pinned".to_owned())]);
        });
    }

    /// Two glances are not one look.
    #[gpui_kit::test]
    fn a_line_seen_for_a_moment_stays(cx: &mut TestAppContext) {
        let (app, cx) = three(cx);
        say("Could not merge", cx);
        go(&app, "t2", cx);
        crate::clock::pass(super::READ + std::time::Duration::from_millis(20));
        go(&app, "t1", cx);
        go(&app, "t2", cx);
        assert!(says("Thread 1: Could not merge", cx));
    }

    #[gpui_kit::test]
    fn sending_leaves_what_was_not_seen(cx: &mut TestAppContext) {
        let (app, cx) = three(cx);
        say("This may not have been done", cx);
        let send = |cx: &mut VisualTestContext| {
            app.update_in(cx, |app, window, cx| {
                app.input
                    .update(cx, |i, cx| i.set_value("go on", window, cx));
                app.send(window, cx);
            });
            cx.run_until_parked();
            says("This may not have been done", cx)
        };
        assert!(send(cx));
        crate::clock::pass(super::READ + std::time::Duration::from_millis(20));
        assert!(!send(cx));
    }

    #[gpui_kit::test]
    fn a_line_about_another_thread_leads_there(cx: &mut TestAppContext) {
        let (app, cx) = three(cx);
        app.update_in(cx, |app, window, cx| {
            let to = MessageTo::Thread(ThreadId("t2".into()));
            app.failed_in(Some(to), "Message not sent: full", window, cx)
        });
        cx.run_until_parked();
        assert!(says("Thread 2: Message not sent: full", cx));
        let at = cx.debug_bounds("failed-open").expect("a button").center();
        cx.simulate_click(at, Default::default());
        cx.run_until_parked();
        let open = app.read_with(cx, |app, _| app.selected.clone());
        assert_eq!(open, Some(ThreadId("t2".into())));
        assert!(says("Message not sent: full", cx));
    }

    /// What the user typed in another thread, or in one below it, and what came back there.
    #[gpui_kit::test]
    fn a_thread_with_unsent_text_has_a_mark_in_the_list(cx: &mut TestAppContext) {
        let (app, cx) = three(cx);
        let mark = |id: &str, cx: &mut VisualTestContext| {
            app.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            cx.debug_bounds(format!("unsent-{id}").leak()).is_some()
        };
        for to in ["t2", "t3"] {
            let to = MessageTo::Thread(ThreadId(to.into()));
            assert!(!mark("t2", cx));
            let text = |text: &str| bunshn_protocol::Unsent {
                text: text.into(),
                ..bunshn_protocol::Unsent::nothing(to.clone())
            };
            app.update_in(cx, |app, window, cx| {
                app.put_back(text("later"), window, cx)
            });
            assert!(mark("t2", cx), "{to:?}");
            assert!(!mark("t1", cx));
            app.update(cx, |app, _| app.unsent.texts.insert(to.clone(), text("")));
        }
        // The open thread shows its box.
        app.update_in(cx, |app, window, cx| {
            app.input
                .update(cx, |i, cx| i.set_value("here", window, cx))
        });
        assert!(!mark("t1", cx));
    }

    /// A failed sub-thread is seen on the row of its main thread, unless something waits there.
    #[gpui_kit::test]
    fn a_main_threads_row_says_what_failed_below_it(cx: &mut TestAppContext) {
        let (app, cx) = three(cx);
        let mark = |cx: &mut VisualTestContext| {
            app.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            cx.debug_bounds("failed-t3").is_some()
        };
        assert!(!mark(cx));
        app.update(cx, |app, _| {
            app.faults.failed.insert(ThreadId("t3".into()));
        });
        assert!(mark(cx), "also while the main thread works");
        app.update(cx, |app, _| {
            app.threads[1].status = bunshn_protocol::ThreadStatus::NeedsYou
        });
        assert!(!mark(cx));
        app.update(cx, |app, _| {
            app.threads[1].status = bunshn_protocol::ThreadStatus::Idle;
            app.threads[2].settled_at = Some(1);
        });
        assert!(!mark(cx), "put away");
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
