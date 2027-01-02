//! Enter in a dialog. gpui-kit takes it for the main button wherever the focus ring is.

use std::{cell::RefCell, rc::Rc};

use gpui_kit::component::{Root, WindowExt as _};
use gpui_kit::{App, KeyDownEvent, KeyUpEvent, Keystroke, WeakFocusHandle, Window};

/// For every dialog: once Tab has moved the ring, Enter presses what has it.
pub(crate) fn install(cx: &mut App) {
    // Where Tab went, in any window and dialog, as long as it is there. A dialog opens with the
    // focus on its first button, which nobody chose: Enter there is for the main button.
    let went = Rc::new(RefCell::new(Vec::<WeakFocusHandle>::new()));
    cx.intercept_keystrokes(move |ev, window, cx| {
        let ks = &ev.keystroke;
        if ks.key == "tab" {
            let (went, from) = (went.clone(), window.focused(cx));
            window.defer(cx, move |window, cx| {
                // The terminal and some chords leave the focus where it is.
                if let Some(to) = window.focused(cx).filter(|to| from.as_ref() != Some(to)) {
                    let mut went = went.borrow_mut();
                    went.retain(|w| w.upgrade().is_some_and(|w| w != to));
                    went.push(to.downgrade());
                }
            });
        } else if ks.key == "enter" && !ks.modifiers.modified() && ringed(&went, window, cx) {
            // Space presses what has the focus, and a dialog gives it no other meaning.
            cx.stop_propagation();
            window.defer(cx, press_space);
        }
    })
    .detach();
}

/// The ring is where Tab put it, in a dialog, and not on a text box.
fn ringed(went: &RefCell<Vec<WeakFocusHandle>>, window: &mut Window, cx: &mut App) -> bool {
    let Some(at) = window.focused(cx) else {
        return false;
    };
    let went = went.borrow();
    went.iter().any(|w| w.upgrade().is_some_and(|w| w == at))
        && window.root::<Root>().flatten().is_some()
        && window.has_active_dialog(cx)
        && !window.has_focused_input(cx)
}

fn press_space(window: &mut Window, cx: &mut App) {
    let keystroke = Keystroke::parse("space").expect("a key");
    let down = KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    };
    window.dispatch_event(gpui_kit::InputEvent::to_platform_input(down), cx);
    window.dispatch_event(
        gpui_kit::InputEvent::to_platform_input(KeyUpEvent { keystroke }),
        cx,
    );
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{Request, ThreadId, ThreadStatus};
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{KeyUpEvent, Keystroke, TestAppContext, VisualTestContext};

    use crate::drawn::{main_window, project, working};
    use crate::net::{Cmd, NetEvent, Status};

    fn press(key: &'static str, cx: &mut VisualTestContext) {
        cx.simulate_keystrokes(key);
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse(key).unwrap(),
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    /// Whether the thread is deleted by these keys, pressed in the question about it.
    fn deletes(keys: &[&'static str], cx: &mut TestAppContext) -> bool {
        let (app, cx) = main_window(cx);
        let (cmds, sent) = async_channel::unbounded::<Cmd>();
        app.update_in(cx, |app, window, cx| {
            app.envs[0].cmds = cmds;
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env.clone(), project("p", "main"));
            app.threads = vec![working(1)].into();
            app.threads[0].status = ThreadStatus::Idle;
            app.apply(env, NetEvent::Status(Status::Connected), window, cx);
            app.confirm_delete_thread(ThreadId("t1".into()), window, cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        for key in keys {
            match *key {
                // Another question on top of the first.
                "ask" => app.update_in(cx, |app, window, cx| {
                    app.confirm_delete_thread(ThreadId("t1".into()), window, cx);
                }),
                key => press(key, cx),
            }
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        assert!(
            !cx.update(|window, cx| window.has_active_dialog(cx)),
            "{keys:?} answers the question"
        );
        std::iter::from_fn(|| sent.try_recv().ok())
            .any(|c| matches!(c.req, Request::DeleteThread { .. }))
    }

    #[gpui_kit::test]
    fn enter_deletes_while_no_ring_was_moved(cx: &mut TestAppContext) {
        assert!(deletes(&["enter"], cx));
    }

    #[gpui_kit::test]
    fn enter_on_cancel_cancels(cx: &mut TestAppContext) {
        // Cancel has the focus when the question opens; there and back again leaves it there.
        assert!(!deletes(&["tab", "shift-tab", "enter"], cx));
    }

    #[gpui_kit::test]
    fn a_ring_moved_in_another_dialog_since_stays_moved(cx: &mut TestAppContext) {
        let keys = [
            "tab",
            "shift-tab",
            "ask",
            "tab",
            "shift-tab",
            "enter",
            "enter",
        ];
        assert!(!deletes(&keys, cx));
    }

    #[gpui_kit::test]
    fn a_tab_that_moves_nothing_leaves_enter_to_the_main_button(cx: &mut TestAppContext) {
        assert!(deletes(&["ctrl-tab", "enter"], cx));
    }

    #[gpui_kit::test]
    fn enter_on_the_main_button_presses_it(cx: &mut TestAppContext) {
        assert!(deletes(&["tab", "enter"], cx));
    }
}
