//! The flow around the message box: whether a message steers the running turn or waits, the
//! queue's chips, side chats, the prompts sent before (Up and Down), and the next thread that
//! needs the user.

use std::collections::HashMap;

use bunshn_client::review::{Comment, brief, join, split};
use bunshn_client::workers::is_worker;
use bunshn_protocol::{
    ChildOf, ChildReport, CommandInfo, CommandKind, MessageTo, PermissionMode, Provider,
    QueuedPrompt, Request, Response, Role, Thread, ThreadId, ThreadOrigin, ThreadSetup,
    ThreadStatus, Unsent, split_attachments,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    input::{Escape, InputEvent, Textarea, TextareaState},
    notification::Notification,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::keymap::OTHER_ENTER;
use crate::msgbox::Seat;
use crate::sidebar::icon;
use crate::timeline::Item;
use crate::windows::{KeepWindow as _, UpdateAt as _};
use crate::{BunshnApp, View};

pub(crate) const PLACEHOLDER: &str =
    "Ask anything, / for commands, @ for files and agents, $ for skills";

#[derive(Default)]
pub(crate) struct Flow {
    /// The prompt that Up brought back: the key of its message, and its text.
    /// The queued prompt being edited, and its field.
    pub(crate) editing: Option<(QueuedPrompt, Entity<TextareaState>)>,
    /// What the message box says while it is empty.
    /// It says nothing: there is room for a suggestion.
    pub(crate) blank: bool,
    /// What each thread's harness thinks comes next (`suggest.rs`).
    pub(crate) suggested: std::collections::HashMap<ThreadId, String>,
}

/// What a message does to a thread that works.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Busy {
    /// The running turn takes it.
    Steer,
    /// The turn is stopped, then it goes: the harness takes nothing into a running turn.
    StopAndSend,
    Queue,
}

impl Busy {
    fn label(self) -> &'static str {
        match self {
            Self::Steer => "Steer",
            Self::StopAndSend => "Stop & send",
            Self::Queue => "Queue",
        }
    }

    fn glyph(self) -> &'static str {
        match self {
            Self::Queue => "list-end",
            _ => "corner-down-right",
        }
    }

    fn does(self) -> &'static str {
        match self {
            Self::Steer => "steer the running turn",
            Self::StopAndSend => "stop the turn and send",
            Self::Queue => "queue",
        }
    }
}

/// What Enter does (`other`: with Ctrl) while `t` works. A goal takes a message on every
/// harness, at the latest with its next round.
fn busy_send(t: &Thread, goal: bool, steer_by_default: bool, other: bool) -> Busy {
    match (steer_by_default != other, goal || t.provider.steers()) {
        (false, _) => Busy::Queue,
        (true, true) => Busy::Steer,
        (true, false) => Busy::StopAndSend,
    }
}

/// What `/btw` or `/side` asks; `None` when the prompt is something else.
pub(crate) fn side_question(text: &str) -> Option<&str> {
    let text = text.trim();
    let word = text.split_whitespace().next()?;
    ["/btw", "/side"]
        .contains(&word)
        .then(|| text[word.len()..].trim())
}

/// `/btw` as the popup of commands lists it. Bunshn's own: the harness never sees it.
pub(crate) fn btw() -> &'static CommandInfo {
    static BTW: std::sync::LazyLock<CommandInfo> = std::sync::LazyLock::new(|| CommandInfo {
        name: "btw".into(),
        description: Some("Ask about this thread in a side chat, also /side".into()),
        kind: CommandKind::Command,
        text: "/btw".into(),
    });
    &BTW
}

/// What the user typed of a queued prompt, and the comments on lines that go with it.
fn typed_in(p: &QueuedPrompt) -> (String, Vec<Comment>) {
    split(&split_attachments(&p.text).1)
}

/// The user's own words of a message; `None` for what an agent or Bunshn wrote in their place.
/// Its comments on lines stay where they were said.
fn own_words(item: &Item) -> Option<(u64, String)> {
    let Item::Msg {
        role: Role::User,
        text,
        key,
        ..
    } = item
    else {
        return None;
    };
    let said = split(&split_attachments(text).1).0;
    let own =
        !said.is_empty() && !text.starts_with("[Bunshn") && ChildReport::parse(text).is_none();
    own.then_some((*key, said))
}

/// The prompt before (`older`) or after the one with key `from`; from the newest without one.
fn neighbour(items: &[Item], from: Option<u64>, older: bool) -> Option<(u64, String)> {
    let mut sent: Vec<(u64, String)> = items.iter().filter_map(own_words).collect();
    // The same prompt sent twice in a row is one step.
    sent.dedup_by(|b, a| a.1 == b.1 && Some(b.0) != from);
    let at = match from {
        Some(key) => sent.iter().position(|(k, _)| *k == key)?,
        None => sent.len(),
    };
    let to = if older { at.checked_sub(1)? } else { at + 1 };
    (to < sent.len()).then(|| sent.swap_remove(to))
}

/// Its turns are news for the user. The others report to their parent, or show in its chat.
pub(crate) fn own(t: &Thread) -> bool {
    matches!(t.origin, None | Some(ThreadOrigin::Fork))
}

