//! Answering an approval with the keyboard. A card can come up just as a key goes down, so Enter
//! and Esc answer it only once it has been in view for a moment.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    time::{Duration, Instant},
};

use bunshn_protocol::{ApprovalDecision, ApprovalId, Request, Unsent};
use gpui_kit::component::{Root, WindowExt as _};
use gpui_kit::*;

use crate::windows::UpdateAt as _;
use crate::{
    BunshnApp, clock,
    panes::Key,
    timeline::{Item, Row, hash},
};

/// Time for a card to be seen.
const SEEN: Duration = Duration::from_millis(700);
/// Presses closer together than this are one key held down.
const HELD: Duration = Duration::from_millis(150);

#[derive(Default)]
pub(crate) struct Asked {
    /// The card in view that waits for an answer, and since when it is.
    pub(crate) card: Rc<Cell<Option<(u64, Instant)>>>,
    /// The last time Enter went down.
    enter: Option<Instant>,
    /// Which of its questions each request shows.
    pub pages: HashMap<ApprovalId, usize>,
    pub(crate) cards: Rc<RefCell<Cards>>,
    /// The key that goes down now went to the open thread's own request.
    pub on_card: bool,
    /// What the user saw in the last frame that can hold a request: the chat (`None`), with the
    /// strip above its box, and the panels of the Sub-threads tool, which never leaves this window.
    sight: HashSet<Option<Key>>,
    /// What they saw before, and do not see now.
    unseen: HashSet<Option<Key>>,
}

/// Where a request stands in the chat.
type Place = (ApprovalId, Bounds<Pixels>);

/// Where the cards that can be answered stand in the chat.
#[derive(Default)]
pub(crate) struct Cards {
    /// In the frame that is being laid out.
    drawn: Vec<Place>,
    /// In the last one, and the part of the window that the chat had.
    last: Vec<Place>,
    view: Bounds<Pixels>,
    /// The user scrolls: what moves then moves as they want.
    pub scrolled: bool,
    /// The chat has a request that waits, and the user scrolled away from it.
    pub away: bool,
}

impl Cards {
    /// The chat is laid out, in `view`. True if there is another card under the pointer than in
    /// the last frame, or another part of it: one that slides there brings no event of the mouse.
    fn laid(&mut self, view: Bounds<Pixels>, pointer: Point<Pixels>) -> bool {
        let last = std::mem::replace(&mut self.last, std::mem::take(&mut self.drawn));
        let was_view = std::mem::replace(&mut self.view, view);
        let scrolled = std::mem::take(&mut self.scrolled);
        // The list may lay a card out twice: the last time counts.
        let mut now = self.last.iter().rev();
        let under = now.find(|(_, at)| at.contains(&pointer) && view.contains(&pointer));
        let Some((id, at)) = under else {
            return false;
        };
        let Some((_, was)) = last.iter().find(|(i, ..)| i == id) else {
            return true;
        };
        let far = |a: Pixels, b: Pixels| (a - b).abs() > px(0.5);
        if far(was.size.width, at.size.width) || far(was.size.height, at.size.height) {
            return true;
        }
        // What covered the chat there may have gone, too.
        !scrolled
            && (far(was.top(), at.top())
                || far(was.left(), at.left())
                || !was_view.contains(&pointer))
    }

    /// Notes whether a request that `waits` in this chat is out of sight. True if that changed.
    fn note_away(&mut self, waits: bool) -> bool {
        let seen = |(_, at): &Place| at.intersect(&self.view).size.height > px(24.);
        let away = waits && !self.last.iter().any(seen);
        std::mem::replace(&mut self.away, away) != away
    }

