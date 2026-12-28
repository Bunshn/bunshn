//! Answering an approval with the keyboard. A card can come up just as a key goes down, so Enter
//! and Esc answer it only once it has been in view for a moment.

use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use bunshn_protocol::{ApprovalDecision, ApprovalId, Request, Unsent};
use gpui_kit::component::WindowExt as _;
use gpui_kit::*;

use crate::windows::UpdateAt as _;
use crate::{
    BunshnApp,
    timeline::{Item, Row, hash},
};

/// Time for a card to be seen.
const SEEN: Duration = Duration::from_millis(700);
/// Presses closer together than this are one key held down.
const HELD: Duration = Duration::from_millis(150);

#[derive(Default)]
pub(crate) struct Asked {
    /// The card in view that waits for an answer, and since when it is.
    card: Rc<Cell<Option<(u64, Instant)>>>,
    /// The last time Enter went down.
    enter: Option<Instant>,
}

/// The card is in view now, or none is: what to remember, after `before`.
fn note(before: Option<(u64, Instant)>, card: Option<u64>, now: Instant) -> Option<(u64, Instant)> {
    let since = before.filter(|(key, _)| Some(*key) == card);
    card.map(|key| (key, since.map_or(now, |(_, since)| since)))
}

/// Whether the card `key` has been in view for long enough.
fn seen(noted: Option<(u64, Instant)>, key: u64, now: Instant) -> bool {
    noted.is_some_and(|(k, since)| k == key && now.duration_since(since) >= SEEN)
}

/// Whether the chat shows this row to its end, where the buttons are, and its start if it fits.
fn shows(list: &ListState, row: usize) -> bool {
    let whole = |card: Bounds<Pixels>, view: Bounds<Pixels>| {
        // The place of a row leaves out the list's padding.
        let slack = px(24.);
        card.bottom() <= view.bottom() + slack
            && (card.top() + slack >= view.top() || card.size.height > view.size.height)
    };
    list.bounds_for_item(row)
        .is_some_and(|card| whole(card, list.viewport_bounds()))
}

impl BunshnApp {
    /// The row of the approval that Enter and Esc answer, and its key.
    fn ask_row(&self) -> Option<(usize, u64)> {
        let id = &self.tl.pending_approval()?.id;
        let row = self.tl_rows.iter().rposition(|r| match r.row {
            Row::Item(at) => {
                matches!(self.tl.items.get(at.ix), Some(Item::Approval(a)) if a.id == *id)
            }
            _ => false,
        })?;
        Some((row, hash(&id.0)))
    }

