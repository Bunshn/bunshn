//! The message box, one for the open chat and one per sub-thread beside it: which one a function
//! acts for ([`Seat`]), what each keeps of its own ([`MsgBox`]), and what it writes to.

use bunshn_client::choices::{mode_name, mode_named};
use bunshn_protocol::{MessageTo, PermissionMode, Provider, Thread, ThreadId, ThreadStatus};
use gpui_kit::component::{
    WindowExt as _,
    input::{InputEvent, TextareaState},
    notification::Notification,
    select::{SearchableVec, SelectEvent},
};
use gpui_kit::*;

use crate::complete::{Complete, Found};
use crate::composer::CView;
use crate::dictate::Dictation;
use crate::timeline::{Item, TimelineState};
use crate::windows::KeepWindow as _;
use crate::{BunshnApp, Choice, choice, opts};

/// Which message box: the open chat's, or a sub-thread's in the side panel.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub(crate) enum Seat {
    #[default]
    Main,
    Panel(ThreadId),
}

/// What a box keeps of its own. What is typed, attached and queued is kept by [`MessageTo`].
pub(crate) struct MsgBox {
    pub input: Entity<TextareaState>,
    /// The `/`, `@` or `$` word being completed.
    pub complete: Option<Complete>,
    pub complete_scroll: ScrollHandle,
    pub found: Option<Found>,
    /// The prompt Up brought back, and its text then.
    pub recalled: Option<(u64, String)>,
    /// What the empty box says.
    pub placeholder: String,
    pub mode_sel: Entity<Choice>,
    /// The harness and mode `mode_sel` shows, for a panel's box.
    pub shown_mode: Option<(Provider, PermissionMode)>,
}

impl MsgBox {
    pub(crate) fn new(
        seat: Seat,
        says: &str,
        typed: String,
        window: &mut Window,
        cx: &mut Context<BunshnApp>,
    ) -> Self {
        let says = says.to_owned();
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .placeholder(says.clone())
                .submit_on_enter(true)
                .default_value(typed)
        });
        let of = seat.clone();
        cx.subscribe_at(
            &input,
            window,
            move |app, _, ev: &InputEvent, window, cx| app.box_event(&of, ev, window, cx),
        )
        .detach();
        let mode_sel = choice(
            opts(bunshn_client::choices::MODES.map(|(l, _)| l)),
            window,
            cx,
        );
        cx.subscribe_at(
            &mode_sel,
            window,
            move |app, _, ev: &SelectEvent<_>, _, cx| {
                if let SelectEvent::Confirm(Some(v)) = ev
                    && let Some(m) = app.cview_of(&seat).and_then(|c| mode_named(c.provider, v))
                {
                    app.set_options(&seat, None, Some(m), cx);
                }
            },
        )
        .detach();
        Self {
            input,
            complete: None,
            complete_scroll: ScrollHandle::new(),
            found: None,
            recalled: None,
            placeholder: says,
            mode_sel,
            shown_mode: None,
        }
    }
}

impl BunshnApp {
    fn box_event(
        &mut self,
        seat: &Seat,
        ev: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Asking can start a harness: only for a box that is used, never because a panel opened.
        if let InputEvent::Focus = ev
            && *seat != Seat::Main
        {
            self.ask_box_lists(seat, window, cx);
        }
        if let InputEvent::Change = ev {
            if *seat == Seat::Main {
                self.suggestion_typed_over(cx);
            }
            self.complete_typed(seat, cx);
            self.limits_look(cx);
        }
        let InputEvent::PressEnter {
            shift: false,
            secondary,
        } = ev
        else {
            return;
        };
        // Else it is meant for what is shown large.
        if self.viewer_over(window.window_handle()) {
            return;
        }
        match seat {
            Seat::Main if !*secondary => self.enter(window, cx),
            _ => self.send_from(seat, *secondary, window, cx),
        }
    }

    pub(crate) fn msg_box(&self, seat: &Seat) -> Option<&MsgBox> {
        match seat {
            Seat::Main => Some(&self.main_box),
            Seat::Panel(id) => self.kids.boxes.get(id),
        }
    }

    pub(crate) fn msg_box_mut(&mut self, seat: &Seat) -> Option<&mut MsgBox> {
        match seat {
            Seat::Main => Some(&mut self.main_box),
            Seat::Panel(id) => self.kids.boxes.get_mut(id),
        }
    }