    /// The strip has no request: what comes back is new.
    pub fn hidden(&mut self) {
        self.last.clear();
    }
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

/// A request in a chat with `cards`: notes where it is.
pub(crate) fn noted(
    card: AnyElement,
    ask: &crate::timeline::ApprovalItem,
    cards: &Rc<RefCell<Cards>>,
) -> Div {
    let (cards, id) = (cards.clone(), ask.id.clone());
    let note = canvas(
        move |at, _, _| {
            let drawn = &mut cards.borrow_mut().drawn;
            drawn.retain(|(i, _)| *i != id);
            drawn.push((id, at));
        },
        |_, _, _, _| {},
    );
    let note = note.absolute().inset_0().size_full();
    div()
        .debug_selector(|| "request".into())
        .relative()
        .child(card)
        .children(ask.resolved.is_none().then_some(note))
}

impl BunshnApp {
    /// On every frame of the main window, before its parts are drawn: a request that comes back
    /// from behind a page, the tools, a dialog or anything else that lay over it takes no answer
    /// for a moment, wherever it stands. With `chat`, that is drawn.
    pub(crate) fn note_sight(&mut self, chat: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut now = HashSet::new();
        // Without this part of a window there are no dialogs.
        let dialogs = window.root::<Root>().flatten().is_some();
        let covered = self.viewer_over(window.window_handle())
            || self.palette.is_some()
            || dialogs && window.has_active_dialog(cx);
        if !covered {
            now.extend(chat.then_some(None));
            now.extend(self.panes_in_sight(cx).into_iter().map(Some));
        }
        let asked = &mut self.asked;
        let back = !now.is_disjoint(&asked.unseen);
        asked.unseen.extend(asked.sight.drain());
        asked.unseen.retain(|at| !now.contains(at));
        asked.sight = now;
        if back {
            self.asked.card.set(None);
            self.moved(cx);
        }
    }

    /// The chat is on show, and nothing lies over it.
    pub(crate) fn chat_seen(&self) -> bool {
        self.asked.sight.contains(&None)
    }