/// Where the shortcut goes next: through `needs`, then `unread`, then round again.
fn next_up(needs: &[ThreadId], unread: &[ThreadId], open: Option<&ThreadId>) -> Option<ThreadId> {
    let all: Vec<&ThreadId> = needs.iter().chain(unread).collect();
    let at = all.iter().position(|id| Some(*id) == open);
    let from = at.map_or(0, |i| i + 1);
    let mut round = (0..all.len()).map(|i| all[(from + i) % all.len()]);
    round.find(|id| Some(*id) != open).cloned()
}

pub(crate) fn is_side(t: &Thread) -> bool {
    t.origin == Some(ThreadOrigin::Side)
}

/// What the card of a side chat says it is. Grok and Antigravity cannot be held to reading but by
/// their Plan mode.
pub(crate) fn side_label(t: &Thread) -> &'static str {
    match (t.provider, t.permission_mode) {
        (Provider::Grok | Provider::Antigravity, PermissionMode::Plan) => "Side chat in Plan mode",
        (Provider::Grok | Provider::Antigravity, _) => "Side chat that can change files",
        _ => "Side chat",
    }
}

impl BunshnApp {
    /// What Enter does now in the box of `id` (`other`: with Ctrl); `None` when it just sends.
    pub(crate) fn busy_action(&self, id: &ThreadId, typed: &str, other: bool) -> Option<Busy> {
        let t = self.threads.iter().find(|t| &t.id == id)?;
        if t.status == ThreadStatus::Idle || side_question(typed).is_some() {
            return None;
        }
        // The server queues it too.
        if typed.starts_with('/') {
            return Some(Busy::Queue);
        }
        let goal = self.goal_works(id);
        Some(busy_send(t, goal, self.settings.steer_by_default, other))
    }

    /// The button beside Stop: what a message does while the turn runs.
    pub(crate) fn render_busy_send(
        &self,
        seat: &Seat,
        off: bool,
        cx: &mut Context<Self>,
    ) -> Option<Button> {
        let id = &self.seat_thread(seat)?.id;
        let typed = self.msg_box(seat)?.input.read(cx).value();
        let button = |glyph, label, tip: String| {
            let seat = seat.clone();
            Button::new("queue")
                .ghost()
                .icon(icon(glyph))
                .label(label)
                .rounded(px(999.))
                .tooltip(tip)
                .disabled(off)
                .on_click(
                    cx.listener(move |app, _, window, cx| app.send_from(&seat, false, window, cx)),
                )
        };
        if side_question(&typed).is_some() {
            return Some(button("message-circle", "Side chat", "Enter".to_owned()));
        }
        let does = self.busy_action(id, &typed, false)?;
        let other = self.busy_action(id, &typed, true)?;
        // While an approval waits, Enter answers it.
        let asks = (self.seat_tl(seat)).is_some_and(|tl| tl.pending_approval().is_some());
        let enter = match asks {
            true => does.label().to_owned(),
            false => "Enter".to_owned(),
        };
        let tip = match does == other {
            true => enter,
            false => format!("{enter}. {OTHER_ENTER}: {}", other.does()),
        };
        Some(button(does.glyph(), does.label(), tip))
    }

    /// Say in the empty message box what Enter and Ctrl+Enter do while the turn runs.
    pub(crate) fn sync_placeholder(
        &mut self,
        seat: &Seat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Enter answers an approval that waits.
        let asks = (*seat == Seat::Main && self.draft.is_some())
            || (self.seat_tl(seat)).is_some_and(|tl| tl.pending_approval().is_some());
        let busy = self.seat_thread(seat).filter(|_| !asks);
        let acts = busy.and_then(|t| {
            let act = |other| self.busy_action(&t.id, "", other);
            act(false).zip(act(true))
        });
        let says = match acts {
            Some((enter, other)) => {
                let mut says = format!(
                    "Enter to {}, {OTHER_ENTER} to {}",
                    enter.does(),
                    other.does()
                );
                // Not twice the same long words.
                if other == Busy::StopAndSend {
                    says = says.replace("the turn", "it");
                }
                says
            }
            None if *seat != Seat::Main => match self.seat_thread(seat).is_some_and(is_side) {
                true => "Ask on in this side chat".to_owned(),
                false => "Message this sub-thread".to_owned(),
            },
            None if self.suggestion(cx).is_some() => String::new(),
            None => PLACEHOLDER.to_owned(),
        };
        let Some(b) = self.msg_box_mut(seat) else {
            return;
        };
        if b.placeholder == says {
            return;
        }
        b.placeholder.clone_from(&says);
        let input = b.input.clone();
        let main = *seat == Seat::Main;
        cx.defer_at(window, move |app, window, cx| {
            if main {
                app.flow.blank = says.is_empty();
            }
            input.update(cx, |i, cx| i.set_placeholder(says, window, cx));
            cx.notify();
        });
    }

    // Side chats.

    pub(crate) fn can_ask_aside(&self, seat: &Seat) -> bool {
        self.seat_thread(seat).is_some_and(|t| !is_side(t))
    }