    /// Goes after the chat list: notes on every frame which card is in view.
    pub(crate) fn note_ask(&self) -> impl IntoElement + use<> {
        let (card, list, ask) = (
            self.asked.card.clone(),
            self.tl_list.clone(),
            self.ask_row(),
        );
        canvas(
            move |_, _, _| {
                let key = ask.filter(|(row, _)| shows(&list, *row)).map(|(_, k)| k);
                card.set(note(card.get(), key, Instant::now()));
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0()
    }

    /// Whether a key may answer the approval that waits. Not while a dialog is open: that can come
    /// with the keyboard still in the message box, and the key is meant for it.
    pub(crate) fn ask_seen(&self, window: &mut Window, cx: &mut App) -> bool {
        self.ask_row().is_some_and(|(row, key)| {
            shows(&self.tl_list, row) && seen(self.asked.card.get(), key, Instant::now())
        }) && !window.has_active_dialog(cx)
    }

    /// Enter in the message box. It allows the approval that waits (or submits the answers to a
    /// question), denies it with what is typed, or sends that as a message.
    pub(crate) fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        let last = self.asked.enter.replace(now);
        // A side question answers nothing here.
        if crate::flow::side_question(&self.input.read(cx).value()).is_some() {
            return self.send(window, cx);
        }
        let Some((id, question)) = self
            .tl
            .pending_approval()
            .map(|a| (a.id.clone(), !a.questions.is_empty()))
        else {
            return self.send(window, cx);
        };
        let nothing = self.input.read(cx).value().trim().is_empty();
        if nothing && window.has_active_dialog(cx) {
            return;
        }
        if let Some((row, _)) = self.ask_row()
            && !shows(&self.tl_list, row)
        {
            self.asked.card.set(None);
            self.tl_list.scroll_to_reveal_item(row);
            return cx.notify();
        }
        // The key was not meant for the card, so what is typed is a message.
        if !self.ask_seen(window, cx) || last.is_some_and(|t| now.duration_since(t) < HELD) {
            return self.send(window, cx);
        }
        let Some(typed) = self.unsent.to.clone().map(|to| self.typed(&to, cx)) else {
            return;
        };
        // Attached files are a message of their own.
        if self.has_attached(&typed.to) {
            return self.send(window, cx);
        }
        // Comments alone answer nothing: they wait for the next message.
        match (nothing, question) {
            (true, true) => self.submit_question(id, cx),
            (true, false) => self.allow(id, cx),
            (false, _) => self.deny_with(id, typed, window, cx),
        }
    }

    /// Deny with what is typed. It goes back into its box if the server does not get it.
    fn deny_with(
        &mut self,
        id: ApprovalId,
        u: Unsent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reply = self.dispatch(Request::AnswerApproval {
            approval_id: id,
            decision: ApprovalDecision::Deny,
            message: Some(u.text.trim().to_owned()),
        });
        self.put_typed(Unsent::nothing(u.to.clone()), window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let reply = match reply {
                Some(rx) => rx.recv().await.ok(),
                None => None,
            };
            if !matches!(reply, Some(Ok(_))) {
                this.update_at(cx, |app, window, cx| {
                    app.on_reply(reply, cx);
                    app.restore(u, window, cx);
                })
                .ok();
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use bunshn_protocol::{ApprovalId, Request};
    use gpui_kit::{Entity, TestAppContext, VisualTestContext, px, size};

    use super::{note, seen};
    use crate::timeline::ApprovalItem;

    /// A key typed on the card goes to the server alone, and the card keeps nothing of it.
    #[gpui_kit::test]
    fn a_key_leaves_the_card_once(cx: &mut gpui_kit::TestAppContext) {
        use crate::{drawn, timeline::Item};
        let (app, cx) = drawn::app(cx);
        let (cmds, asked) = async_channel::unbounded();
        let id = ApprovalId("a".into());
        app.update_in(cx, |app, window, cx| {
            app.envs[0].cmds = cmds;
            app.threads = vec![drawn::working(1)];
            app.select(bunshn_protocol::ThreadId("t1".into()), window, cx);
            app.tl.items.push(Item::Approval(ApprovalItem::new(
                id.clone(),
                None,
                "bunshn__add_mcp_server".into(),
                String::new(),
                r#"{"name":"x","source":"npx x","keys":["API_KEY","OTHER"]}"#.into(),
            )));
            app.ensure_question_inputs(window, cx);
        });
        let field = |ix: usize, cx: &mut gpui_kit::VisualTestContext| {
            app.read_with(cx, |app, _| match app.tl.items.last() {
                Some(Item::Approval(a)) => a.keys.get(ix).map(|(_, input)| input.clone()),
                _ => None,
            })
        };
        let first = field(0, cx).expect("a field for the key");
        assert!(field(1, cx).is_some());
        let _early: Vec<_> = std::iter::from_fn(|| asked.try_recv().ok()).collect();
        first.update_in(cx, |input, window, cx| {
            input.set_value(" s3cret ", window, cx)
        });
        app.update(cx, |app, cx| app.allow(id.clone(), cx));
        cx.run_until_parked();
        // Kept to the end: a dropped one reads as a lost connection.
        let waiting: Vec<_> = std::iter::from_fn(|| asked.try_recv().ok()).collect();
        let sent = waiting.iter().map(|c| c.req.clone());
        let sent: Vec<_> = sent
            .filter(|r| {
                matches!(
                    r,
                    Request::AllowWithKeys { .. } | Request::AnswerApproval { .. }
                )
            })
            .collect();
        let keys = vec![(
            "API_KEY".to_owned(),
            bunshn_protocol::Secret("s3cret".into()),
        )];
        let approval_id = id;
        assert_eq!(sent, [Request::AllowWithKeys { approval_id, keys }]);
        assert!(!format!("{sent:?}").contains("s3cret"));
        // New fields, for if the server did not get it.
        let left = field(0, cx).map(|i| i.read_with(cx, |i, _| i.value().to_string()));
        assert_eq!(left.unwrap_or_default(), "");
        // Left unanswered, they would read as a lost connection while the test closes.
        for c in waiting {
            let _ = c.reply.try_send(Err("test over".into()));
        }
    }

    /// Picks and words on a question's card, not submitted, are kept as unsent text is.
    #[gpui_kit::test]
    fn an_answer_that_is_begun_is_kept(cx: &mut gpui_kit::TestAppContext) {
        use crate::{drawn, timeline::Item, timeline::TimelineState};
        use bunshn_client::unsent::{answer, answers_in};
        use bunshn_protocol::{Event, HalfAnswer, MessageTo, Question, ThreadId};
        let (app, cx) = drawn::app(cx);
        let (cmds, asked) = async_channel::unbounded();
        let (thread_id, approval_id) = (ThreadId("t1".into()), ApprovalId("a".into()));
        let to = MessageTo::Answer(thread_id.clone(), approval_id.clone());
        let question = |multi_select| Question {
            header: String::new(),
            question: "Which?".into(),
            options: Vec::new(),
            multi_select,
            allow_other: true,
        };
        let load = |app: &mut crate::BunshnApp| {
            app.tl = TimelineState::default();
            app.tl.items.push(Item::Approval(ApprovalItem::new(
                approval_id.clone(),
                None,
                "AskUserQuestion".into(),
                String::new(),
                "{}".into(),
            )));
            app.tl.apply(Event::QuestionAsked {
                thread_id: thread_id.clone(),
                approval_id: approval_id.clone(),
                questions: vec![question(false), question(true)],
            });
        };
        let half = |app: &crate::BunshnApp, cx: &gpui_kit::App| match app.tl.items.last() {
            Some(Item::Approval(a)) => a.half(cx),
            _ => Vec::new(),
        };
        app.update_in(cx, |app, window, cx| {
            app.envs[0].cmds = cmds;
            app.envs[0].status = crate::net::Status::Connected;
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, drawn::project("p", "t1"));
            app.threads = vec![drawn::working(1)];
            app.select(thread_id.clone(), window, cx);
            load(app);
            app.ensure_question_inputs(window, cx);
            app.toggle_pick(&approval_id, 1, "B", true, cx);
            let Some(Item::Approval(a)) = app.tl.items.last() else {
                panic!("a card")
            };
            let typed = a.other[0].clone().unwrap();
            typed.update(cx, |i, cx| {
                i.set_value("half a", window, cx);
                cx.emit(gpui_kit::component::input::InputEvent::Change);
            });
        });
        cx.run_until_parked();
        let here = vec![
            HalfAnswer {
                picks: Vec::new(),
                typed: "half a".into(),
            },
            HalfAnswer {
                picks: vec!["B".into()],
                typed: String::new(),
            },
        ];
        app.update_in(cx, |app, window, cx| {
            app.save_unsent(cx);
            let all: Vec<_> = std::iter::from_fn(|| asked.try_recv().ok()).collect();
            let saved = all.iter().find_map(|c| match &c.req {
                Request::SetUnsent(u) if u.to == to => Some(answers_in(u)),
                _ => None,
            });
            assert_eq!(saved.as_ref(), Some(&here));
            // The chat is read again, as after a change of thread.
            load(app);
            app.ensure_question_inputs(window, cx);
            assert_eq!(half(app, cx), here);
            // As the server has it at the next start, and as another device changes it.
            app.unsent = Default::default();
            load(app);
            app.unsent_changed(answer(to.clone(), &here), true, window, cx);
            app.ensure_question_inputs(window, cx);
            assert_eq!(half(app, cx), here);
            let mut there = here.clone();
            (there[0].typed, there[1].picks) = ("half an".into(), Vec::new());
            app.unsent_changed(answer(to.clone(), &there), false, window, cx);
            assert_eq!(half(app, cx), there);
            // Nothing is sent before the user can have seen it.
            let sent = || {
                let all = std::iter::from_fn(|| asked.try_recv().ok());
                let all: Vec<_> = all.collect();
                let submits =
                    |c: &&crate::net::Cmd| matches!(c.req, Request::AnswerQuestion { .. });
                (all.iter().filter(submits).count(), all)
            };
            app.submit_question(approval_id.clone(), cx);
            let early = sent();
            assert_eq!(early.0, 0);
            std::thread::sleep(bunshn_client::asks::QUIET + Duration::from_millis(20));
            app.submit_question(approval_id.clone(), cx);
            let later = sent();
            assert_eq!(later.0, 1);
            for c in all.into_iter().chain(early.1).chain(later.1) {
                let _ = c.reply.try_send(Err("test over".into()));
            }
        });
    }

    #[core::prelude::v1::test]
    fn a_key_answers_only_a_card_that_was_seen() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        // It comes up at 0: a key pressed right then is not for it.
        let first = note(None, Some(1), at(0));
        assert!(!seen(first, 1, at(300)));
        // Drawn again and again, it stays the same card.
        let first = note(first, Some(1), at(500));
        assert!(seen(first, 1, at(700)));
        // The next one takes its place: it must be seen first too, drawn already or not.
        assert!(!seen(first, 2, at(5000)));
        let second = note(first, Some(2), at(5000));
        assert!(!seen(second, 2, at(5100)) && !seen(second, 1, at(9000)));
        assert!(seen(second, 2, at(5700)));
        // Out of view and back counts from the start.
        let back = note(note(second, None, at(6000)), Some(2), at(6100));
        assert!(!seen(back, 2, at(6200)) && seen(back, 2, at(6800)));
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    /// The main window with a request for this tool in view, and what goes to the server.
    fn waiting<'a>(
        (tool, json): (&str, &str),
        cx: &'a mut TestAppContext,
    ) -> (
        Entity<crate::BunshnApp>,
        async_channel::Receiver<crate::net::Cmd>,
        &'a mut VisualTestContext,
    ) {
        use crate::{drawn, timeline::Item};
        let (app, cx) = drawn::main_window(cx);
        cx.simulate_resize(size(px(1400.), px(900.)));
        let (cmds, asked) = async_channel::unbounded();
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.envs[0].cmds = cmds;
            app.envs[0].status = crate::net::Status::Connected;
            app.put_project(env, drawn::project("p", "t1"));
            app.threads = vec![drawn::working(1)];
            app.threads[0].status = bunshn_protocol::ThreadStatus::NeedsYou;
            app.select(bunshn_protocol::ThreadId("t1".into()), window, cx);
            app.tl.items.push(Item::Approval(ApprovalItem::new(
                ApprovalId("a".into()),
                None,
                tool.into(),
                String::new(),
                json.into(),
            )));
            app.ensure_question_inputs(window, cx);
            app.sync_timeline(false);
            cx.notify();
        });
        draw(cx);
        draw(cx);
        (app, asked, cx)
    }