    /// The box that writes to `to`, if it has one.
    pub(crate) fn seat_of(&self, to: &MessageTo) -> Option<Seat> {
        match to {
            _ if self.unsent.to.as_ref() == Some(to) => Some(Seat::Main),
            MessageTo::Thread(id) => {
                (self.kids.boxes.contains_key(id)).then(|| Seat::Panel(id.clone()))
            }
            _ => None,
        }
    }

    /// Who a box writes to.
    pub(crate) fn seat_to(&self, seat: &Seat) -> Option<MessageTo> {
        match seat {
            Seat::Main => self.unsent.to.clone(),
            Seat::Panel(id) => Some(MessageTo::Thread(id.clone())),
        }
    }

    /// The thread a box belongs to; none for a draft.
    pub(crate) fn seat_thread(&self, seat: &Seat) -> Option<&Thread> {
        match seat {
            Seat::Main => self.selected_thread().filter(|_| self.draft.is_none()),
            Seat::Panel(id) => self.threads.iter().find(|t| &t.id == id),
        }
    }

    /// The chat a box writes under.
    pub(crate) fn seat_tl(&self, seat: &Seat) -> Option<&TimelineState> {
        match seat {
            Seat::Main => Some(&self.tl),
            Seat::Panel(id) => self.kids.tl.get(id),
        }
    }

    /// What a box edits: of the main one a draft or the open thread.
    pub(crate) fn cview_of(&self, seat: &Seat) -> Option<CView> {
        if *seat == Seat::Main
            && let Some(d) = &self.draft
        {
            let started = !self.tl.items.is_empty();
            return Some(CView {
                draft: true,
                project_id: d.project_id.clone(),
                provider: d.provider,
                model: d.model.clone(),
                mode: d.mode,
                status: match started {
                    true => ThreadStatus::Working,
                    false => ThreadStatus::Idle,
                },
                started,
                worktree: false,
            });
        }
        let t = match seat {
            Seat::Main => self.selected_thread()?,
            Seat::Panel(_) => self.seat_thread(seat)?,
        };
        let said = |i: &Item| matches!(i, Item::Msg { role, .. } if *role != bunshn_protocol::Role::System);
        Some(CView {
            draft: false,
            project_id: t.project_id.clone(),
            provider: t.provider,
            model: t.model.clone(),
            mode: t.permission_mode,
            status: t.status,
            started: (self.seat_tl(seat)).is_some_and(|tl| tl.items.iter().any(said)),
            worktree: matches!(t.workspace, bunshn_protocol::Workspace::Worktree { .. }),
        })
    }

    /// The box that has the keyboard (its open model picker, text area, queued-message editor or
    /// comment), else the main one: what Stop, Pick model and Dictate act on.
    pub(crate) fn keyboard_seat(&self, window: &Window, cx: &App) -> Seat {
        if self.pick.open == Some(crate::modelpick::PickTarget::View) {
            return self.pick.seat.clone();
        }
        let panel = self.kids.panel.as_ref().filter(|id| {
            let to = MessageTo::Thread((*id).clone());
            let has = |i: &Entity<TextareaState>| i.focus_handle(cx).is_focused(window);
            self.kid_beside(id)
                && ((self.kids.boxes.get(*id)).is_some_and(|b| has(&b.input))
                    || (self.flow.editing.as_ref())
                        .is_some_and(|(p, i)| p.thread_id == **id && has(i))
                    || self.commenting_on(&to, window, cx))
        });
        panel.map_or(Seat::Main, |id| Seat::Panel(id.clone()))
    }

    /// Give the keyboard back to the box of `to`, after something in it closes.
    pub(crate) fn focus_box(&self, to: &MessageTo, window: &mut Window, cx: &mut Context<Self>) {
        let seat = match self.seat_of(to) {
            Some(Seat::Panel(id)) if self.kid_beside(&id) => Seat::Panel(id),
            _ => Seat::Main,
        };
        if let Some(b) = self.msg_box(&seat) {
            b.input.clone().update(cx, |i, cx| i.focus(window, cx));
        }
    }

