//! The message box, one for the open chat and one per sub-thread beside it: which one a function
//! acts for ([`Seat`]), what each keeps of its own ([`MsgBox`]), and what it writes to.

use bunshn_client::choices::{mode_name, mode_named};
use bunshn_protocol::{MessageTo, PermissionMode, Provider, Thread, ThreadId, ThreadStatus};
use gpui_kit::component::{
    input::{InputEvent, TextareaState},
    select::{SearchableVec, SelectEvent},
};
use gpui_kit::*;

use crate::complete::{Complete, Found};
use crate::composer::CView;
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

    /// The box whose text area has the keyboard, else the main one: what Stop, Pick model and
    /// Dictate act on.
    pub(crate) fn keyboard_seat(&self, window: &Window, cx: &App) -> Seat {
        let panel = self.kids.panel.as_ref().filter(|id| {
            self.kid_beside(id)
                && (self.kids.boxes.get(*id))
                    .is_some_and(|b| b.input.focus_handle(cx).is_focused(window))
        });
        panel.map_or(Seat::Main, |id| Seat::Panel(id.clone()))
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
    use bunshn_protocol::{PermissionMode, ThreadId};
    use gpui_kit::TestAppContext;

    use super::Seat;
    use crate::drawn::{app, working};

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
            let panel = Seat::Panel(ThreadId("t2".into()));
            assert_eq!(of(panel), ("haiku".into(), PermissionMode::Plan));
        });
    }
}
