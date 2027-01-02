//! What waits for the user below the open thread: which requests there are, and the permission that
//! is read and answered above the message box. A question is answered in the Sub-threads tool, and
//! has a line there (`active.rs`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use bunshn_client::asks::{Asked, QUIET, Reading, Tree, line_up, waited, waits};
use bunshn_client::nav::Nav;
use bunshn_client::words::{one_line, permit, shorten};
use bunshn_protocol::{
    Approval, ApprovalDecision, ApprovalId, Event, Message, MessageTo, Request, Response, Thread,
    ThreadId, Unsent,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    scroll::{ScrollableMask, Scrollbar, ScrollbarMode},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::ask::Cards;
use crate::env::EnvId;
use crate::net::Reply;
use crate::sidebar::{icon, spinner};
use crate::theme::{Palette, palette, text};
use crate::timeline::{ApprovalItem, Item, TimelineState, now_ms};
use crate::windows::KeepWindow as _;
use crate::{BunshnApp, View};

#[derive(Default)]
pub(crate) struct Below {
    /// What each thread asks that waits below the open one.
    asks: HashMap<ThreadId, Asks>,
    /// Of the last request for that.
    token: u64,
    pub open: Option<Open>,
    /// The sub-thread that the user went to last, for what it asks.
    at: Option<ThreadId>,
    /// When the last answer was given on a card or in the strip, the strip's request went away, or
    /// another device changed what is filled in on a card:
    /// what is under the pointer now was not there before.
    pub(crate) moved: Option<Instant>,
    /// Where the request above the message box stands.
    pub(crate) cards: Rc<RefCell<Cards>>,
}

#[derive(Default)]
struct Asks {
    /// Oldest first. In full they are kept only while they are read.
    list: Vec<Line>,
    /// The server has said it.
    known: bool,
    /// It is asked for, with this token.
    asked: Option<u64>,
}

/// One request in a line.
#[derive(Clone)]
pub(crate) struct Line {
    pub id: ApprovalId,
    pub what: String,
    pub command: bool,
    /// It has an answer to think about: no permission.
    pub question: bool,
}

/// The request that is read above the message box.
pub(crate) struct Open {
    /// The thread it was opened in.
    of: ThreadId,
    read: Reading,
    /// Its card, once it is loaded.
    pub tl: TimelineState,
    /// "Or say what to do instead".
    say: Option<Entity<InputState>>,
    /// Its answer is on the way.
    sent: bool,
    scroll: ScrollHandle,
}

impl Open {
    fn new(of: ThreadId, read: Reading) -> Self {
        Self {
            of,
            read,
            tl: TimelineState::default(),
            say: None,
            sent: false,
            scroll: ScrollHandle::new(),
        }
    }

    /// The server said all that its thread asks.
    fn loaded(&mut self, all: &[Approval], before: &[Message]) {
        if !self.read.unread() {
            return;
        }
        self.read.loaded(all, Instant::now());
        if let Some(a) = self.read.ask.as_ref().filter(|_| self.tl.items.is_empty()) {
            // With what the agent said, which its card quotes.
            let said = |m: &Message| Item::message(m.role, m.text.clone(), 0);
            self.tl.items = before.iter().map(said).collect();
            self.tl
                .items
                .push(Item::Approval(ApprovalItem::from(a.clone())));
        }
    }
}

/// A request as one line: the question, the command, or what else it is about.
fn line(a: &Approval, root: &str) -> Line {
    let (what, command) = match a.questions.first() {
        Some(q) => (one_line(&q.question), false),
        None => {
            let p = permit(
                &a.tool_name,
                &a.input_summary,
                &a.input_json,
                &str::to_owned,
            );
            let what = one_line(&shorten(&a.input_summary, root));
            let what = if what.is_empty() { p.title } else { what };
            (what, p.glyph == "terminal")
        }
    };
    Line {
        id: a.approval_id.clone(),
        what: what.chars().take(200).collect(),
        command,
        question: !a.questions.is_empty(),
    }
}

/// An amber ring: threads below this one ask, not it.
pub(crate) fn ring(pal: &Palette) -> Div {
    div()
        .flex_none()
        .size(px(9.))
        .rounded_full()
        .border_2()
        .border_color(pal.warning_fg)
}

/// The names from the top down to the thread that asks, which is last and is cut last.
pub(crate) fn way(path: &[String], pal: &Palette) -> Div {
    let (last, above) = path.split_last().map_or(("", &[][..]), |(l, a)| (l, a));
    let mut out = div().flex().items_center().gap(px(5.)).min_w_0();
    for name in above {
        out = out
            .child(
                div()
                    .min_w(px(24.))
                    .flex_shrink(1000.)
                    .truncate()
                    .text_color(pal.muted_fg)
                    .child(name.clone()),
            )
            .child(
                icon("chevron-right")
                    .with_size(gpui_kit::component::Size::Size(px(crate::theme::glyph::SM)))
                    .text_color(pal.muted_fg),
            );
    }
    out.child(
        div()
            .min_w(px(24.))
            .flex_shrink(1.)
            .truncate()
            .font_weight(FontWeight::MEDIUM)
            .child(last.to_owned()),
    )
}

impl BunshnApp {
    /// The thread of the request above the message box and its card, while that can be answered.
    pub(crate) fn card_below(&self) -> Option<(&ThreadId, &TimelineState)> {
        let open = self.below.open.as_ref();
        let open = open.filter(|o| o.read.over.is_none())?;
        Some((&open.read.thread, &open.tl))
    }

    /// Which threads the navigation lists, and what is below each.
    pub(crate) fn nav(&self) -> Nav<'_> {
        self.threads.nav(&self.projects, false)
    }

    /// The names down to a thread; only those below `from`, if it is above it.
    pub(crate) fn way_to(&self, id: &ThreadId, from: Option<&ThreadId>) -> Vec<String> {
        Tree::new(&self.threads).path(id, from, &self.projects)
    }

    /// The requests below a thread, the oldest first.
    pub(crate) fn asks_below(&self, id: &ThreadId) -> Vec<Asked> {
        // Most of the time there is none.
        if !self.threads.iter().any(waits) {
            return Vec::new();
        }
        let mut out: Vec<Asked> = Vec::new();
        for t in self.nav().waiting(id) {
            match self.below.asks.get(&t.id).filter(|a| a.known) {
                Some(asks) => {
                    out.extend(asks.list.iter().map(|l| (t.id.clone(), Some(l.id.clone()))))
                }
                None => out.push((t.id.clone(), None)),
            }
        }
        line_up(&mut out);
        out
    }

    /// The requests below the open thread.
    fn asks_here(&self) -> Vec<Asked> {
        let open = self.selected.as_ref();
        open.map_or_else(Vec::new, |id| self.asks_below(id))
    }

    /// The thread's panel is in sight, and the user did not scroll away from what it asks there.
    fn asks_beside(&self, id: &ThreadId, cx: &App) -> bool {
        let pane = self.kids.panes.of(id);
        self.kid_beside(id, cx) && pane.is_none_or(|p| !p.cards.borrow().away)
    }

    /// Those that the strip shows: a panel in sight has its own.
    fn asks_strip(&self, cx: &App) -> Vec<Asked> {
        let mut out = self.asks_here();
        out.retain(|(id, _)| !self.asks_beside(id, cx));
        out
    }

    /// Something below the open chat asks, and no panel in sight shows it.
    pub(crate) fn asks_unseen(&self, cx: &App) -> bool {
        !self.asks_strip(cx).is_empty()
    }

    fn line_of(&self, (thread, id): &Asked) -> Option<&Line> {
        let all = &self.below.asks.get(thread)?.list;
        all.iter().find(|l| Some(&l.id) == id.as_ref())
    }

    /// The permissions that the strip shows, each with its buttons.
    fn permits(&self, cx: &App) -> Vec<Asked> {
        let mut out = self.asks_strip(cx);
        out.retain(|a| self.line_of(a).is_some_and(|l| !l.question));
        out
    }

    /// A permission is on show above the message box.
    fn permit_shown(&self, cx: &App) -> bool {
        let open = self.below.open.as_ref();
        open.is_some_and(|o| {
            Some(&o.of) == self.selected.as_ref() && !self.asks_beside(&o.read.thread, cx)
        })
    }

    /// The threads that ask something else, or what is not known yet, in the order in which they
    /// began to: they have one line. So have the permissions while none is on show.
    pub(crate) fn asking(&self, cx: &App) -> Vec<ThreadId> {
        let shown = self.permit_shown(cx);
        let mut out: Vec<ThreadId> = Vec::new();
        for a in self.asks_strip(cx) {
            let line = self.line_of(&a);
            if (!shown || line.is_none_or(|l| l.question)) && !out.contains(&a.0) {
                out.push(a.0);
            }
        }
        out
    }

    /// The threads that wait below the open one, in the order in which they began to.
    pub(crate) fn waiting_here(&self) -> Vec<ThreadId> {
        let mut out: Vec<ThreadId> = Vec::new();
        for (id, _) in self.asks_here() {
            if !out.contains(&id) {
                out.push(id);
            }
        }
        out
    }

    /// The oldest request of a thread below the open one, for its row.
    pub(crate) fn first_line(&self, id: &ThreadId) -> Option<&Line> {
        self.below.asks.get(id)?.list.first()
    }

    /// The oldest question of a thread below the open one.
    pub(crate) fn question_of(&self, id: &ThreadId) -> Option<&Line> {
        let mut all = self.below.asks.get(id)?.list.iter();
        all.find(|l| l.question)
    }

    /// Ask the server what the threads below the open one want, where that is not known.
    pub(crate) fn below_sync(&mut self, cx: &mut Context<Self>) {
        let selected = self.selected.as_ref();
        self.below.open.take_if(|o| Some(&o.of) != selected);
        let read = self.below.open.as_ref();
        let read = read.filter(|o| o.read.unread());
        let mut need: Vec<ThreadId> = read.map(|o| o.read.thread.clone()).into_iter().collect();
        if let Some(id) = selected
            && self.threads.iter().any(waits)
        {
            let its = self.nav().waiting(id);
            need.extend(its.into_iter().map(|t| t.id.clone()));
        }
        self.below.asks.retain(|id, _| need.contains(id));
        for id in need {
            let on = (self.threads.iter())
                .find(|t| t.id == id)
                .is_some_and(|t| self.env_of_project(&t.project_id).connected());
            let asks = self.below.asks.entry(id.clone()).or_default();
            if !on || asks.asked.is_some() {
                continue;
            }
            self.below.token += 1;
            let token = self.below.token;
            asks.asked = Some(token);
            let req = Request::GetTimelinePage {
                thread_id: id.clone(),
                before: None,
                limit: 1,
            };
            self.request(req, cx, move |app, reply, cx| {
                app.below_said(&id, token, reply, cx)
            });
        }
    }

    fn below_said(
        &mut self,
        id: &ThreadId,
        token: u64,
        reply: Option<Reply>,
        cx: &mut Context<Self>,
    ) {
        let thread = self.threads.iter().find(|t| t.id == *id);
        let root = thread.map(|t| self.thread_dir(t)).unwrap_or_default();
        let asks = self.below.asks.get_mut(id);
        // Something has happened since: another reply is on its way.
        let Some(asks) = asks.filter(|a| a.asked == Some(token)) else {
            return;
        };
        let open = self.below.open.as_mut();
        let open = open.filter(|o| o.read.thread == *id);
        match reply {
            Some(Ok(Response::TimelinePage { timeline, .. })) => {
                asks.list = timeline.approvals.iter().map(|a| line(a, &root)).collect();
                asks.list.sort_by(|a, b| a.id.0.cmp(&b.id.0));
                asks.known = true;
                if let Some(open) = open {
                    open.loaded(&timeline.approvals, &timeline.messages);
                    Self::after_quiet(cx);
                }
            }
            // The next event asks again.
            Some(other) => {
                asks.asked = None;
                if let Some(open) = open {
                    open.read.why = other.err().unwrap_or_else(|| "Unexpected answer".into());
                }
            }
            // The connection dropped; the reconnect asks again.
            None => asks.asked = None,
        }
        cx.notify();
    }

    /// Something happened on a server. `below_sync` then asks for what is not known any more.
    pub(crate) fn below_hears(&mut self, ev: &Event) {
        if let Some(open) = &mut self.below.open
            // What comes of our own answer is said in its reply.
            && !open.sent
        {
            open.read.hear(ev);
        }
        let asks = &mut self.below.asks;
        match ev {
            Event::ApprovalRequested { thread_id, .. } | Event::QuestionAsked { thread_id, .. } => {
                if let Some(a) = asks.get_mut(thread_id) {
                    a.asked = None;
                }
            }
            Event::ApprovalResolved {
                thread_id,
                approval_id,
                ..
            } => {
                self.asked.pages.remove(approval_id);
                if let Some(a) = asks.get_mut(thread_id) {
                    a.list.retain(|l| l.id != *approval_id);
                    a.asked = None;
                }
            }
            Event::TurnCompleted { thread_id, .. } | Event::ThreadDeleted { thread_id } => {
                asks.remove(thread_id);
            }
            _ => {}
        }
    }

    /// The connection to an environment went or came: what it asks is to be said again.
    pub(crate) fn below_unknown(&mut self, env: &EnvId) {
        let its = |id: &ThreadId| {
            let t = self.threads.iter().find(|t| t.id == *id);
            t.is_none_or(|t| self.env_of_project(&t.project_id).cfg.id == *env)
        };
        let gone: Vec<ThreadId> = self
            .below
            .asks
            .keys()
            .filter(|id| its(id))
            .cloned()
            .collect();
        let read = self.below.open.as_ref().map(|o| its(&o.read.thread));
        for id in gone {
            if let Some(a) = self.below.asks.get_mut(&id) {
                a.asked = None;
            }
        }
        if let Some(open) = self.below.open.as_mut().filter(|_| read == Some(true)) {
            open.read.stale();
        }
    }

    /// Read a request above the message box.
    fn show_ask(&mut self, asked: Asked, cx: &mut Context<Self>) {
        let read = Reading::new(asked, Instant::now());
        // An answer on its way may come back.
        let busy = self.below.open.as_ref().is_some_and(|o| o.sent);
        let Some(of) = self.selected.clone().filter(|_| !busy) else {
            return;
        };
        if let Some(a) = self.below.asks.get_mut(&read.thread) {
            a.asked = None;
        }
        self.below.open = Some(Open::new(of, read));
        self.below_sync(cx);
        Self::after_quiet(cx);
        cx.notify();
    }

    /// Draw again when the buttons come on.
    fn after_quiet(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(QUIET).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// The permission above the message box: the one that was read while it still waits, else the
    /// first. What is answered elsewhere goes, unless words were typed for it.
    pub(crate) fn permit_sync(&mut self, cx: &mut Context<Self>) {
        if self.below.open.is_none() && !self.threads.iter().any(waits) {
            return;
        }
        let permits = self.permits(cx);
        if let Some(o) = &self.below.open {
            let typed = o
                .say
                .as_ref()
                .is_some_and(|say| !say.read(cx).value().is_empty());
            if o.sent || typed || o.read.over.is_none() && self.ask_at(&permits).is_some() {
                return;
            }
            self.below.open = None;
            self.moved(cx);
            cx.notify();
        }
        // The oldest: not before the server has said what each of them asks.
        let pending = self.below.asks.values();
        let all = pending.into_iter().all(|a| a.known || a.asked.is_none());
        if let Some(first) = permits.into_iter().next().filter(|_| all) {
            self.show_ask(first, cx);
        }
    }

    fn close_ask(&mut self, cx: &mut Context<Self>) {
        if self.below.open.take_if(|o| !o.sent).is_some() {
            self.moved(cx);
        }
        cx.notify();
    }

    /// No request can be answered for a moment.
    pub(crate) fn moved(&mut self, cx: &mut Context<Self>) {
        self.below.moved = Some(Instant::now());
        Self::after_quiet(cx);
    }

    /// The place in line of the request that is read.
    fn ask_at(&self, line: &[Asked]) -> Option<usize> {
        let r = &self.below.open.as_ref()?.read;
        line.iter().position(|(t, id)| match &r.id {
            Some(_) => *id == r.id,
            None => *t == r.thread,
        })
    }

    fn step_ask(&mut self, back: bool, cx: &mut Context<Self>) {
        let line = self.permits(cx);
        let to = match (self.ask_at(&line), back) {
            // One that is over has no place: the first that waits is next.
            (None, _) => Some(0),
            (Some(at), true) => at.checked_sub(1),
            (Some(at), false) => Some(at + 1),
        };
        if let Some(asked) = to.and_then(|to| line.get(to)) {
            self.show_ask(asked.clone(), cx);
        }
    }

    /// The shortcut for what needs the user: the first sub-thread of the open chat that asks, then
    /// the next. False after the last one.
    pub(crate) fn next_below(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.view != View::Chat {
            return false;
        }
        let line = self.waiting_subs();
        let at = self.below.at.as_ref().filter(|id| self.kid_beside(id, cx));
        let at = at.and_then(|at| line.iter().position(|id| id == at));
        let Some(next) = line.get(at.map_or(0, |at| at + 1)).cloned() else {
            return false;
        };
        self.go_to_ask(&next, window, cx);
        true
    }

    /// Those that wait in the Sub-threads tool beside the open chat.
    pub(crate) fn waiting_subs(&self) -> Vec<ThreadId> {
        let mut out = self.waiting_here();
        if !out.is_empty() {
            let nav = self.nav();
            out.retain(|id| !nav.is_main(id));
        }
        out
    }

    /// Open a thread where it is read: a main thread as the chat, another one in the Sub-threads
    /// tool beside its main thread.
    pub(crate) fn open_sub(&mut self, id: &ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let nav = self.nav();
        let main = nav.main(id).map(|t| t.id.clone());
        let Some(main) = main.filter(|main| main != id) else {
            return self.open_thread(id.clone(), window, cx);
        };
        let open = self.selected.as_ref().filter(|_| self.view == View::Chat);
        let here = open.is_some_and(|open| nav.below(open).iter().any(|(_, t)| t.id == *id));
        if !here {
            self.open_thread(main.clone(), window, cx);
            // Not while dictating.
            if self.selected.as_ref() != Some(&main) {
                return;
            }
        }
        self.open_kid_panel(id.clone(), window, cx);
    }

    /// The same, at what it asks.
    pub(crate) fn go_to_ask(&mut self, id: &ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        self.open_sub(id, window, cx);
        self.below.at = Some(id.clone());
        // Its buttons are where something else was.
        self.moved(cx);
        self.sync_kid_list();
        if let Some(p) = self.kids.panes.of(id) {
            p.list.set_follow_mode(FollowMode::Tail);
            p.list.scroll_to(ListOffset {
                item_ix: p.list.item_count(),
                offset_in_item: px(0.),
            });
        }
    }

    /// Whether the user can have read this request, and its buttons were not another one's just
    /// now.
    pub(crate) fn may_answer(&self, id: &ApprovalId) -> bool {
        let now = Instant::now();
        if self.below.moved.is_some_and(|at| now < at + QUIET) {
            return false;
        }
        let open = self.below.open.as_ref();
        let open = open.filter(|o| o.read.id.as_ref() == Some(id));
        open.is_none_or(|o| !o.sent && o.read.open(now).is_some())
    }

    /// Send the answer to a request, if it may be answered now.
    pub(crate) fn send_answer(&mut self, id: ApprovalId, req: Request, cx: &mut Context<Self>) {
        if !self.may_answer(&id) {
            return;
        }
        if !self.note_answer(&id, cx) {
            return self.fire(req, cx);
        }
        self.request(req, cx, move |app, reply, cx| {
            if !app.answer_said(&id, &reply, cx) {
                app.on_reply(reply, cx);
            }
        });
    }

    /// An answer goes out. True if it is that of the request above the message box.
    fn note_answer(&mut self, id: &ApprovalId, cx: &mut Context<Self>) -> bool {
        self.moved(cx);
        let open = self.below.open.as_mut();
        let open = open.filter(|o| o.read.id.as_ref() == Some(id));
        cx.notify();
        open.map(|o| o.sent = true).is_some()
    }

    /// The server took the answer to the request above the message box, so the next one comes up;
    /// or it did not get it. False if that request is not there any more.
    fn answer_said(
        &mut self,
        id: &ApprovalId,
        reply: &Option<Reply>,
        cx: &mut Context<Self>,
    ) -> bool {
        let open = self.below.open.as_mut();
        let Some(open) = open.filter(|o| o.sent && o.read.id.as_ref() == Some(id)) else {
            return false;
        };
        open.sent = false;
        match reply {
            Some(Ok(_)) => {
                self.below.open = None;
                self.moved(cx);
                // The server's word that it is over may still be on its way.
                let thread = self.below.asks.values_mut();
                thread.for_each(|a| a.list.retain(|l| l.id != *id));
                self.permit_sync(cx);
            }
            failed => {
                open.read.why = match failed {
                    Some(Err(e)) => e.clone(),
                    _ => "Connection lost, this may not have been done".into(),
                };
                // It may be over.
                open.read.stale();
                let thread = open.read.thread.clone();
                if let Some(a) = self.below.asks.get_mut(&thread) {
                    a.asked = None;
                }
                self.below_sync(cx);
            }
        }
        cx.notify();
        true
    }

    /// Deny the request above the message box with what is typed in its field, which stays there if
    /// the server does not get it.
    fn deny_below(&mut self, id: ApprovalId, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.below.open.as_ref();
        let Some(open) = open.filter(|o| o.read.id.as_ref() == Some(&id)) else {
            return;
        };
        let typed = open.say.as_ref().map(|say| say.read(cx).value());
        let typed = typed.unwrap_or_default().trim().to_owned();
        if typed.is_empty() || !self.may_answer(&id) {
            return;
        }
        let to = MessageTo::Thread(open.read.thread.clone());
        self.note_answer(&id, cx);
        let req = Request::AnswerApproval {
            approval_id: id.clone(),
            decision: ApprovalDecision::Deny,
            message: Some(typed.clone()),
        };
        self.request_in(req, window, cx, move |app, reply, window, cx| {
            if app.answer_said(&id, &reply, cx) {
                return;
            }
            // Another thread is open by now: the words go to the one that asked.
            if !matches!(reply, Some(Ok(_))) {
                let text = typed;
                app.on_reply(reply, cx);
                app.restore(
                    Unsent {
                        text,
                        ..Unsent::nothing(to)
                    },
                    window,
                    cx,
                );
            }
        });
    }

    /// Give the request above the message box its field for words.
    pub(crate) fn ensure_say(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let threads = &self.threads;
        let Some(open) = &mut self.below.open else {
            return;
        };
        let (Some(id), Some(a), None) = (&open.read.id, &open.read.ask, &open.say) else {
            return;
        };
        if !a.questions.is_empty() {
            return;
        }
        let its = threads.iter().find(|t| t.id == open.read.thread);
        let name = its.map(bunshn_client::asks::name).unwrap_or_default();
        let says = format!("Or say what \u{201c}{name}\u{201d} should do instead");
        let say = cx.new(|cx| InputState::new(window, cx).placeholder(says));
        let id = id.clone();
        cx.subscribe_at(&say, window, move |app, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev
                && !app.covered(window, cx)
            {
                app.deny_below(id.clone(), window, cx);
            }
        })
        .detach();
        open.say = Some(say);
    }

    /// The permission that is read, at most `max` high.
    pub(crate) fn render_ask_open(&self, max: f32, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.below.open.as_ref().filter(|_| self.permit_shown(cx))?;
        let pal = palette(cx);
        let r = &open.read;
        let line = self.permits(cx);
        let at = self.ask_at(&line);
        let command = at
            .and_then(|at| self.line_of(&line[at]))
            .is_some_and(|l| l.command);
        let thread: Option<&Thread> = self.threads.iter().find(|t| t.id == r.thread);
        let go = r.thread.clone();
        let step = |name: &'static str, back: bool, on: bool, cx: &mut Context<Self>| {
            Button::new(if back { "ask-back" } else { "ask-next" })
                .icon(icon(name))
                .ghost()
                .xsmall()
                .disabled(!on || open.sent)
                .tooltip(if back {
                    "The one before"
                } else {
                    "The next one"
                })
                .on_click(cx.listener(move |app, _, _, cx| app.step_ask(back, cx)))
        };
        let count = line.len();
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .min_h(px(36.))
            .px_3()
            .border_b_1()
            .border_color(pal.border)
            .child(way(&self.way_to(&r.thread, self.selected.as_ref()), &pal))
            .child(
                div()
                    .flex_none()
                    .text_color(pal.muted_fg)
                    .child(if command {
                        "wants to run"
                    } else {
                        "asks first"
                    }),
            )
            .child(div().flex_1())
            .when_some(at.filter(|_| count > 1), |d, at| {
                d.child(step("chevron-left", true, at > 0, cx))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(text::SM))
                            .text_color(pal.muted_fg)
                            .child(format!("{} of {count}", at + 1)),
                    )
                    .child(step("chevron-right", false, at + 1 < count, cx))
            })
            .child(
                Button::new("ask-thread")
                    .debug_selector(|| "ask-thread".into())
                    .label("Open")
                    .link()
                    .small()
                    .on_click(
                        cx.listener(move |app, _, window, cx| app.go_to_ask(&go, window, cx)),
                    ),
            );
        let muted = |s: String| {
            div()
                .flex_none()
                .text_size(px(text::SM))
                .text_color(pal.muted_fg)
                .child(s)
        };
        // A sub-thread's card in the chat has the same one, and shares what is picked and typed.
        let id = r.id.as_ref();
        let kid = self.kids.tl.get(&r.thread).map(|tl| &tl.items);
        let item = kid
            .into_iter()
            .flatten()
            .chain(&open.tl.items)
            .find_map(|i| match i {
                Item::Approval(a) if Some(&a.id) == id => Some(a),
                _ => None,
            })
            .filter(|_| r.ask.is_some());
        let since = id.filter(|_| r.over.is_none());
        let since = since.and_then(|id| waited(id, now_ms()));
        let why = (!r.why.is_empty() && r.over.is_none()).then(|| {
            div()
                .px(px(14.))
                .pt(px(10.))
                .text_size(px(text::SM))
                .text_color(pal.error_fg)
                .child(r.why.clone())
        });
        let card = item.map(|a| self.ask_card(a, thread, false, cx));
        let (head, body, foot) = match card {
            Some(c) => (Some(c.head), Some(c.body), Some(c.foot)),
            None => (None, None, None),
        };
        let more = !line.is_empty();
        let foot = match r.over {
            Some(over) => Some(
                div()
                    .flex()
                    .items_center()
                    .px(px(14.))
                    .pt(px(10.))
                    .child(muted(over.words().to_owned()).flex_1())
                    .child(
                        Button::new("ask-over")
                            .primary()
                            .label(if more { "Next" } else { "Close" })
                            .on_click(cx.listener(move |app, _, _, cx| match more {
                                true => app.step_ask(false, cx),
                                false => app.close_ask(cx),
                            })),
                    ),
            ),
            None => foot,
        };
        let say = open.say.as_ref();
        let say = say.filter(|say| r.over.is_none() || !say.read(cx).value().is_empty());
        let loading = item.is_none() && r.over.is_none() && r.why.is_empty();
        let bar = Scrollbar::vertical(&open.scroll).id("ask-open-bar");
        Some(
            div()
                .id("ask-open")
                .debug_selector(|| "ask-open".into())
                .relative()
                .children(r.id.clone().map(|id| self.watch_strip(id, cx)))
                .flex()
                .flex_col()
                .max_h(px(max))
                .child(header)
                .children(head.map(|h| {
                    h.flex_none()
                        .child(div().flex_1())
                        .children(since.map(|s| muted(format!("Waits for {s}"))))
                }))
                .children(why.map(|w| w.flex_none()))
                .when(loading, |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .p(px(14.))
                            .child(spinner(&pal, 13.))
                            .child(muted("Loading the request".into())),
                    )
                })
                .children(body.map(|b| {
                    div()
                        .relative()
                        .flex()
                        .flex_col()
                        .min_h_0()
                        .child(
                            div()
                                .id("ask-open-body")
                                .min_h_0()
                                .overflow_y_scroll()
                                .track_scroll(&open.scroll)
                                .child(b.pb(px(2.))),
                        )
                        .child(
                            ScrollableMask::new(Axis::Vertical, &open.scroll).id("ask-open-wheel"),
                        )
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .child(bar.mode(ScrollbarMode::Always).viewport_from_layout()),
                        )
                }))
                .children(foot.map(|f| f.flex_none()))
                // Once it is over, only words that are typed stay, to be copied.
                .children(say.map(|say| {
                    div()
                        .flex_none()
                        .px(px(14.))
                        .pt(px(10.))
                        .child(Input::new(say))
                }))
                .child(div().flex_none().h(px(12.)))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bunshn_client::unsent;
    use bunshn_protocol::{
        Approval, ApprovalDecision, ApprovalId, EphemeralEvent, Event, HalfAnswer, MessageTo,
        Question, Request, Response, Thread, ThreadId, ThreadStatus, Timeline,
    };
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use crate::net::{Cmd, NetEvent, Status};
    use crate::{BunshnApp, drawn};

    fn id(n: i64) -> ThreadId {
        ThreadId(format!("t{n}"))
    }

    /// The `n`th request in time.
    fn ask(n: u32) -> ApprovalId {
        ApprovalId(format!("0198c1a2-000{n}-7000-8000-000000000000"))
    }

    fn approval(thread: i64, n: u32) -> Approval {
        Approval {
            approval_id: ask(n),
            thread_id: id(thread),
            call_id: None,
            tool_name: "Bash".into(),
            input_summary: format!("echo {n}"),
            input_json: format!(r#"{{"command":"echo {n}"}}"#),
            questions: Vec::new(),
        }
    }

    struct Rig {
        app: Entity<BunshnApp>,
        sent: async_channel::Receiver<Cmd>,
        /// What the server says each thread asks.
        asks: Vec<Approval>,
        /// Requests that got no reply yet.
        held: Vec<Cmd>,
    }

    impl Rig {
        /// t1 is the main thread, t2 is below it, t3 below t2; t4 is below t1. t3 and t4 ask.
        fn new(cx: &mut TestAppContext) -> (Self, &mut VisualTestContext) {
            let (app, cx) = drawn::main_window(cx);
            cx.simulate_resize(gpui_kit::size(gpui_kit::px(1200.), gpui_kit::px(900.)));
            let (cmds, sent) = async_channel::unbounded();
            let rig = Rig {
                app,
                sent,
                asks: vec![approval(4, 2), approval(3, 1)],
                held: Vec::new(),
            };
            rig.app.update_in(cx, |app, window, cx| {
                let env = app.envs[0].cfg.id.clone();
                app.envs[0].cmds = cmds;
                app.envs[0].status = Status::Connected;
                app.put_project(env, drawn::project("p", "t1"));
                let below = |n: i64, parent: i64, status: ThreadStatus| Thread {
                    parent_id: Some(id(parent)),
                    status,
                    ..drawn::working(n)
                };
                app.threads = vec![
                    drawn::working(1),
                    below(2, 1, ThreadStatus::Idle),
                    below(3, 2, ThreadStatus::NeedsYou),
                    below(4, 1, ThreadStatus::NeedsYou),
                ]
                .into();
                app.select(id(1), window, cx);
            });
            (rig, cx)
        }

        /// Answer everything that was asked for, but answers to requests, which are returned.
        fn serve(&mut self, cx: &mut VisualTestContext) -> Vec<Cmd> {
            let mut out = Vec::new();
            loop {
                cx.run_until_parked();
                let Ok(c) = self.sent.try_recv() else {
                    return out;
                };
                match &c.req {
                    Request::GetTimelinePage { thread_id, .. } => {
                        let its = |a: &&Approval| a.thread_id == *thread_id;
                        let timeline = Timeline {
                            approvals: self.asks.iter().filter(its).cloned().collect(),
                            ..Timeline::default()
                        };
                        let _ = c.reply.try_send(Ok(Response::TimelinePage {
                            timeline,
                            more: false,
                            users_before: 0,
                        }));
                    }
                    Request::AnswerApproval { .. } => out.push(c),
                    // Left unanswered, it would read as a lost connection.
                    _ => self.held.push(c),
                }
            }
        }

        fn event(&self, ev: Event, cx: &mut VisualTestContext) {
            self.net(NetEvent::Event(ev), cx);
        }

        fn net(&self, ev: NetEvent, cx: &mut VisualTestContext) {
            self.app.update_in(cx, |app, window, cx| {
                let env = app.envs[0].cfg.id.clone();
                app.apply(env, ev, window, cx)
            });
        }

        fn line(&self, cx: &mut VisualTestContext) -> Vec<Option<ApprovalId>> {
            let its = |app: &BunshnApp| app.asks_here().into_iter().map(|(_, id)| id).collect();
            self.app.read_with(cx, |app, _| its(app))
        }

        /// The request that is read, and whether it may be answered.
        fn read(&self, cx: &mut VisualTestContext) -> Option<(ApprovalId, bool)> {
            self.app.read_with(cx, |app, _| {
                let id = app.below.open.as_ref()?.read.id.clone()?;
                let may = app.may_answer(&id);
                Some((id, may))
            })
        }

        fn allow(&self, n: u32, cx: &mut VisualTestContext) {
            self.app.update(cx, |app, cx| app.allow(ask(n), cx));
        }

        /// Request `n` has just come up: a press answers nothing until it was there for a second.
        fn rests(&mut self, n: u32, cx: &mut VisualTestContext) {
            assert_eq!(self.read(cx), Some((ask(n), false)));
            self.allow(n, cx);
            assert!(self.serve(cx).is_empty());
            std::thread::sleep(bunshn_client::asks::QUIET + Duration::from_millis(20));
            assert_eq!(self.read(cx), Some((ask(n), true)));
        }

        fn click(
            &self,
            at: gpui_kit::Point<gpui_kit::Pixels>,
            n: usize,
            cx: &mut VisualTestContext,
        ) {
            cx.simulate_event(gpui_kit::MouseDownEvent {
                position: at,
                click_count: n,
                ..Default::default()
            });
            cx.simulate_event(gpui_kit::MouseUpEvent {
                position: at,
                click_count: n,
                ..Default::default()
            });
        }

        fn draw(&self, cx: &mut VisualTestContext) {
            self.app.update(cx, |_, cx| cx.notify());
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }

        fn end(mut self, cx: &mut VisualTestContext) {
            let left = self.serve(cx);
            self.held.extend(left);
            for c in self.held {
                let _ = c.reply.try_send(Err("test over".into()));
            }
        }
    }

    fn resolved(thread: i64, n: u32) -> Event {
        Event::ApprovalResolved {
            approval_id: ask(n),
            decision: ApprovalDecision::AllowOnce,
            thread_id: id(thread),
        }
    }

    #[gpui_kit::test]
    fn a_request_two_threads_down_is_answered_from_the_main_thread(cx: &mut TestAppContext) {
        let (mut rig, cx) = Rig::new(cx);
        // Not known yet, but they wait.
        assert_eq!(rig.line(cx), [None, None]);
        rig.serve(cx);
        assert_eq!(rig.line(cx), [Some(ask(1)), Some(ask(2))]);
        rig.app.read_with(cx, |app, _| {
            assert_eq!(app.waiting_here(), [id(3), id(4)]);
            assert_eq!(app.nav().waiting(&id(2)).len(), 1);
            assert_eq!(app.way_to(&id(3), Some(&id(1))), ["Thread 2", "Thread 3"]);
        });
        rig.draw(cx);

        // Nothing can be answered before all of it is here.
        rig.app.update(cx, |app, cx| app.permit_sync(cx));
        assert_eq!(rig.read(cx), Some((ask(1), false)));
        rig.allow(1, cx);
        rig.draw(cx);
        assert!(rig.serve(cx).is_empty());
        rig.rests(1, cx);
        rig.draw(cx);

        // A request that comes later does not take its place.
        rig.asks.push(approval(4, 3));
        rig.event(
            Event::ApprovalRequested {
                thread_id: id(4),
                approval_id: ask(3),
                tool_name: "Bash".into(),
                input_summary: "echo 3".into(),
                input_json: "{}".into(),
                call_id: None,
            },
            cx,
        );
        rig.serve(cx);
        assert_eq!(rig.line(cx).len(), 3);
        assert_eq!(rig.read(cx), Some((ask(1), true)));

        rig.allow(1, cx);
        // Pressed twice.
        rig.allow(1, cx);
        let answers = rig.serve(cx);
        let reqs: Vec<_> = answers.iter().map(|c| c.req.clone()).collect();
        let allowed = Request::AnswerApproval {
            approval_id: ask(1),
            decision: ApprovalDecision::AllowOnce,
            message: None,
        };
        assert_eq!(reqs, [allowed]);
        rig.asks.retain(|a| a.approval_id != ask(1));
        rig.event(resolved(3, 1), cx);
        answers[0].reply.try_send(Ok(Response::Ok)).unwrap();
        rig.serve(cx);
        // The next one is there, and a second press answers nothing.
        rig.draw(cx);
        rig.rests(2, cx);
        rig.end(cx);
    }

    /// In a narrow window the tools stand in the place of the chat, with the line above its box.
    #[gpui_kit::test]
    fn behind_the_tools_the_chat_has_a_dot_when_a_sub_thread_asks(cx: &mut TestAppContext) {
        let (mut rig, cx) = Rig::new(cx);
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(700.), gpui_kit::px(800.)));
        rig.serve(cx);
        rig.app.update_in(cx, |app, window, cx| {
            app.pick_tab(crate::settings::PanelTab::Files, window, cx)
        });
        rig.draw(cx);
        rig.draw(cx);
        let dot = |cx: &mut VisualTestContext| cx.debug_bounds("switch-chat-dot").is_some();
        assert!(cx.debug_bounds("switch-chat").is_some(), "the tools show");
        assert!(dot(cx));
        // One is in sight, the other behind its tab.
        rig.app
            .update_in(cx, |app, window, cx| app.open_kid_panel(id(3), window, cx));
        rig.serve(cx);
        rig.draw(cx);
        assert!(dot(cx), "one is covered");
        // Side by side both are.
        rig.app.update_in(cx, |app, window, cx| {
            app.arrange_panes(true, window, cx);
        });
        rig.serve(cx);
        rig.draw(cx);
        assert!(!dot(cx), "they are in sight");
        rig.end(cx);
    }

    /// The user reads earlier in a panel: the request at its end is out of sight, so the line above
    /// the message box has it until they are back.
    #[gpui_kit::test]
    fn a_request_out_of_sight_in_its_panel_is_above_the_box(cx: &mut TestAppContext) {
        use crate::timeline::Item;
        let (mut rig, cx) = Rig::new(cx);
        rig.serve(cx);
        rig.app
            .update_in(cx, |app, window, cx| app.open_kid_panel(id(3), window, cx));
        rig.serve(cx);
        rig.app.update(cx, |app, cx| {
            app.threads.retain(|t| t.id != id(4));
            let tl = app.kids.tl.get_mut(&id(3)).expect("it is loaded");
            let say = |n| Item::message(bunshn_protocol::Role::Assistant, format!("Step {n}"), n);
            tl.items.splice(0..0, (0..80).map(say));
            app.sync_kid_list();
            cx.notify();
        });
        let above = |rig: &Rig, cx: &mut VisualTestContext| {
            for _ in 0..3 {
                rig.draw(cx);
                cx.run_until_parked();
            }
            rig.app.read_with(cx, |app, cx| app.asks_unseen(cx))
        };
        let scroll = |end: bool, rig: &Rig, cx: &mut VisualTestContext| {
            rig.app.update(cx, |app, cx| {
                let p = app.kids.panes.of(&id(3)).expect("its panel");
                p.list.scroll_to(gpui_kit::ListOffset {
                    item_ix: if end { p.list.item_count() } else { 0 },
                    offset_in_item: gpui_kit::px(0.),
                });
                p.view.update(cx, |_, cx| cx.notify());
            });
        };
        scroll(true, &rig, cx);
        assert!(!above(&rig, cx), "it is in sight");
        scroll(false, &rig, cx);
        assert!(above(&rig, cx));
        scroll(true, &rig, cx);
        assert!(!above(&rig, cx));
        rig.end(cx);
    }

    /// What lay over a request goes away, as by a double click: the second press is not for it. The
    /// same above the message box and in a panel.
    #[gpui_kit::test]
    fn a_request_that_was_covered_takes_no_press_yet(cx: &mut TestAppContext) {
        use gpui_kit::component::WindowExt as _;
        let (mut rig, cx) = Rig::new(cx);
        rig.serve(cx);
        rig.app.update(cx, |app, cx| app.permit_sync(cx));
        rig.serve(cx);
        let wait = || std::thread::sleep(bunshn_client::asks::QUIET + Duration::from_millis(20));
        let cover = |what: &str, on: bool, rig: &Rig, cx: &mut VisualTestContext| {
            if what == "picture" && on {
                return crate::ask::tests::picture(&rig.app, cx);
            }
            rig.app.update_in(cx, |app, window, cx| match (what, on) {
                ("page", true) => app.view = crate::View::Automations,
                ("overview", true) => app.view = crate::View::Overview,
                ("page" | "overview", _) => app.view = crate::View::Chat,
                ("tools", _) => app.settings.panel_max = on,
                ("palette", true) => app.open_palette(window, cx),
                ("palette", _) => app.close_palette(window, cx),
                ("dialog", true) => app.open_beside(window, cx, |window, cx| {
                    window.open_alert_dialog(cx, |alert, _, _| alert.title("Start?").confirm())
                }),
                ("dialog", _) => window.close_dialog(cx),
                _ => app.close_viewer(cx),
            });
        };
        let all = ["page", "overview", "tools", "palette", "dialog", "picture"];
        for panel in [false, true] {
            if panel {
                rig.app
                    .update_in(cx, |app, window, cx| app.open_kid_panel(id(3), window, cx));
                rig.serve(cx);
            } else {
                // The tools stand beside the chat, without a panel of a thread.
                rig.app.update_in(cx, |app, window, cx| {
                    app.pick_tab(crate::settings::PanelTab::Files, window, cx)
                });
            }
            rig.draw(cx);
            rig.draw(cx);
            // Over a panel, the tools at full width cover nothing.
            for what in all.into_iter().filter(|w| !panel || *w != "tools") {
                let live = |rig: &Rig, cx: &mut VisualTestContext| {
                    rig.app.read_with(cx, |app, _| app.may_answer(&ask(1)))
                };
                wait();
                assert!(live(&rig, cx), "{what}, {panel}: read before");
                cover(what, true, &rig, cx);
                rig.draw(cx);
                wait();
                cover(what, false, &rig, cx);
                rig.draw(cx);
                cx.run_until_parked();
                assert!(!live(&rig, cx), "{what}, {panel}");
            }
        }
        rig.end(cx);
    }

    /// However a request comes up, a press that was meant for something else does not answer it.
    #[gpui_kit::test]
    fn the_arrows_bring_up_nothing_to_press_yet(cx: &mut TestAppContext) {
        let (mut rig, cx) = Rig::new(cx);
        rig.serve(cx);
        rig.app.update(cx, |app, cx| app.permit_sync(cx));
        rig.serve(cx);
        rig.rests(1, cx);
        for (back, n) in [(false, 2), (true, 1)] {
            rig.app.update(cx, |app, cx| app.step_ask(back, cx));
            rig.serve(cx);
            rig.rests(n, cx);
        }
        rig.end(cx);
    }

    /// An answer on a card holds back the request above the message box too.
    #[gpui_kit::test]
    fn an_answer_on_a_card_holds_the_strip_back(cx: &mut TestAppContext) {
        let (mut rig, cx) = Rig::new(cx);
        rig.serve(cx);
        rig.app.update(cx, |app, cx| app.permit_sync(cx));
        rig.serve(cx);
        rig.rests(1, cx);
        rig.allow(2, cx);
        let sent = rig.serve(cx);
        assert_eq!(sent.len(), 1);
        rig.held.extend(sent);
        rig.rests(1, cx);
        rig.end(cx);
    }

    /// The card of the open thread's own request is under the strip's, which goes away.
    #[gpui_kit::test]
    fn a_request_that_goes_leaves_nothing_to_press_yet(cx: &mut TestAppContext) {
        let (mut rig, cx) = Rig::new(cx);
        rig.serve(cx);
        rig.app.update(cx, |app, _| {
            let own = crate::timeline::ApprovalItem::from(approval(1, 5));
            app.tl.items.push(crate::timeline::Item::Approval(own));
        });
        let own = |rig: &mut Rig, cx: &mut VisualTestContext| {
            assert!(!rig.app.read_with(cx, |app, _| app.may_answer(&ask(5))));
            rig.allow(5, cx);
            assert!(rig.serve(cx).is_empty());
            std::thread::sleep(bunshn_client::asks::QUIET + Duration::from_millis(20));
            assert!(rig.app.read_with(cx, |app, _| app.may_answer(&ask(5))));
        };
        // The last one is answered, and the reply takes its time.
        rig.app.update(cx, |app, cx| {
            app.threads.retain(|t| t.id != id(4));
            app.permit_sync(cx)
        });
        rig.serve(cx);
        rig.rests(1, cx);
        rig.allow(1, cx);
        let sent = rig.serve(cx);
        std::thread::sleep(bunshn_client::asks::QUIET + Duration::from_millis(20));
        rig.asks.clear();
        rig.app
            .update(cx, |app, _| app.threads.retain(|t| t.id != id(3)));
        sent[0].reply.try_send(Ok(Response::Ok)).unwrap();
        rig.serve(cx);
        assert_eq!(rig.read(cx), None);
        own(&mut rig, cx);
        rig.end(cx);
    }

    #[gpui_kit::test]
    fn enter_beside_a_dialog_sends_no_words(cx: &mut TestAppContext) {
        use gpui_kit::component::WindowExt as _;
        let (mut rig, cx) = Rig::new(cx);
        rig.serve(cx);
        rig.app.update(cx, |app, cx| app.permit_sync(cx));
        rig.serve(cx);
        rig.rests(1, cx);
        rig.draw(cx);
        for beside in [true, false] {
            // The dialog has just gone.
            std::thread::sleep(bunshn_client::asks::QUIET + Duration::from_millis(20));
            rig.app.update_in(cx, |app, window, cx| {
                let say = app.below.open.as_ref().unwrap().say.clone().unwrap();
                say.update(cx, |i, cx| {
                    i.set_value("use yarn", window, cx);
                    i.focus(window, cx);
                });
            });
            rig.draw(cx);
            rig.app.update_in(cx, |app, window, cx| {
                if beside {
                    app.open_beside(window, cx, |window, cx| {
                        window.open_alert_dialog(cx, |alert, _, _| alert.title("Start?").confirm())
                    });
                }
            });
            rig.draw(cx);
            assert_eq!(cx.update(|window, cx| window.has_active_dialog(cx)), beside);
            cx.simulate_keystrokes("enter");
            let answers = rig.serve(cx);
            assert_eq!(answers.is_empty(), beside);
            rig.held.extend(answers);
            cx.update(|window, cx| window.close_all_dialogs(cx));
            cx.run_until_parked();
            rig.draw(cx);
        }
        rig.end(cx);
    }

    #[gpui_kit::test]
    fn an_answer_that_does_not_arrive_leaves_the_request(cx: &mut TestAppContext) {
        let (mut rig, cx) = Rig::new(cx);
        rig.serve(cx);
        rig.app.update(cx, |app, cx| app.permit_sync(cx));
        rig.serve(cx);
        rig.rests(1, cx);
        rig.draw(cx);
        let say = rig.app.read_with(cx, |app, _| {
            let open = app.below.open.as_ref().unwrap();
            open.say.clone().expect("a field for words")
        });
        say.update_in(cx, |i, window, cx| i.set_value("use yarn", window, cx));
        rig.app
            .update_in(cx, |app, window, cx| app.deny_below(ask(1), window, cx));
        let answers = rig.serve(cx);
        let Request::AnswerApproval {
            decision, message, ..
        } = &answers[0].req
        else {
            panic!("an answer")
        };
        assert_eq!(*decision, ApprovalDecision::Deny);
        assert_eq!(message.as_deref(), Some("use yarn"));
        answers[0].reply.try_send(Err("busy".into())).unwrap();
        rig.serve(cx);
        rig.rests(1, cx);
        rig.app.read_with(cx, |app, cx| {
            let open = app.below.open.as_ref().unwrap();
            assert_eq!(open.read.why, "busy");
            assert_eq!(open.say.as_ref().unwrap().read(cx).value(), "use yarn");
        });

        // Offline nothing can be answered; back online it is loaded again first.
        rig.net(NetEvent::Status(Status::Connecting), cx);
        rig.app
            .update(cx, |app, _| app.envs[0].status = Status::Connecting);
        rig.serve(cx);
        assert_eq!(rig.read(cx), Some((ask(1), false)));
        rig.net(NetEvent::Status(Status::Connected), cx);
        assert_eq!(rig.read(cx), Some((ask(1), false)));
        rig.serve(cx);
        assert_eq!(rig.read(cx), Some((ask(1), true)));
        rig.end(cx);
    }

    #[gpui_kit::test]
    fn an_answer_that_is_begun_elsewhere_is_kept(cx: &mut TestAppContext) {
        let (mut rig, cx) = Rig::new(cx);
        let half = |pick: &str| HalfAnswer {
            picks: vec![pick.into()],
            typed: String::new(),
        };
        let to = MessageTo::Answer(id(3), ask(1));
        rig.asks[1].questions = vec![Question {
            header: "Size".into(),
            question: "Which size?".into(),
            options: Vec::new(),
            multi_select: false,
            allow_other: true,
        }];
        // Begun on another device.
        let theirs = unsent::answer(to.clone(), &[half("small")]);
        rig.net(
            NetEvent::Ephemeral(EphemeralEvent::UnsentChanged(theirs)),
            cx,
        );
        rig.serve(cx);
        rig.app
            .update_in(cx, |app, window, cx| app.go_to_ask(&id(3), window, cx));
        rig.serve(cx);
        rig.draw(cx);
        let may = |rig: &Rig, cx: &mut VisualTestContext| {
            rig.app.read_with(cx, |app, _| app.may_answer(&ask(1)))
        };
        let card = |rig: &Rig, cx: &mut VisualTestContext| {
            rig.app
                .update(cx, |app, cx| app.question_mut(&ask(1)).unwrap().half(cx))
        };
        assert_eq!(card(&rig, cx), [half("small")]);
        let pick = |rig: &Rig, label: &str, cx: &mut VisualTestContext| {
            rig.app.update(cx, |app, cx| {
                app.toggle_pick(&ask(1), 0, label, false, cx);
                app.unsent.texts.get(&to).map(unsent::answers_in)
            })
        };
        assert_eq!(pick(&rig, "large", cx), Some(vec![half("large")]));
        // Changed on another device: not to be submitted unread.
        std::thread::sleep(bunshn_client::asks::QUIET + Duration::from_millis(20));
        assert!(may(&rig, cx));
        rig.app.update(cx, |app, cx| app.save_unsent(cx));
        for to_be in ["large", "medium"] {
            let theirs = unsent::answer(to.clone(), &[half(to_be)]);
            rig.net(
                NetEvent::Ephemeral(EphemeralEvent::UnsentChanged(theirs)),
                cx,
            );
            // The first is only what this one has saved.
            assert_eq!(may(&rig, cx), to_be == "large");
        }
        assert_eq!(card(&rig, cx), [half("medium")]);
        // Over, nothing more of it is kept.
        rig.event(resolved(3, 1), cx);
        assert_eq!(pick(&rig, "small", cx), None);
        rig.end(cx);
    }

    /// What the user types to a request is not thrown away with it.
    #[gpui_kit::test]
    fn one_answered_elsewhere_is_gone_unless_words_were_typed(cx: &mut TestAppContext) {
        use bunshn_client::asks::Over;
        let (mut rig, cx) = Rig::new(cx);
        rig.serve(cx);
        rig.draw(cx);
        rig.serve(cx);
        rig.rests(1, cx);
        rig.asks.retain(|a| a.approval_id != ask(1));
        rig.event(resolved(3, 1), cx);
        rig.serve(cx);
        rig.draw(cx);
        rig.serve(cx);
        // The next one is there, and a press that was meant for the first does nothing.
        rig.rests(2, cx);
        rig.draw(cx);
        let say = rig.app.read_with(cx, |app, _| {
            let open = app.below.open.as_ref().unwrap();
            open.say.clone().expect("a field for words")
        });
        say.update_in(cx, |i, window, cx| i.set_value("use yarn", window, cx));
        rig.asks.clear();
        rig.event(resolved(4, 2), cx);
        rig.serve(cx);
        rig.draw(cx);
        assert_eq!(rig.read(cx), Some((ask(2), false)));
        rig.app.read_with(cx, |app, _| {
            let over = app.below.open.as_ref().unwrap().read.over;
            assert_eq!(over, Some(Over::Allowed));
        });
        rig.allow(2, cx);
        assert!(rig.serve(cx).is_empty());
        rig.end(cx);
    }

    fn questions(rig: &mut Rig) {
        for a in &mut rig.asks {
            a.questions = vec![Question {
                header: "Size".into(),
                question: "Which size?".into(),
                options: Vec::new(),
                multi_select: false,
                allow_other: true,
            }];
        }
    }

    /// Nothing opens by itself: the questions are one line, and a click on it leads to the first.
    #[gpui_kit::test]
    fn questions_are_one_line_that_leads_to_the_tool(cx: &mut TestAppContext) {
        let (mut rig, cx) = Rig::new(cx);
        questions(&mut rig);
        rig.serve(cx);
        rig.draw(cx);
        rig.serve(cx);
        assert_eq!(rig.read(cx), None);
        rig.app.read_with(cx, |app, cx| {
            assert_eq!(app.asking(cx), [id(3), id(4)]);
            assert!(!app.kid_beside(&id(3), cx));
        });
        let line = cx.debug_bounds("asking").expect("the line").center();
        // Pressed twice, it answers nothing.
        rig.click(line, 2, cx);
        assert!(rig.serve(cx).is_empty());
        rig.draw(cx);
        rig.app.read_with(cx, |app, cx| {
            assert_eq!(app.selected, Some(id(1)));
            assert!(app.kid_beside(&id(3), cx));
            assert!(!app.may_answer(&ask(1)));
            // It has its question itself now.
            assert!(!app.asking(cx).contains(&id(3)));
        });
        rig.end(cx);
    }

    /// Words typed for one request do not hide the next while the first is read in its panel.
    #[gpui_kit::test]
    fn a_permission_read_in_its_panel_hides_no_other(cx: &mut TestAppContext) {
        let (mut rig, cx) = Rig::new(cx);
        rig.serve(cx);
        rig.draw(cx);
        rig.serve(cx);
        rig.draw(cx);
        rig.app.update_in(cx, |app, window, cx| {
            let say = app.below.open.as_ref().unwrap().say.clone().unwrap();
            say.update(cx, |i, cx| i.set_value("use yarn", window, cx));
            app.go_to_ask(&id(3), window, cx);
        });
        rig.serve(cx);
        rig.draw(cx);
        // The tool brings both; the user closes the other.
        rig.app.update_in(cx, |app, window, cx| {
            app.close_pane(&crate::panes::Key::Thread(id(4)), window, cx)
        });
        rig.draw(cx);
        rig.app.read_with(cx, |app, cx| {
            assert!(app.kid_beside(&id(3), cx));
            assert_eq!(app.asking(cx), [id(4)]);
        });
        assert!(cx.debug_bounds("asking").is_some());
        rig.end(cx);
    }

    /// The line under a permission goes, and the permission slides under the pointer.
    #[gpui_kit::test]
    fn a_permission_that_slides_under_the_pointer_takes_no_press(cx: &mut TestAppContext) {
        let (mut rig, cx) = Rig::new(cx);
        questions(&mut rig);
        rig.asks[1].questions.clear();
        rig.serve(cx);
        for _ in 0..3 {
            rig.draw(cx);
            rig.serve(cx);
        }
        let line = cx.debug_bounds("asking").expect("the line").center();
        cx.simulate_mouse_move(line, None, gpui_kit::Modifiers::default());
        std::thread::sleep(bunshn_client::asks::QUIET + Duration::from_millis(20));
        rig.draw(cx);
        assert_eq!(rig.read(cx), Some((ask(1), true)));
        rig.asks.retain(|a| a.approval_id != ask(2));
        rig.event(resolved(4, 2), cx);
        rig.serve(cx);
        rig.draw(cx);
        assert!(cx.debug_bounds("ask-open").unwrap().contains(&line));
        assert_eq!(rig.read(cx), Some((ask(1), false)));
        rig.end(cx);
    }

    /// Three main threads, each with a sub-thread that asks: the shortcut comes to all.
    #[gpui_kit::test]
    fn the_shortcut_comes_to_every_main_thread(cx: &mut TestAppContext) {
        let (mut rig, cx) = Rig::new(cx);
        rig.app.update(cx, |app, _| {
            let (top, sub) = (app.threads[0].clone(), app.threads[2].clone());
            app.threads.retain(|t| t.id != id(4));
            for n in [10, 20] {
                let mut main = top.clone();
                main.id = id(n);
                let mut kid = sub.clone();
                (kid.id, kid.parent_id, kid.updated_at) = (id(n + 1), Some(id(n)), n);
                app.threads.extend([main, kid]);
            }
        });
        let mut seen = Vec::new();
        for _ in 0..4 {
            (rig.app).update_in(cx, |app, window, cx| app.next_needing(window, cx));
            rig.serve(cx);
            rig.draw(cx);
            seen.push(
                rig.app
                    .read_with(cx, |app, _| app.below.at.clone().unwrap()),
            );
        }
        seen[..3].sort_by(|a, b| a.0.cmp(&b.0));
        let mut all = [id(3), id(11), id(21)];
        all.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(seen[..3], all);
        rig.end(cx);
    }

    #[gpui_kit::test]
    fn the_shortcut_goes_through_what_is_below_first(cx: &mut TestAppContext) {
        let (mut rig, cx) = Rig::new(cx);
        questions(&mut rig);
        rig.serve(cx);
        for n in [3, 4, 3] {
            rig.app
                .update_in(cx, |app, window, cx| app.next_needing(window, cx));
            rig.serve(cx);
            rig.draw(cx);
            rig.app.read_with(cx, |app, cx| {
                assert_eq!(app.selected, Some(id(1)));
                assert_eq!(app.below.at, Some(id(n)));
                assert!(app.kid_beside(&id(n), cx));
            });
        }
        rig.end(cx);
    }

    #[gpui_kit::test]
    fn a_notification_opens_the_main_thread_with_what_asks_beside_it(cx: &mut TestAppContext) {
        let (mut rig, cx) = Rig::new(cx);
        rig.serve(cx);
        rig.app.update_in(cx, |app, window, cx| {
            app.select(id(2), window, cx);
            app.go_to_ask(&id(4), window, cx);
            // Asked at once: the buttons come on by the clock, and drawing can take that long.
            assert!(!app.may_answer(&ask(2)));
        });
        rig.serve(cx);
        rig.draw(cx);
        let may = |rig: &Rig, cx: &mut VisualTestContext| {
            rig.app.read_with(cx, |app, cx| {
                assert_eq!(app.selected, Some(id(1)));
                assert!(app.kid_beside(&id(4), cx));
                app.may_answer(&ask(2))
            })
        };
        std::thread::sleep(bunshn_client::asks::QUIET + Duration::from_millis(20));
        assert!(may(&rig, cx));
        rig.end(cx);
    }
}