    /// Ask for what a panel's box offers: its thread's models and agents, and its limit.
    pub(crate) fn ask_box_lists(
        &mut self,
        seat: &Seat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_models(seat, window, cx);
        self.sync_agents(seat, window, cx);
        if let Some(v) = self.cview_of(seat) {
            let env = self.env_of_project(&v.project_id).cfg.id.clone();
            self.ask_default(&env, v.provider, cx);
            if self.effort_now(seat).is_some() || self.extra_now(seat) {
                self.ask_list(&env, v.provider, cx);
            }
            self.limits_ask(&env, v.provider, false, true, cx);
        }
    }

    /// From a render: keep the box of the panel on show in step with its thread.
    pub(crate) fn sync_panel_box(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.kids.panel.as_ref().filter(|id| self.kid_beside(id));
        let Some(seat) = shown.map(|id| Seat::Panel(id.clone())) else {
            return;
        };
        self.sync_placeholder(&seat, window, cx);
        let (Some(v), Some(b)) = (self.cview_of(&seat), self.msg_box(&seat)) else {
            return;
        };
        if b.shown_mode == Some((v.provider, v.mode)) {
            return;
        }
        // Another harness has other models and agents.
        let again = b.shown_mode.is_some_and(|(p, _)| p != v.provider)
            && b.input.focus_handle(cx).is_focused(window);
        self.sync_box_mode(&seat, window, cx);
        if again {
            self.ask_box_lists(&seat, window, cx);
        }
    }

    /// The panel on show has the recorder: it asks to finish before the panel goes.
    pub(crate) fn panel_dictating(&self, window: &mut Window, cx: &mut App) -> bool {
        let shown = self.kids.panel.clone().map(Seat::Panel);
        let held = self.dictating() && shown.as_ref() == Some(&self.dictation.seat);
        if held {
            let note = Notification::info("Finish dictating to close this box");
            window.push_notification(note.id::<Dictation>(), cx);
        }
        held
    }