    /// The shortcut: ask what is typed in a side chat, or begin such a question.
    pub(crate) fn ask_aside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone().filter(|_| self.draft.is_none()) else {
            return;
        };
        self.view = View::Chat;
        let to = MessageTo::Thread(id.clone());
        let mut u = self.typed(&to, cx);
        if side_question(&u.text).is_none() {
            u.text = format!("/btw {}", u.text.trim());
            let asked = u.text.trim() != "/btw";
            self.put_typed(u, window, cx);
            if asked {
                return self.send(window, cx);
            }
        } else if side_question(&u.text) != Some("") {
            return self.send(window, cx);
        }
        self.input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    /// `/btw …` in the box of a thread: ask in a side chat, which opens beside it. False when `u`
    /// is another prompt. One without a question stays in its box.
    pub(crate) fn send_aside(
        &mut self,
        u: &Unsent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let MessageTo::Thread(id) = &u.to else {
            return false;
        };
        let Some(question) = side_question(&u.text) else {
            return false;
        };
        let Some(t) = self.threads.iter().find(|t| &t.id == id).cloned() else {
            return false;
        };
        if question.is_empty() {
            return true;
        }
        if is_side(&t) {
            let note = Notification::info("This is a side chat already: just ask");
            window.push_notification(note, cx);
            return true;
        }
        let start = Unsent {
            to: MessageTo::Child(ChildOf::Side(id.clone())),
            text: question.to_owned(),
            setup: Some(ThreadSetup {
                provider: t.provider,
                model: t.model,
                permission_mode: t.permission_mode,
                effort: t.effort,
                worktree: false,
                base: None,
            }),
            files: u.files.clone(),
        };
        self.put_typed(Unsent::nothing(u.to.clone()), window, cx);
        let req = bunshn_client::unsent::message_request(&start, false);
        let (reply, lost) = (self.dispatch(req), u.clone());
        cx.spawn_in(window, async move |this, cx| {
            let reply = match reply {
                Some(rx) => rx.recv().await.ok(),
                None => None,
            };
            this.update_at(cx, |app, window, cx| match reply {
                Some(Ok(Response::Thread(side))) => {
                    let (id, parent) = (side.id.clone(), side.parent_id.clone());
                    if !app.threads.iter().any(|t| t.id == id) {
                        app.threads.push(side);
                    }
                    app.load_kids(cx);
                    // Unless the user has moved on; its card is in the thread.
                    if app.selected == parent && app.view == View::Chat {
                        app.open_kid_panel(id, window, cx);
                    } else if parent.as_ref().is_some_and(|p| app.kids.panes.has(p)) {
                        let note = Notification::info("Side chat started under this sub-thread");
                        window.push_notification(note, cx);
                    }
                    cx.notify();
                }
                other => {
                    if let Some(Err(e)) = &other {
                        let note = Notification::error(format!("Could not ask aside: {e}"));
                        window.push_notification(note, cx);
                    } else {
                        app.on_reply(other, cx);
                    }
                    app.restore(lost, window, cx);
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
        true
    }

    // Prompts sent before.

    /// Up (`older`) or Down in the message box. False when the key is the box's own: something
    /// else is typed there, or the cursor has lines to go.
    pub(crate) fn recall(
        &mut self,
        seat: &Seat,
        older: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // Comments and files that wait are a draft too.
        let draft = |to: &MessageTo| !self.review.of(to).is_empty() || self.has_attached(to);
        let Some(to) = self.seat_to(seat).filter(|to| !draft(to)) else {
            return false;
        };
        let (typed, cursor) = {
            let Some(b) = self.msg_box(seat) else {
                return false;
            };
            let i = b.input.read(cx);
            (i.value().to_string(), i.cursor())
        };
        let from = match self.msg_box(seat).and_then(|b| b.recalled.as_ref()) {
            Some((key, text)) if *text == typed && !typed.is_empty() => Some(*key),
            _ if typed.is_empty() && older => None,
            _ => return false,
        };
        let (above, below) = typed.split_at_checked(cursor).unwrap_or((&typed, ""));
        if (if older { above } else { below }).contains('\n') {
            return false;
        }
        let items = self.seat_tl(seat).map_or(&[][..], |tl| &tl.items);
        match neighbour(items, from, older) {
            Some((key, text)) => {
                self.put_typed(
                    Unsent {
                        text: text.clone(),
                        ..Unsent::nothing(to)
                    },
                    window,
                    cx,
                );
                if let Some(b) = self.msg_box_mut(seat) {
                    b.recalled = Some((key, text));
                }
            }
            // The page before has more of them.
            None if older && *seat == Seat::Main => self.load_earlier(cx),
            // A panel holds one page.
            None if older => {}
            None => {
                if let Some(b) = self.msg_box_mut(seat) {
                    b.recalled = None;
                }
                self.put_typed(Unsent::nothing(to), window, cx);
            }
        }
        cx.notify();
        true
    }

    // The next thread that needs the user.

    /// The chat on screen is read, while the user has a window of Bunshn in front: the server
    /// keeps that, for the next start and the user's other devices. Coming to the front draws the
    /// chat, which asks again.
    pub(crate) fn mark_read(&mut self, window: &Window, cx: &App) {
        if !crate::windows::in_front(window, cx) {
            return;
        }
        let open = self.selected.clone().filter(|_| self.view == View::Chat);
        // The chat of a sub-thread beside it is read as well.
        let beside = self.panes_in_sight(cx).into_iter().filter_map(|k| match k {
            crate::panes::Key::Thread(id) => Some(id),
            crate::panes::Key::Agent(_) => None,
        });
        let beside: Vec<_> = beside.collect();
        for id in open.into_iter().chain(beside) {
            self.tell_read(&id);
        }
    }

    /// The user has read what is new in a thread.
    pub(crate) fn tell_read(&mut self, id: &ThreadId) {
        let mut threads = self.threads.iter();
        let Some(at) = threads.position(|t| t.id == *id && t.unread_at.is_some()) else {
            return;
        };
        let env = self.env_of_project(&self.threads[at].project_id);
        let thread_id = id.clone();
        if env.connected() && env.dispatch(Request::MarkRead { thread_id }).is_some() {
            // Asked once; the server's word follows.
            self.threads[at].unread_at = None;
        }
    }

    pub(crate) fn next_needing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.next_below(window, cx) {
            return;
        }
        // Those had their turn.
        let below = self.waiting_subs();
        let threads = &self.threads;
        let done = |t: &&Thread| t.archived || t.settled_at.is_some();
        // A sub-thread reports to the chat above it: what is new there is a bold title, no more.
        let news = |t: &&Thread| t.unread_at.is_some() && !done(t) && !is_worker(t);
        let unread = threads.iter().filter(news);
        let mut unread: Vec<&Thread> = unread.collect();
        unread.sort_by_key(|t| t.unread_at);
        let unread: Vec<ThreadId> = unread.into_iter().map(|t| t.id.clone()).collect();
        let asks = |t: &&Thread| {
            t.status == ThreadStatus::NeedsYou || !t.archived && self.goal_asks(&t.id)
        };
        let mut all: Vec<&Thread> = threads.iter().filter(asks).collect();
        all.sort_by_key(|t| t.updated_at);
        // Round the main threads, each with the one in it that waits longest.
        let (nav, mut needs, mut first) = (self.nav(), Vec::new(), HashMap::new());
        for t in all {
            let main = nav.main(&t.id).map_or(&t.id, |main| &main.id).clone();
            first.entry(main.clone()).or_insert_with(|| {
                needs.push(main);
                t.id.clone()
            });
        }
        let open = self.selected.as_ref().filter(|_| self.view == View::Chat);
        match next_up(&needs, &unread, open) {
            Some(id) => self.go_to_ask(first.get(&id).unwrap_or(&id), window, cx),
            // Round again.
            None if !below.is_empty() && self.view == View::Chat => {
                self.go_to_ask(&below[0], window, cx);
            }
            None => {
                let note = Notification::info("No other thread needs you");
                window.push_notification(note, cx);
            }
        }
    }

    // The queue.

    /// A thread's queued prompts as chips, in the order they go: click one to edit it.
    pub(crate) fn render_queued(&self, id: &ThreadId, cx: &mut Context<Self>) -> Option<Div> {
        let list = self.queued.get(id).filter(|l| !l.is_empty())?;
        let busy = self
            .threads
            .iter()
            .find(|t| &t.id == id)
            .filter(|t| t.status != ThreadStatus::Idle);
        let mut chips = Vec::with_capacity(list.len());
        // The chat shows it already.
        let above = self.first_waiting().filter(|p| &p.thread_id == id);
        let skip = above.is_some() as usize;
        for (i, p) in list.iter().enumerate().skip(skip) {
            let editing = self.flow.editing.as_ref();
            chips.push(
                match editing.filter(|(e, _)| e.id == p.id && &e.thread_id == id) {
                    Some((_, input)) => self.render_queue_edit(input, cx),
                    None => {
                        let before = i.checked_sub(1).filter(|i| *i >= skip);
                        let before = before.map(|i| list[i].id);
                        self.render_queue_chip(p, before, busy, cx)
                    }
                },
            );
        }
        if chips.is_empty() {
            return None;
        }
        // All its rounds are one turn, so they wait for its end.
        let after = self.goal_works(id).then(|| {
            div()
                .text_size(px(crate::theme::text::SM))
                .text_color(crate::theme::palette(cx).muted_fg)
                .child("After the goal")
        });
        Some(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(4.))
                .children(after)
                .children(chips),
        )
    }

    fn render_queue_chip(
        &self,
        p: &QueuedPrompt,
        before: Option<i64>,
        busy: Option<&Thread>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = crate::theme::palette(cx);
        let (files, text) = split_attachments(&p.text);
        // A sub-thread's report waits under its heading, as the chat shows it.
        let text = match ChildReport::parse(&p.text) {
            Some(report) => report.heading(),
            None => brief(&text),
        };
        let first = text.lines().next().unwrap_or_default();
        let mut label: String = first.chars().take(48).collect();
        let cut = label.len() < text.len();
        if !files.is_empty() {
            let s = if files.len() == 1 { "" } else { "s" };
            label = format!("{label} +{} file{s}", files.len());
        }
        let label = if cut { format!("{label}…") } else { label };
        let button = |name: &'static str, glyph: &str, tip: &'static str| {
            Button::new((name, p.id as u64))
                .ghost()
                .xsmall()
                .icon(icon(glyph))
                .tooltip(tip)
        };
        // A slash command only runs between turns.
        let now = match busy {
            Some(_) if p.text.starts_with('/') => None,
            Some(t) if !t.provider.steers() && !self.goal_works(&t.id) => {
                Some("Stop the turn and send now")
            }
            _ => Some("Send now"),
        };
        let (thread_id, id) = (p.thread_id.clone(), p.id);
        let fire = |make: fn(ThreadId, i64, Option<i64>) -> Request| {
            let thread_id = thread_id.clone();
            cx.listener(move |app: &mut Self, _: &ClickEvent, _, cx| {
                app.fire(make(thread_id.clone(), id, before), cx)
            })
        };
        let send = now.map(|tip| {
            let send = fire(|thread_id, id, _| Request::SendQueuedNow { thread_id, id });
            button("queued-now", "corner-down-right", tip).on_click(send)
        });
        let earlier = before.map(|_| {
            let earlier = fire(|thread_id, id, before| Request::MoveQueuedPrompt {
                thread_id,
                id,
                before,
            });
            button("queued-up", "arrow-left", "Move earlier").on_click(earlier)
        });
        let cancel = fire(|thread_id, id, _| Request::CancelQueuedPrompt { thread_id, id });
        let edit = p.clone();
        div()
            .flex()
            .items_center()
            .max_w(px(360.))
            .rounded(px(8.))
            .border_1()
            .border_color(pal.border)
            .bg(pal.card)
            .child(
                Button::new(("queued", p.id as u64))
                    .ghost()
                    .xsmall()
                    .icon(icon("list-end"))
                    .label(label)
                    // What an agent or an automation sent keeps its words.
                    .when(p.user, |b| {
                        b.tooltip("Edit queued prompt").on_click(cx.listener(
                            move |app, _, window, cx| app.edit_queued(edit.clone(), window, cx),
                        ))
                    }),
            )
            .children(earlier)
            .children(send)
            .child(button("queued-x", "x", "Cancel queued prompt").on_click(cancel))
            .into_any_element()
    }

    /// The field in place of the chip of the prompt being edited.
    fn render_queue_edit(
        &self,
        input: &Entity<TextareaState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = crate::theme::palette(cx);
        let mut area = Textarea::new(input).appearance(false).bordered(false);
        if let Some((p, _)) = &self.flow.editing {
            let (app, to) = (cx.entity(), MessageTo::Thread(p.thread_id.clone()));
            area = area.on_paste(move |item, _, cx| {
                if let Some(text) = item.text() {
                    app.update(cx, |app, _| app.remember_paste(&to, text));
                }
                false
            });
        }
        div()
            .flex()
            .items_center()
            .gap(px(2.))
            .w_full()
            .px(px(4.))
            .rounded(px(8.))
            .border_1()
            .border_color(pal.border)
            .bg(pal.card)
            .on_action(cx.listener(|app, _: &Escape, window, cx| {
                if let Some((p, _)) = app.flow.editing.take() {
                    app.focus_box(&MessageTo::Thread(p.thread_id), window, cx);
                }
                cx.notify();
            }))
            .child(div().flex_1().min_w_0().child(area))
            .child(
                Button::new("queued-save")
                    .ghost()
                    .xsmall()
                    .icon(icon("check"))
                    .tooltip("Save")
                    .on_click(cx.listener(|app, _, window, cx| app.save_queued(window, cx))),
            )
            .child(
                Button::new("queued-leave")
                    .ghost()
                    .xsmall()
                    .icon(icon("x"))
                    .tooltip("Leave it as it was")
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.flow.editing = None;
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    pub(crate) fn edit_queued(
        &mut self,
        p: QueuedPrompt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = typed_in(&p).0;
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .submit_on_enter(true)
                .default_value(text)
        });
        cx.subscribe_at(&input, window, |app, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { shift: false, .. } = ev {
                app.save_queued(window, cx);
            }
        })
        .detach();
        input.update(cx, |i, cx| i.focus(window, cx));
        self.flow.editing = Some((p, input));
        cx.notify();
    }

    pub(crate) fn save_queued(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((p, input)) = &self.flow.editing else {
            return;
        };
        let text = input.read(cx).value().trim().to_owned();
        let (was, comments) = typed_in(p);
        if text.is_empty() && comments.is_empty() {
            return;
        }
        let same = text == was;
        let text = join(&text, &comments);
        let p = p.clone();
        self.flow.editing = None;
        self.focus_box(&MessageTo::Thread(p.thread_id.clone()), window, cx);
        cx.notify();
        if same {
            return;
        }
        self.tell_pasted(&MessageTo::Thread(p.thread_id.clone()), cx);
        let req = Request::EditQueuedPrompt {
            thread_id: p.thread_id.clone(),
            id: p.id,
            text: text.clone(),
        };
        let lost = crate::unsent::message(p.thread_id, text);
        self.request_in(req, window, cx, move |app, reply, window, cx| match reply {
            Some(Ok(_)) => {}
            // It went out meanwhile: what was written is not lost.
            other => {
                app.on_reply(other, cx);
                app.restore(lost, window, cx);
            }
        });
    }

    /// The queue of `id` changed. A prompt that went out while it was edited leaves the edit in
    /// the message box.
    pub(crate) fn queue_changed(
        &mut self,
        id: ThreadId,
        prompts: Vec<QueuedPrompt>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let gone = |p: &QueuedPrompt| p.thread_id == id && !prompts.iter().any(|q| q.id == p.id);
        if self.flow.editing.as_ref().is_some_and(|(p, _)| gone(p))
            && let Some((p, input)) = self.flow.editing.take()
        {
            let text = input.read(cx).value().to_string();
            if text.trim() != typed_in(&p).0.trim() {
                self.restore(crate::unsent::message(id.clone(), text), window, cx);
            }
        }
        if prompts.is_empty() {
            self.queued.remove(&id);
        } else {
            self.queued.insert(id, prompts);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::msgbox::Seat;
    use bunshn_protocol::{MessageTo, QueuedPrompt, Request, Role, ThreadId, ThreadStatus, Unsent};
    use gpui_kit::{App, AppContext as _, TestAppContext, Window};

    use super::{Busy, busy_send, next_up, side_question};
    use crate::BunshnApp;
    use crate::drawn::{app, project, working};
    use crate::timeline::Item;

    fn tid(id: &str) -> ThreadId {
        ThreadId(id.into())
    }

    #[test]
    fn what_enter_does_follows_the_setting_the_key_and_the_harness() {
        use bunshn_protocol::Provider;
        let mut t = working(1);
        t.provider = Provider::Codex;
        assert_eq!(busy_send(&t, false, false, false), Busy::Queue);
        assert_eq!(busy_send(&t, false, false, true), Busy::Steer);
        assert_eq!(busy_send(&t, false, true, false), Busy::Steer);
        assert_eq!(busy_send(&t, false, true, true), Busy::Queue);
        t.provider = Provider::Grok;
        assert_eq!(busy_send(&t, false, true, false), Busy::StopAndSend);
        assert_eq!(busy_send(&t, false, false, false), Busy::Queue);
        // Its goal takes the message without being stopped.
        assert_eq!(busy_send(&t, true, true, false), Busy::Steer);
        assert_eq!(busy_send(&t, true, false, false), Busy::Queue);
    }

    #[test]
    fn a_side_chat_on_grok_says_what_holds_it() {
        use bunshn_protocol::{PermissionMode, Provider};
        let mut t = working(1);
        assert_eq!(super::side_label(&t), "Side chat");
        t.provider = Provider::Grok;
        t.permission_mode = PermissionMode::Plan;
        assert_eq!(super::side_label(&t), "Side chat in Plan mode");
        t.permission_mode = PermissionMode::Default;
        assert_eq!(super::side_label(&t), "Side chat that can change files");
    }

    #[test]
    fn side_questions_are_told_from_other_prompts() {
        assert_eq!(side_question("/btw why?"), Some("why?"));
        assert_eq!(side_question(" /side\nwhy?\nnow "), Some("why?\nnow"));
        assert_eq!(side_question("/btw"), Some(""));
        assert_eq!(side_question("/btwx why?"), None);
        assert_eq!(side_question("ask /btw"), None);
    }

    #[test]
    fn the_shortcut_goes_round_what_needs_the_user_first() {
        let (needs, unread) = ([tid("a"), tid("b")], [tid("c")]);
        let next = |open: &str| next_up(&needs, &unread, Some(&tid(open))).unwrap().0;
        assert_eq!(next("x"), "a");
        assert_eq!(next("a"), "b");
        assert_eq!(next("b"), "c");
        assert_eq!(next("c"), "a");
        assert_eq!(next_up(&[tid("a")], &[], Some(&tid("a"))), None);
        assert_eq!(next_up(&[], &[], None), None);
    }

    #[gpui_kit::test]
    fn a_thread_that_finished_before_this_start_is_next_and_then_read(cx: &mut TestAppContext) {
        let (app, cx) = app(cx);
        let (cmds, asked) = async_channel::unbounded();
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.envs[0].cmds = cmds;
            app.envs[0].status = crate::net::Status::Connected;
            app.put_project(env.clone(), project("p", "t1"));
            // As the server lists them at a start.
            let mut threads: Vec<_> = (1..5).map(working).collect();
            threads
                .iter_mut()
                .for_each(|t| t.status = ThreadStatus::Idle);
            (threads[1].unread_at, threads[2].unread_at) = (Some(20), Some(10));
            (threads[3].unread_at, threads[3].settled_at) = (Some(1), Some(2));
            app.threads = threads;
            app.select(ThreadId("t1".into()), window, cx);
            for next in ["t3", "t2"] {
                app.next_needing(window, cx);
                app.mark_read(window, cx);
                app.mark_read(window, cx);
                assert_eq!(app.selected.as_ref().unwrap().0, next);
            }
        });
        let asked = std::iter::from_fn(|| asked.try_recv().ok().map(|c| c.req));
        let read = asked.filter_map(|r| match r {
            Request::MarkRead { thread_id } => Some(thread_id.0),
            _ => None,
        });
        assert_eq!(read.collect::<Vec<_>>(), ["t3", "t2"]);
    }

    #[gpui_kit::test]
    fn a_thread_is_not_read_while_another_window_is_in_front(cx: &mut TestAppContext) {
        let (app, cx) = app(cx);
        let (cmds, asked) = async_channel::unbounded();
        let read = || {
            let all = std::iter::from_fn(|| asked.try_recv().ok());
            // Never answered, but not lost.
            let read = |c: crate::net::Cmd| {
                std::mem::forget(c.reply);
                matches!(c.req, Request::MarkRead { .. })
            };
            all.filter_map(|c| read(c).then_some(())).count()
        };
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.envs[0].cmds = cmds;
            app.envs[0].status = crate::net::Status::Connected;
            app.put_project(env, project("p", "t1"));
            app.threads = vec![working(1)];
            app.select(ThreadId("t1".into()), window, cx);
        });
        cx.deactivate_window();
        // It finishes behind the browser, and the window is drawn with that.
        app.update(cx, |app, cx| {
            app.threads[0].status = ThreadStatus::Idle;
            app.threads[0].unread_at = Some(5);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(read(), 0);
        // Beside it, a tool in a window of Bunshn's own is in front.
        cx.update(|_, cx| {
            use crate::windows;
            windows::install(Default::default(), |_, _| {}, cx);
            let options = crate::chrome::window_options();
            let empty = |_: &mut Window, cx: &mut App| cx.new(|_| gpui_kit::EmptyView);
            let tool = windows::open("tool", None, options, cx, empty).unwrap();
            let _ = tool.update(cx, |_, window, _| window.activate_window());
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(read(), 1);
    }

    #[gpui_kit::test]
    fn up_and_down_walk_the_prompts_and_leave_a_draft(cx: &mut TestAppContext) {
        let (app, cx) = app(cx);
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, project("p", "t1"));
            app.threads = vec![working(1)];
            let to = MessageTo::Thread(app.threads[0].id.clone());
            app.selected = Some(app.threads[0].id.clone());
            app.unsent.to = Some(to.clone());
            let said = |role, text: &str| Item::message(role, text.into(), 0);
            app.tl.items = vec![
                said(Role::User, "one"),
                said(Role::Assistant, "reply"),
                said(Role::User, "[Bunshn] A timer went off."),
                said(Role::User, "two"),
                said(Role::User, "two"),
            ];
            let typed = |app: &BunshnApp, cx: &App| app.input.read(cx).value().to_string();
            assert!(
                !app.recall(&Seat::Main, false, window, cx),
                "nothing to go forward from"
            );
            let mut walk = |older| {
                assert!(app.recall(&Seat::Main, older, window, cx));
                typed(app, cx)
            };
            assert_eq!([walk(true), walk(true), walk(true)], ["two", "one", "one"]);
            assert_eq!([walk(false), walk(false)], ["two", ""]);

            // A draft, also one made from a recalled prompt, is the user's.
            let draft = |text: &str| Unsent {
                text: text.into(),
                ..Unsent::nothing(to.clone())
            };
            app.put_typed(draft("mine"), window, cx);
            assert!(!app.recall(&Seat::Main, true, window, cx));
            app.put_typed(draft(""), window, cx);
            assert!(app.recall(&Seat::Main, true, window, cx));
            let file = bunshn_protocol::UnsentFile {
                at: bunshn_protocol::FileAt::Upload("one".into()),
                name: "a.txt".into(),
                size: 1,
            };
            let files = vec![file];
            let attached = Unsent {
                files: files.clone(),
                ..draft("")
            };
            app.put_typed(attached, window, cx);
            assert!(!app.recall(&Seat::Main, true, window, cx));
            assert_eq!(app.typed(&to, cx).files, files);
            app.put_typed(draft("two and more"), window, cx);
            assert!(
                !app.recall(&Seat::Main, true, window, cx)
                    && !app.recall(&Seat::Main, false, window, cx)
            );
            assert_eq!(typed(app, cx), "two and more");
        });
    }

    #[gpui_kit::test]
    fn an_edit_of_a_prompt_that_went_out_is_kept(cx: &mut TestAppContext) {
        let (app, cx) = app(cx);
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, project("p", "t1"));
            app.threads = vec![working(1)];
            let id = app.threads[0].id.clone();
            app.selected = Some(id.clone());
            app.unsent.to = Some(MessageTo::Thread(id.clone()));
            let p = QueuedPrompt {
                thread_id: id.clone(),
                id: 7,
                text: "old".into(),
                user: true,
            };
            app.queue_changed(id.clone(), vec![p.clone()], window, cx);
            app.edit_queued(p, window, cx);
            let input = app.flow.editing.as_ref().unwrap().1.clone();
            input.update(cx, |i, cx| i.set_value("new words", window, cx));
            app.queue_changed(id, Vec::new(), window, cx);
            assert!(app.flow.editing.is_none() && app.queued.is_empty());
            assert_eq!(app.input.read(cx).value(), "new words");
        });
    }

    /// A prompt with a comment on a line of a diff.
    fn commented(typed: &str) -> (String, bunshn_client::review::Comment) {
        use bunshn_client::review::{Comment, join};
        let mut c = Comment::new("a.rs", 1..=1, false, vec!["+code".into()]);
        c.text = "Why?".into();
        (join(typed, std::slice::from_ref(&c)), c)
    }

    #[gpui_kit::test]
    fn earlier_prompts_come_without_their_comments_and_leave_waiting_ones(cx: &mut TestAppContext) {
        let (app, cx) = app(cx);
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, project("p", "t1"));
            app.threads = vec![working(1)];
            let to = MessageTo::Thread(app.threads[0].id.clone());
            app.selected = Some(app.threads[0].id.clone());
            app.unsent.to = Some(to.clone());
            let (said, c) = commented("two");
            let sent = |text: &str| Item::message(Role::User, text.into(), 0);
            app.tl.items = vec![sent("one"), sent(&said), sent(&commented("").0)];
            let typed = |app: &BunshnApp, cx: &App| app.input.read(cx).value().to_string();
            for want in ["two", "one"] {
                assert!(app.recall(&Seat::Main, true, window, cx));
                assert_eq!(typed(app, cx), want);
                assert!(app.review.of(&to).is_empty());
            }
            app.put_typed(Unsent::nothing(to.clone()), window, cx);
            app.review.put(&to, vec![c.clone()]);
            assert!(!app.recall(&Seat::Main, true, window, cx));
            assert_eq!(app.review.of(&to), [c]);
        });
    }

    #[gpui_kit::test]
    fn files_go_with_a_steer_and_a_question_aside(cx: &mut TestAppContext) {
        use bunshn_protocol::{ChildOf, FileAt, Request, UnsentFile};
        let (app, cx) = app(cx);
        let (cmds, asked) = async_channel::unbounded::<crate::net::Cmd>();
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.envs[0].status = crate::net::Status::Connected;
            app.envs[0].cmds = cmds;
            app.put_project(env, project("p", "t1"));
            app.threads = vec![working(1)];
            let id = app.threads[0].id.clone();
            let to = MessageTo::Thread(id.clone());
            app.selected = Some(id.clone());
            app.unsent.to = Some(to.clone());
            let mut sent = |text: &str| {
                let file = UnsentFile {
                    at: FileAt::Upload("one".into()),
                    name: "a.txt".into(),
                    size: 1,
                };
                let u = Unsent {
                    text: text.into(),
                    files: vec![file],
                    ..Unsent::nothing(to.clone())
                };
                app.put_typed(u, window, cx);
                app.send_as(true, window, cx);
                assert!(app.typed(&to, cx).is_empty());
                let all = std::iter::from_fn(|| asked.try_recv().ok());
                let reqs = all.map(|c| {
                    std::mem::forget(c.reply);
                    c.req
                });
                reqs.filter(|r| !matches!(r, Request::SetUnsent(_)))
                    .collect::<Vec<_>>()
            };
            let steer = Request::SteerPrompt {
                thread_id: id.clone(),
                text: "go left".into(),
                files: vec!["one".into()],
            };
            assert_eq!(sent("go left"), [steer]);
            let aside = sent("/btw why?");
            let [Request::StartWithFiles { files, start }] = &aside[..] else {
                panic!("{aside:?}")
            };
            assert_eq!(
                (&files[..], &*start.text),
                (&["one".to_owned()][..], "why?")
            );
            assert_eq!(start.to, MessageTo::Child(ChildOf::Side(id)));
        });
    }

    #[gpui_kit::test]
    fn a_queued_prompt_is_edited_without_its_comments_in_sight(cx: &mut TestAppContext) {
        let (app, cx) = app(cx);
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, project("p", "t1"));
            app.threads = vec![working(1)];
            let id = app.threads[0].id.clone();
            app.selected = Some(id.clone());
            app.unsent.to = Some(MessageTo::Thread(id.clone()));
            let (text, c) = commented("old");
            let p = QueuedPrompt {
                thread_id: id.clone(),
                id: 7,
                text,
                user: true,
            };
            assert_eq!(super::typed_in(&p), ("old".into(), vec![c]));
            app.queue_changed(id.clone(), vec![p.clone()], window, cx);
            app.edit_queued(p, window, cx);
            let input = app.flow.editing.as_ref().unwrap().1.clone();
            assert_eq!(input.read(cx).value(), "old");
            // It goes out as it was: nothing comes back to the message box.
            app.queue_changed(id, Vec::new(), window, cx);
            assert_eq!(app.input.read(cx).value(), "");
        });
    }
}