    /// Goes after the chat of a panel in the Sub-threads tool: turns the answers off for a moment
    /// when a request has come under the pointer there.
    pub(crate) fn watch_cards(
        &self,
        cards: &Rc<RefCell<Cards>>,
        list: &ListState,
        waits: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let (cards, list, app) = (cards.clone(), list.clone(), cx.weak_entity());
        canvas(
            move |_, window, cx| {
                let at = window.mouse_position();
                let mut cards = cards.borrow_mut();
                let slid = cards.laid(list.viewport_bounds(), at);
                // The strip in the chat then has it.
                let turned = cards.note_away(waits);
                if slid || turned {
                    cx.defer(move |cx| {
                        app.update(cx, |app, cx| {
                            if slid {
                                app.moved(cx);
                            }
                            cx.notify();
                        })
                        .ok();
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0()
    }

    /// Goes into the request above the message box: turns the answers off for a moment when it has
    /// moved under the pointer, as when a line below it went away.
    pub(crate) fn watch_strip(
        &self,
        id: ApprovalId,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let (cards, app) = (self.below.cards.clone(), cx.weak_entity());
        canvas(
            move |at, window, cx| {
                let mut cards = cards.borrow_mut();
                cards.drawn.push((id, at));
                let all = Bounds::new(Point::default(), window.viewport_size());
                if cards.laid(all, window.mouse_position()) {
                    cx.defer(move |cx| {
                        app.update(cx, |app, cx| app.moved(cx)).ok();
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
        .size_full()
    }

    /// The row of the approval that Enter and Esc answer, and its key. The next question of a
    /// request must be seen first too.
    fn ask_row(&self) -> Option<(usize, u64)> {
        let id = &self.tl.pending_approval()?.id;
        let page = self.asked.pages.get(id).copied().unwrap_or(0);
        let row = self.tl_rows.iter().rposition(|r| match r.row {
            Row::Item(at) => {
                matches!(self.tl.items.get(at.ix), Some(Item::Approval(a)) if a.id == *id)
            }
            _ => false,
        })?;
        Some((row, hash(&format!("{} {page}", id.0))))
    }

    /// Goes after the chat list: notes on every frame which card is in view, and turns the answers
    /// off for a moment when one has slid under the pointer.
    pub(crate) fn note_ask(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let (cards, app) = (self.asked.cards.clone(), cx.weak_entity());
        let (card, list, ask) = (
            self.asked.card.clone(),
            self.tl_list.clone(),
            self.ask_row(),
        );
        canvas(
            move |_, window, cx| {
                let key = ask.filter(|(row, _)| shows(&list, *row)).map(|(_, k)| k);
                card.set(note(card.get(), key, clock::now()));
                let mut cards = cards.borrow_mut();
                let slid = cards.laid(list.viewport_bounds(), window.mouse_position());
                if slid {
                    cx.defer(move |cx| {
                        app.update(cx, |app, cx| {
                            app.moved(cx);
                            cx.notify();
                        })
                        .ok();
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0()
    }

    /// Whether a key may answer the approval that waits. Not while a dialog or a picture is open:
    /// that can come with the keyboard still in the message box, and the key is meant for it.
    pub(crate) fn ask_seen(&self, window: &mut Window, cx: &mut App) -> bool {
        self.ask_row().is_some_and(|(row, key)| {
            shows(&self.tl_list, row) && seen(self.asked.card.get(), key, clock::now())
        }) && !self.covered(window, cx)
    }

    /// Enter in the message box. It allows the approval that waits (or goes on to the next question
    /// and submits the answers on the last one), denies it with what is typed, or sends that as a message.
    pub(crate) fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = clock::now();
        let last = self.asked.enter.replace(now);
        // A side question and `/settle` answer nothing here.
        let typed = self.input.read(cx).value();
        if crate::flow::side_question(&typed).is_some() || typed.trim() == "/settle" {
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
            (true, true) => self.question_on(id, cx),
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
                    app.on_reply_in(Some(u.to.clone()), reply, cx);
                    app.restore(u, window, cx);
                })
                .ok();
            }
        })
        .detach();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::{Duration, Instant};

    use bunshn_protocol::{ApprovalId, Request};
    use gpui_kit::{Bounds, Entity, TestAppContext, VisualTestContext, point, px, size};

    use super::{Cards, note, seen};
    use crate::timeline::ApprovalItem;

    /// A key typed on the card goes to the server alone, and the card keeps nothing of it.
    #[gpui_kit::test]
    fn a_key_leaves_the_card_once(cx: &mut gpui_kit::TestAppContext) {
        key_leaves("bunshn__add_mcp_server", cx);
    }

    #[gpui_kit::test]
    fn the_key_of_a_script_leaves_the_card_once(cx: &mut gpui_kit::TestAppContext) {
        key_leaves("bunshn__widget_script", cx);
    }

    fn key_leaves(tool: &str, cx: &mut gpui_kit::TestAppContext) {
        use crate::{drawn, timeline::Item};
        let (app, cx) = drawn::main_window(cx);
        let (cmds, asked) = async_channel::unbounded();
        let id = ApprovalId("a".into());
        app.update_in(cx, |app, window, cx| {
            app.envs[0].cmds = cmds;
            app.threads = vec![drawn::working(1)].into();
            app.select(bunshn_protocol::ThreadId("t1".into()), window, cx);
            app.tl.items.push(Item::Approval(ApprovalItem::new(
                id.clone(),
                None,
                tool.into(),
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
        let (app, cx) = drawn::main_window(cx);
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
            app.threads = vec![drawn::working(1)].into();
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
            let wait =
                || crate::clock::pass(bunshn_client::asks::QUIET + Duration::from_millis(20));
            wait();
            app.submit_question(approval_id.clone(), cx);
            let part = sent();
            assert_eq!(part.0, 0, "the second one has no answer");
            app.question_on(approval_id.clone(), cx);
            app.toggle_pick(&approval_id, 1, "B", true, cx);
            wait();
            app.submit_question(approval_id.clone(), cx);
            let later = sent();
            assert_eq!(later.0, 1);
            for c in all.into_iter().chain(early.1).chain(part.1).chain(later.1) {
                let _ = c.reply.try_send(Err("test over".into()));
            }
        });
    }

    #[core::prelude::v1::test]
    fn only_what_moves_under_the_pointer_has_slid() {
        type Card = (&'static str, f32, f32);
        let area = |top: f32, wide: f32, high: f32| {
            Bounds::new(point(px(0.), px(top)), size(px(wide), px(high)))
        };
        let slid = |last: &[Card], now: &[Card], view: [f32; 2], wide: [f32; 2], scrolled| {
            let place = |wide| {
                move |&(id, top, high): &Card| (ApprovalId(id.into()), area(top, wide, high))
            };
            let mut cards = Cards {
                last: last.iter().map(place(wide[0])).collect(),
                drawn: now.iter().map(place(wide[1])).collect(),
                view: area(0., 500., view[0]),
                scrolled,
                away: false,
            };
            cards.laid(area(0., 500., view[1]), point(px(50.), px(150.)))
        };
        let last = [("a", 0., 90.), ("b", 100., 90.)];
        let moved = |now: &[Card]| slid(&last, now, [500.; 2], [100.; 2], false);
        assert!(!moved(&last));
        // Another card moved, or went.
        assert!(!moved(&[("a", 5., 90.), ("b", 100., 90.)]));
        assert!(!moved(&[("b", 100., 90.)]));
        assert!(!moved(&[("a", 0., 90.)]));
        // This one moved, grew, or took the place of the other.
        assert!(moved(&[("b", 80., 90.)]));
        assert!(moved(&[("b", 100., 120.)]));
        assert!(moved(&[("a", 100., 90.)]));
        // It is new, it got wider, or what covered it there has gone.
        assert!(slid(&[], &last, [500.; 2], [100.; 2], false));
        assert!(slid(&last, &last, [500.; 2], [40., 100.], false));
        assert!(slid(&last, &last, [120., 500.], [100.; 2], false));
        // The user's own scrolling moves it, but brings no new one.
        let scrolled = |last: &[Card], now: &[Card]| slid(last, now, [500.; 2], [100.; 2], true);
        assert!(!scrolled(&last, &[("b", 80., 90.)]));
        assert!(scrolled(&last[..1], &last));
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
            app.threads = vec![drawn::working(1)].into();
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

    /// Esc closes a picture shown large and answers nothing; the next one is for the card again.
    #[gpui_kit::test]
    fn no_key_reaches_the_card_behind_a_picture(cx: &mut TestAppContext) {
        let (app, asked, cx) = waiting(("Bash", r#"{"command":"ls"}"#), cx);
        crate::clock::pass(bunshn_client::asks::QUIET + Duration::from_millis(20));
        app.update_in(cx, |app, window, cx| {
            app.input.update(cx, |i, cx| i.focus(window, cx));
        });
        picture(&app, cx);
        for key in ["enter", "space"] {
            press(key, cx);
            assert!(app.read_with(cx, |app, _| app.viewer.is_some()), "{key}");
        }
        press("escape", cx);
        draw(cx);
        assert_eq!(answered(&asked), 0);
        assert!(app.read_with(cx, |app, _| app.viewer.is_none()));
        crate::clock::pass(bunshn_client::asks::QUIET + Duration::from_millis(20));
        press("escape", cx);
        assert_eq!(answered(&asked), 1);
    }

    /// Nobody has seen a card that came behind a picture: its time starts when the picture closes.
    #[gpui_kit::test]
    fn a_card_that_came_behind_a_picture_is_new_after_it(cx: &mut TestAppContext) {
        let answers = ["escape", "enter"].map(|key| {
            let (app, asked, cx) = waiting(("Bash", r#"{"command":"ls"}"#), cx);
            let card = app.update_in(cx, |app, window, cx| {
                app.input.update(cx, |i, cx| i.focus(window, cx));
                let card = app.tl.items.pop().expect("the card");
                app.sync_timeline(false);
                cx.notify();
                card
            });
            draw(cx);
            picture(&app, cx);
            app.update(cx, |app, cx| {
                app.tl.items.push(card);
                app.sync_timeline(false);
                cx.notify();
            });
            draw(cx);
            draw(cx);
            crate::clock::pass(
                super::SEEN.max(bunshn_client::asks::QUIET) + Duration::from_millis(20),
            );
            press("escape", cx);
            assert!(app.read_with(cx, |app, _| app.viewer.is_none()));
            press(key, cx);
            answered(&asked)
        });
        assert_eq!(answers, [0, 0], "Esc, Enter");
    }

    /// The keyboard went to a box behind the picture, and Enter came before the next frame.
    #[gpui_kit::test]
    fn enter_sends_nothing_from_a_box_behind_a_picture(cx: &mut TestAppContext) {
        let (app, asked, cx) = waiting(("Bash", r#"{"command":"ls"}"#), cx);
        let kid = bunshn_protocol::ThreadId("t2".into());
        app.update_in(cx, |app, window, cx| {
            let mut t = crate::drawn::working(2);
            t.parent_id = Some(bunshn_protocol::ThreadId("t1".into()));
            app.threads.push(t);
            app.open_kid_panel(kid.clone(), window, cx);
        });
        draw(cx);
        let boxes = app.read_with(cx, |app, _| {
            [app.input.clone(), app.kids.boxes[&kid].input.clone()]
        });
        for (at, input) in boxes.into_iter().enumerate() {
            for covered in [true, false] {
                app.update_in(cx, |_, window, cx| {
                    input.update(cx, |i, cx| i.set_value("hello", window, cx));
                });
                if covered {
                    picture(&app, cx);
                }
                cx.update(|window, cx| {
                    input.update(cx, |i, cx| i.focus(window, cx));
                    window.dispatch_keystroke(gpui_kit::Keystroke::parse("enter").unwrap(), cx);
                });
                cx.run_until_parked();
                let left = input.read_with(cx, |i, _| i.value().to_string());
                assert_eq!(left.trim() == "hello", covered, "box {at}: {left:?}");
                if covered {
                    assert_eq!(answered(&asked), 0);
                }
                app.update(cx, |app, cx| app.close_viewer(cx));
                draw(cx);
            }
        }
    }

    /// A picture, wider than the window, shown over the main one. It is low, as "Copy" makes a PNG
    /// of it, which takes half a second for a large one without optimisation.
    pub(crate) fn picture(app: &Entity<crate::BunshnApp>, cx: &mut VisualTestContext) {
        app.update_in(cx, |app, window, cx| {
            app.note_press(window, cx);
            let source = crate::linked_image::Source::Web("https://a.test/a.png".parse().unwrap());
            app.linked_images.update(cx, |cache, _| {
                if cache.state(&source).is_none() {
                    cache.put(source.clone(), 3000, 20)
                }
            });
            app.open_picture(source, window, cx);
        });
        draw(cx);
    }

    /// Down and up: a button takes Enter and Space only then.
    fn press(key: &'static str, cx: &mut VisualTestContext) {
        cx.simulate_keystrokes(key);
        cx.simulate_event(gpui_kit::KeyUpEvent {
            keystroke: gpui_kit::Keystroke::parse(key).unwrap(),
        });
        cx.run_until_parked();
    }

    /// How many answers, or messages, went to the server.
    fn answered(asked: &async_channel::Receiver<crate::net::Cmd>) -> usize {
        let all = std::iter::from_fn(|| asked.try_recv().ok());
        let answer = |c: &crate::net::Cmd| {
            matches!(
                c.req,
                Request::AnswerApproval { .. }
                    | Request::AnswerQuestion { .. }
                    | Request::AllowWithKeys { .. }
                    | Request::SendPrompt { .. }
            )
        };
        let all: Vec<_> = all.collect();
        let n = all.iter().filter(|c| answer(c)).count();
        all.into_iter().for_each(|c| std::mem::forget(c.reply));
        n
    }

    /// The button with the percentage goes when it is pressed, and the keyboard was on it.
    #[gpui_kit::test]
    fn a_button_that_goes_leaves_the_keyboard_in_the_viewer(cx: &mut TestAppContext) {
        for tabs in 1..=12 {
            let (app, asked, cx) = waiting(("Bash", r#"{"command":"ls"}"#), cx);
            picture(&app, cx);
            press("+", cx);
            draw(cx);
            assert!(cx.debug_bounds("image-fit").is_some());
            // Copy, download, close, and this one.
            for _ in 0..4 {
                press("tab", cx);
                draw(cx);
            }
            press("enter", cx);
            draw(cx);
            assert!(cx.debug_bounds("image-fit").is_none(), "it was pressed");
            for _ in 0..tabs {
                press("tab", cx);
                draw(cx);
            }
            crate::clock::pass(bunshn_client::asks::QUIET + Duration::from_millis(20));
            press("enter", cx);
            assert_eq!(answered(&asked), 0, "after {tabs}");
        }
    }

    #[gpui_kit::test]
    fn no_keys_allow_while_a_picture_is_open(cx: &mut TestAppContext) {
        any_keys(("Bash", r#"{"command":"ls"}"#), cx);
    }

    #[gpui_kit::test]
    fn no_keys_send_a_key_while_a_picture_is_open(cx: &mut TestAppContext) {
        let keys = r#"{"name":"x","source":"npx x","keys":["API_KEY"]}"#;
        any_keys(("bunshn__add_mcp_server", keys), cx);
    }

    #[gpui_kit::test]
    fn no_keys_pick_while_a_picture_is_open(cx: &mut TestAppContext) {
        any_keys(("AskUserQuestion", "{}"), cx);
    }

    /// Whatever has the keyboard, and whatever is pressed, nothing is answered.
    fn any_keys(ask: (&str, &str), cx: &mut TestAppContext) {
        use crate::timeline::Item;
        let (app, asked, cx) = waiting(ask, cx);
        if ask.0 == "AskUserQuestion" {
            app.update_in(cx, |app, window, cx| {
                app.tl.apply(bunshn_protocol::Event::QuestionAsked {
                    thread_id: bunshn_protocol::ThreadId("t1".into()),
                    approval_id: ApprovalId("a".into()),
                    questions: vec![bunshn_protocol::Question {
                        header: String::new(),
                        question: "Which?".into(),
                        options: vec![bunshn_protocol::QuestionOption {
                            label: "One".into(),
                            description: String::new(),
                        }],
                        multi_select: true,
                        allow_other: true,
                    }],
                });
                app.ensure_question_inputs(window, cx);
                cx.notify();
            });
            draw(cx);
        }
        crate::clock::pass(bunshn_client::asks::QUIET + Duration::from_millis(20));
        // The same presses each time, in no order.
        let mut seed = 7_u32;
        for step in 0..240 {
            if app.read_with(cx, |app, _| app.viewer.is_none()) {
                picture(&app, cx);
            }
            // Now and then the keyboard is behind it, before it is drawn again: in the message
            // box, the card's field, or up to all of the card's buttons.
            if step % 3 == 0 {
                app.update_in(cx, |app, window, cx| match step / 3 % 4 {
                    0 => app.input.update(cx, |i, cx| i.focus(window, cx)),
                    1 => window.focus(&app.chat_focus, cx),
                    2 => match app.tl.items.last() {
                        Some(Item::Approval(a)) if !a.keys.is_empty() => {
                            a.keys[0].1.clone().update(cx, |i, cx| i.focus(window, cx))
                        }
                        _ => window.focus(&app.focus, cx),
                    },
                    _ => {
                        app.input.update(cx, |i, cx| i.focus(window, cx));
                        for _ in 0..step / 12 % 6 {
                            window.focus_prev(cx);
                        }
                    }
                });
            }
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let key = ["tab", "enter", "space", "escape", "shift-tab", "enter"]
                [(seed >> 16) as usize % 6];
            // Less than `HELD`, as of one who types fast. After ten, only the picture keeps them from
            // the card, and no longer that it has just been in sight.
            crate::clock::pass(Duration::from_millis(100));
            press(key, cx);
            assert_eq!(answered(&asked), 0, "{key} at {step}, {}", ask.0);
            let picked = app.read_with(cx, |app, _| match app.tl.items.last() {
                Some(Item::Approval(a)) => a.picks.iter().any(|p| !p.is_empty()),
                _ => false,
            });
            assert!(!picked, "{key} at {step}");
            if seed & 0x10000 == 0 {
                draw(cx);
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

    #[gpui_kit::test]
    fn slash_settle_and_enter_settles_and_answers_nothing(cx: &mut TestAppContext) {
        let (app, asked, cx) = waiting(("Bash", r#"{"command":"ls"}"#), cx);
        app.update_in(cx, |app, window, cx| {
            app.projects[0].default_thread_id = bunshn_protocol::ThreadId("main".into());
            app.input.update(cx, |i, cx| {
                i.set_value("/settle", window, cx);
                i.focus(window, cx);
            });
        });
        draw(cx);
        app.update(cx, |app, _| {
            let since = Instant::now().checked_sub(super::SEEN * 2).unwrap();
            let (key, _) = app.asked.card.get().expect("the card is in view");
            app.asked.card.set(Some((key, since)));
        });
        app.update_in(cx, |app, window, cx| app.enter(window, cx));
        let mut sent = Vec::new();
        while let Ok(cmd) = asked.try_recv() {
            match cmd.req {
                Request::AnswerApproval { .. } => sent.push("answer"),
                Request::SettleThread { .. } => sent.push("settle"),
                _ => {}
            }
            std::mem::forget(cmd.reply);
        }
        assert_eq!(sent, ["settle"]);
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