    /// Show the thread's mode in its box's picker.
    pub(crate) fn sync_box_mode(
        &mut self,
        seat: &Seat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(v) = self.cview_of(seat) else {
            return;
        };
        let Some(b) = self.msg_box_mut(seat) else {
            return;
        };
        b.shown_mode = Some((v.provider, v.mode));
        let mode = SharedString::from(mode_name(v.provider, v.mode));
        let modes = opts(bunshn_client::choices::MODES.map(|(_, m)| mode_name(v.provider, m)));
        b.mode_sel.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(modes), window, cx);
            s.set_selected_value(&mode, window, cx)
        });
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{
        CommandInfo, CommandKind, Effort, MessageTo, PermissionMode, ProjectId, Request, ThreadId,
    };
    use gpui_kit::{App, Entity, Task, TestAppContext, VisualTestContext};

    use super::Seat;
    use crate::dictate::Phase;
    use crate::drawn::{app, project, working};
    use crate::net::Cmd;
    use gpui_kit::Focusable as _;

    use crate::BunshnApp;

    fn kid() -> ThreadId {
        ThreadId("t2".into())
    }

    fn panel() -> Seat {
        Seat::Panel(kid())
    }

    /// The open chat "t1" with its sub-thread "t2" beside it, connected to a server that hears
    /// everything and answers nothing.
    fn beside(
        cx: &mut TestAppContext,
    ) -> (
        Entity<BunshnApp>,
        async_channel::Receiver<Cmd>,
        &mut VisualTestContext,
    ) {
        let (app, cx) = crate::drawn::main_window(cx);
        cx.update(|window, _| window.activate_window());
        let (cmds, asked) = async_channel::unbounded();
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.envs[0].cmds = cmds;
            app.envs[0].status = crate::net::Status::Connected;
            app.put_project(env, project("p", "t1"));
            let mut kid = working(2);
            kid.parent_id = Some(ThreadId("t1".into()));
            app.threads = vec![working(1), kid];
            app.select(ThreadId("t1".into()), window, cx);
            app.open_kid_panel(super::tests::kid(), window, cx);
        });
        draw(cx);
        (app, asked, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    fn sent(asked: &async_channel::Receiver<Cmd>) -> Vec<Request> {
        let all = std::iter::from_fn(|| asked.try_recv().ok());
        all.map(|c| {
            // Never answered, but not lost.
            std::mem::forget(c.reply);
            c.req
        })
        .collect()
    }

    fn text(app: &BunshnApp, seat: &Seat, cx: &App) -> String {
        app.msg_box(seat)
            .unwrap()
            .input
            .read(cx)
            .value()
            .to_string()
    }

    #[gpui_kit::test]
    fn a_box_reads_the_thread_it_belongs_to(cx: &mut TestAppContext) {
        let (app, cx) = app(cx);
        app.update(cx, |app, _| {
            let mut kid = working(2);
            kid.parent_id = Some(ThreadId("t1".into()));
            (kid.model, kid.permission_mode) = (Some("haiku".into()), PermissionMode::Plan);
            let mut main = working(1);
            main.model = Some("opus".into());
            app.threads = vec![main, kid];
            app.selected = Some(ThreadId("t1".into()));
            let of = |seat| {
                let v = app.cview_of(&seat).unwrap();
                (v.model.unwrap(), v.mode)
            };
            assert_eq!(of(Seat::Main), ("opus".into(), PermissionMode::Default));
            assert_eq!(of(panel()), ("haiku".into(), PermissionMode::Plan));
        });
    }

    #[gpui_kit::test]
    fn what_a_panel_does_names_its_own_thread(cx: &mut TestAppContext) {
        let (app, asked, cx) = beside(cx);
        sent(&asked);
        type Do = fn(&mut BunshnApp, &mut gpui_kit::Window, &mut gpui_kit::Context<BunshnApp>);
        let table: [(&str, Do); 5] = [
            ("model", |a, _, cx| {
                a.set_options(&panel(), Some(Some("haiku".into())), None, cx)
            }),
            ("mode", |a, _, cx| {
                a.set_options(&panel(), None, Some(PermissionMode::Plan), cx)
            }),
            ("effort", |a, _, cx| {
                a.set_effort(&panel(), Some(Effort::High), cx)
            }),
            ("stop", |a, _, cx| a.interrupt(&panel(), cx)),
            ("steer", |a, window, cx| {
                a.settings.steer_by_default = true;
                let input = a.msg_box(&panel()).unwrap().input.clone();
                input.update(cx, |i, cx| i.set_value("this way", window, cx));
                a.send_from(&panel(), false, window, cx);
            }),
        ];
        for (what, act) in table {
            app.update_in(cx, act);
            draw(cx);
            let of = sent(&asked).into_iter().find_map(|r| match r {
                Request::SetThreadOptions { thread_id, .. } if what == "model" => Some(thread_id),
                Request::SetThreadOptions { thread_id, .. } if what == "mode" => Some(thread_id),
                Request::SetThreadEffort { thread_id, .. } if what == "effort" => Some(thread_id),
                Request::Interrupt { thread_id } if what == "stop" => Some(thread_id),
                Request::SteerPrompt { thread_id, .. } if what == "steer" => Some(thread_id),
                _ => None,
            });
            assert_eq!(of, Some(kid()), "{what}");
        }
        app.update_in(cx, |app, window, cx| {
            let to = app.seat_to(&panel()).unwrap();
            let path = std::env::current_exe().unwrap();
            app.attach_paths(&to, &[path], window, cx);
            assert!(app.has_attached(&MessageTo::Thread(kid())), "attach");
            assert!(!app.has_attached(&MessageTo::Thread(ThreadId("t1".into()))));
        });
    }

    #[gpui_kit::test]
    fn completing_in_one_box_leaves_the_other_alone(cx: &mut TestAppContext) {
        let (app, asked, cx) = beside(cx);
        let command = |text: &str, kind| CommandInfo {
            name: text[1..].into(),
            text: text.into(),
            kind,
            description: None,
        };
        app.update(cx, |app, _| {
            let list = vec![
                command("/review", CommandKind::Command),
                command("$tidy", CommandKind::Skill),
            ];
            app.cmds.insert((ProjectId("p".into()), "claude"), list);
        });
        app.update_in(cx, |app, window, cx| {
            let input = app.msg_box(&panel()).unwrap().input.clone();
            input.update(cx, |i, cx| i.focus(window, cx));
        });
        draw(cx);
        for (typed, after) in [("/rev", "/review "), ("$ti", "$tidy ")] {
            app.update_in(cx, |app, window, cx| {
                app.input
                    .update(cx, |i, cx| i.set_value("main text", window, cx));
                let input = app.msg_box(&panel()).unwrap().input.clone();
                input.update(cx, |i, cx| i.set_value("", window, cx));
            });
            cx.simulate_input(typed);
            draw(cx);
            app.update(cx, |app, _| {
                assert!(app.msg_box(&panel()).unwrap().complete.is_some(), "{typed}");
                assert!(app.main_box.complete.is_none(), "{typed}");
            });
            cx.simulate_keystrokes("tab");
            draw(cx);
            app.update(cx, |app, cx| {
                assert_eq!(text(app, &panel(), cx), after);
                assert_eq!(text(app, &Seat::Main, cx), "main text");
            });
        }
        app.update_in(cx, |app, window, cx| {
            let input = app.msg_box(&panel()).unwrap().input.clone();
            input.update(cx, |i, cx| i.set_value("", window, cx));
        });
        sent(&asked);
        cx.simulate_input("@dr");
        draw(cx);
        let files = sent(&asked).into_iter().filter_map(|r| match r {
            Request::FindFiles { to, .. } => Some(to),
            _ => None,
        });
        assert_eq!(
            files.collect::<Vec<_>>().pop(),
            Some(MessageTo::Thread(kid()))
        );
        app.update(cx, |app, _| assert!(app.main_box.complete.is_none()));
    }

    #[gpui_kit::test]
    fn opening_a_panel_asks_no_harness_until_its_box_is_used(cx: &mut TestAppContext) {
        let (app, asked, cx) = beside(cx);
        let of_kid = |asked: &async_channel::Receiver<Cmd>| {
            let lists = sent(asked).into_iter().filter_map(|r| match r {
                Request::ListAgents { thread_id } if thread_id == kid() => Some("agents"),
                Request::ListModels { thread_id } if thread_id == kid() => Some("models"),
                _ => None,
            });
            let mut lists: Vec<_> = lists.collect();
            lists.sort();
            lists
        };
        assert_eq!(of_kid(&asked), [""; 0]);
        app.update_in(cx, |app, window, cx| {
            let input = app.msg_box(&panel()).unwrap().input.clone();
            input.update(cx, |i, cx| i.focus(window, cx));
            assert!(input.focus_handle(cx).is_focused(window));
        });
        draw(cx);
        assert_eq!(of_kid(&asked), ["agents", "models"]);
    }

    #[gpui_kit::test]
    fn dictation_begun_in_a_panel_ends_there(cx: &mut TestAppContext) {
        let (app, _asked, cx) = beside(cx);
        app.update_in(cx, |app, window, cx| {
            app.dictation.seat = panel();
            app.dictation.phase = Phase::Transcribing {
                _task: Task::ready(()),
            };
            // Closing its panel waits for the words; changing chats does not.
            app.close_panel_tab(crate::settings::PanelTab::Thread, window, cx);
            assert_eq!(app.kids.panel, Some(kid()));
            assert!(!app.dictating_main());
            app.insert_dictation("Hello", window, cx);
            assert_eq!(text(app, &panel(), cx), "Hello");
            assert_eq!(text(app, &Seat::Main, cx), "");
            app.dictation.phase = Phase::Idle;
            app.close_panel_tab(crate::settings::PanelTab::Thread, window, cx);
            assert_eq!(app.kids.panel, None);
        });
    }

    #[gpui_kit::test]
    fn a_panels_recording_follows_its_thread_and_keys(cx: &mut TestAppContext) {
        let (app, _asked, cx) = beside(cx);
        app.update_in(cx, |app, window, cx| {
            // With its picker open the panel is still the box the shortcuts act on.
            app.pick.seat = panel();
            app.pick.open = Some(crate::modelpick::PickTarget::View);
            assert_eq!(app.keyboard_seat(window, cx), panel());
            app.pick.open = None;
            app.dictation.seat = panel();
            app.dictation.phase = Phase::Transcribing {
                _task: Task::ready(()),
            };
            app.select(super::tests::kid(), window, cx);
            app.insert_dictation("Hello", window, cx);
            assert_eq!(text(app, &Seat::Main, cx), "Hello");
            app.dictation.phase = Phase::Idle;
        });
    }
}