    /// From the message box, Tab still reaches the buttons of the card behind a dialog.
    #[gpui_kit::test]
    fn the_cards_buttons_take_no_key_beside_a_dialog(cx: &mut TestAppContext) {
        use bunshn_protocol::ApprovalDecision::{AllowAlways, AllowOnce, Deny};
        use gpui_kit::{KeyUpEvent, Keystroke, component::WindowExt as _};
        for beside in [false, true] {
            let mut answers = Vec::new();
            for back in 1..=4 {
                let (app, asked, cx) = waiting(("Bash", r#"{"command":"ls"}"#), cx);
                app.update_in(cx, |app, window, cx| {
                    app.input.update(cx, |i, cx| i.focus(window, cx));
                });
                draw(cx);
                app.update_in(cx, |app, window, cx| {
                    if beside {
                        app.open_beside(window, cx, |window, cx| {
                            window.open_alert_dialog(cx, |alert, _, _| {
                                alert.title("Start?").confirm()
                            })
                        });
                    }
                });
                draw(cx);
                for _ in 0..back {
                    cx.update(|window, cx| window.focus_prev(cx));
                    draw(cx);
                }
                assert_eq!(cx.update(|window, cx| window.has_active_dialog(cx)), beside);
                cx.simulate_keystrokes("enter");
                cx.simulate_event(KeyUpEvent {
                    keystroke: Keystroke::parse("enter").unwrap(),
                });
                cx.run_until_parked();
                while let Ok(cmd) = asked.try_recv() {
                    if let Request::AnswerApproval { decision, .. } = &cmd.req {
                        answers.push(*decision);
                    }
                    std::mem::forget(cmd.reply);
                }
            }
            match beside {
                true => assert_eq!(answers, []),
                false => {
                    for d in [AllowOnce, AllowAlways, Deny] {
                        assert!(answers.contains(&d), "{d:?} of {answers:?}");
                    }
                }
            }
        }
    }

    /// The keyboard stays in the text box while a dialog opens beside it: the next key may be meant
    /// for that one.
    #[gpui_kit::test]
    fn a_key_beside_a_dialog_answers_nothing(cx: &mut gpui_kit::TestAppContext) {
        use crate::timeline::Item;
        use gpui_kit::Focusable as _;
        use gpui_kit::component::WindowExt as _;
        let mut answered = Vec::new();
        // The key, what is typed before it, in the card's own field or not, beside a dialog or not.
        let cases = [
            ("enter", "", false, true),
            ("escape", "", false, true),
            ("enter", "No", false, true),
            ("enter", "s3cret", true, true),
            ("enter", "", false, false),
            ("escape", "", false, false),
            ("enter", "s3cret", true, false),
        ];
        for case @ (key, typed, own, beside) in cases {
            let (app, asked, cx) = waiting(
                (
                    "bunshn__add_mcp_server",
                    r#"{"name":"x","source":"npx x","keys":["API_KEY"]}"#,
                ),
                cx,
            );
            app.update_in(cx, |app, window, cx| {
                let field = match app.tl.items.last() {
                    Some(Item::Approval(a)) => a.keys[0].1.clone(),
                    _ => unreachable!(),
                };
                match own {
                    true => field.update(cx, |i, cx| i.focus(window, cx)),
                    false => app.input.update(cx, |i, cx| i.focus(window, cx)),
                }
            });
            draw(cx);
            if !typed.is_empty() {
                cx.simulate_input(typed);
            }
            app.update_in(cx, |app, window, cx| {
                if beside {
                    app.open_beside(window, cx, |window, cx| {
                        window.open_alert_dialog(cx, |alert, _, _| alert.title("Start?").confirm())
                    });
                }
            });
            draw(cx);
            app.update_in(cx, |app, window, cx| {
                assert_eq!(window.has_active_dialog(cx), beside);
                let boxed = app.input.read(cx).focus_handle(cx).is_focused(window);
                assert_eq!(boxed, !own);
                // In view for long enough.
                let (key, _) = app.asked.card.get().expect("the card is in view");
                let since = Instant::now().checked_sub(super::SEEN * 2).unwrap();
                app.asked.card.set(Some((key, since)));
            });
            cx.simulate_keystrokes(key);
            cx.run_until_parked();
            while let Ok(cmd) = asked.try_recv() {
                if matches!(
                    cmd.req,
                    Request::AllowWithKeys { .. } | Request::AnswerApproval { .. }
                ) {
                    answered.push(case);
                }
                std::mem::forget(cmd.reply);
            }
        }
        assert_eq!(answered, cases[4..], "only without a dialog");
    }

    /// What the server never loads is not offered.
    #[gpui_kit::test]
    fn settings_that_cannot_be_loaded_have_no_such_button(cx: &mut TestAppContext) {
        use bunshn_client::words::PROJECT_ASK;
        for (json, loads) in [("{}", true), (r#"{"cannot_load":"x"}"#, false)] {
            let (_, _, cx) = waiting((PROJECT_ASK, json), cx);
            draw(cx);
            assert_eq!(cx.debug_bounds("allow-once").is_some(), loads, "{json}");
            assert!(cx.debug_bounds("deny").is_some());
        }
    }

    /// Whether a project's own settings are loaded is answered with a click alone.
    #[gpui_kit::test]
    fn no_key_loads_a_projects_settings(cx: &mut TestAppContext) {
        use gpui_kit::Focusable as _;
        for (tool, by_key) in [("Bash", true), (bunshn_client::words::PROJECT_ASK, false)] {
            for key in ["enter", "escape"] {
                let (app, asked, cx) = waiting((tool, r#"{"command":"ls"}"#), cx);
                app.update_in(cx, |app, window, cx| {
                    app.input.update(cx, |i, cx| i.focus(window, cx));
                    assert!(app.input.read(cx).focus_handle(cx).is_focused(window));
                });
                draw(cx);
                app.update(cx, |app, _| {
                    let since = Instant::now().checked_sub(super::SEEN * 2).unwrap();
                    if let Some((card, _)) = app.asked.card.get() {
                        app.asked.card.set(Some((card, since)));
                    }
                });
                cx.simulate_keystrokes(key);
                cx.run_until_parked();
                let mut answered = false;
                while let Ok(cmd) = asked.try_recv() {
                    answered |= matches!(cmd.req, Request::AnswerApproval { .. });
                    std::mem::forget(cmd.reply);
                }
                assert_eq!(answered, by_key, "{tool} {key}");
            }
        }
    }
}
