//! Timeline model (messages, tool calls, approvals, streaming text) and its rendering.

use std::{cell::OnceCell, ops::Range, path::Path, rc::Rc};

use bunshn_client::words::{error_text, fmt_secs, is_report, own_tool};
use bunshn_protocol::{
    ApprovalDecision, ApprovalId, CONTEXT_CLEARED, Event, PlanEntry, Question, Role, Timeline,
    TurnInfo,
};
use gpui_kit::component::{
    Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    clipboard::Clipboard,
    input::InputState,
    text::{TextView, TextViewState, TextViewStyle},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::cards::Ask;
use crate::image_gallery::{MessageCache, Visibility};
use crate::settings::ChatDetail;
use crate::sidebar::icon;
use crate::theme::{self, palette};
use crate::unsent::message;

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

pub struct ToolItem {
    pub call_id: String,
    pub name: String,
    pub summary: String,
    pub input_json: String,
    pub ok: Option<bool>,
    pub output: Option<String>,
    pub expanded: bool,
    /// What it ran and gave back, laid out when it is first opened.
    pub(crate) shown: OnceCell<Box<Ask>>,
    /// Unix milliseconds (server clock for history, local clock for live events).
    pub started_at: i64,
    pub finished_at: Option<i64>,
}

pub struct ApprovalItem {
    pub id: ApprovalId,
    pub call_id: Option<String>,
    pub tool_name: String,
    pub summary: String,
    pub input_json: String,
    pub resolved: Option<ApprovalDecision>,
    /// The agent's questions; empty for a tool approval.
    pub questions: Vec<Question>,
    /// Picked option labels, per question.
    pub picks: Vec<Vec<String>>,
    /// "Other" text field per question that allows one; made on first render.
    pub other: Vec<Option<Entity<InputState>>>,
    /// The keys it asks for, each with its field; made on first render.
    pub keys: Vec<(String, Entity<InputState>)>,
    /// What it allows, laid out on first render.
    pub(crate) shown: OnceCell<Box<Ask>>,
}

impl ApprovalItem {
    pub(crate) fn new(
        id: ApprovalId,
        call_id: Option<String>,
        tool_name: String,
        summary: String,
        input_json: String,
    ) -> Self {
        Self {
            id,
            call_id,
            tool_name,
            summary,
            input_json,
            resolved: None,
            questions: Vec::new(),
            picks: Vec::new(),
            other: Vec::new(),
            keys: Vec::new(),
            shown: OnceCell::new(),
        }
    }

    fn ask(&mut self, questions: Vec<Question>) {
        self.picks = vec![Vec::new(); questions.len()];
        self.questions = questions;
    }

    /// One answer list per question: the picks, then any typed "Other" text (which replaces
    /// the pick of a single-choice question).
    pub fn answers(&self, cx: &App) -> Vec<Vec<String>> {
        self.questions
            .iter()
            .enumerate()
            .map(|(i, q)| {
                let mut a = self.picks.get(i).cloned().unwrap_or_default();
                let typed = self
                    .other
                    .get(i)
                    .and_then(Option::as_ref)
                    .map(|e| e.read(cx).value().trim().to_owned())
                    .unwrap_or_default();
                if !typed.is_empty() {
                    if !q.multi_select {
                        a.clear();
                    }
                    a.push(typed);
                }
                a
            })
            .collect()
    }
}

pub enum Item {
    Msg {
        role: Role,
        text: String,
        at: i64,
        prepared: MessageCache,
        /// Unique for the app's life (see [`Item::key`]).
        key: u64,
    },
    Tool(ToolItem),
    Approval(ApprovalItem),
}

static NEXT_KEY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl Item {
    pub fn message(role: Role, text: String, at: i64) -> Self {
        Self::Msg {
            role,
            text,
            at,
            prepared: MessageCache::default(),
            key: NEXT_KEY.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        }
    }

    /// The item's identity, which survives older pages being put in front of it.
    pub fn key(&self) -> u64 {
        match self {
            Self::Msg { key, .. } => *key,
            Self::Tool(t) => hash(&t.call_id),
            Self::Approval(a) => hash(&a.id.0),
        }
    }
}

/// An item index that compares by the item's key, so a row keeps its identity (and its measured
/// height in the list) when items are put in front of it.
#[derive(Clone, Copy, Debug)]
pub struct At {
    pub ix: usize,
    pub key: u64,
}

impl PartialEq for At {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

/// One entry of the chat list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Row {
    LoadEarlier,
    /// Index into [`TimelineState::thinking`].
    Thinking(usize),
    Plan,
    /// A run of tool calls: first and last.
    Work(At, At),
    /// A user message and its turn number (index into the turns).
    User(At, usize),
    /// Any other message, or an approval.
    Item(At),
    /// "Changed N files" for the turn at this index.
    Changed(usize),
    Live,
    Working,
    Error,
    /// A sub-thread's card, by the hash of its thread id.
    Kid(u64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TlRow {
    pub row: Row,
    /// Added while a reverted turn was current.
    pub muted: bool,
}

/// The change from `old` to `new` as one splice (replaced range of `old`, count of new rows), or
/// `None` when they are equal. Common rows at both ends keep their place.
pub fn splice<T: PartialEq>(old: &[T], new: &[T]) -> Option<(std::ops::Range<usize>, usize)> {
    let p = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    if p == old.len() && p == new.len() {
        return None;
    }
    let s = old[p..]
        .iter()
        .rev()
        .zip(new[p..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    Some((p..old.len() - s, new.len() - p - s))
}

/// A sub-thread with a card in the chat.
pub struct Kid<'a> {
    pub id: &'a str,
    pub created_at: i64,
    pub title: &'a str,
}

/// `rows` with one card per sub-thread (oldest first), each put where the sub-thread was started:
/// before the first message that came after it. What a card shows goes from the list: the steps
/// [`TimelineState::steps`] leaves out, the "Allowed" notes of those steps, and the server's notes
/// that a sub-thread ended (`Store::report_to_parent`).
pub fn with_cards(rows: Vec<TlRow>, tl: &TimelineState, kids: &[Kid]) -> Vec<TlRow> {
    let msg = |r: &Row| match r {
        Row::User(a, _) | Row::Item(a) => match tl.items.get(a.ix) {
            Some(Item::Msg { role, text, at, .. }) => Some((*role, text.as_str(), *at)),
            _ => None,
        },
        _ => None,
    };
    let reports = |text: &str| kids.iter().any(|k| is_report(text, k.title));
    let card = |k: &Kid| TlRow {
        row: Row::Kid(hash(k.id)),
        muted: false,
    };
    let mut out = Vec::with_capacity(rows.len() + kids.len());
    let mut next = 0;
    let mut turn = 0;
    for r in rows {
        let m = msg(&r.row);
        if let Row::User(a, _) = r.row {
            turn = a.ix;
        }
        let on_card = match r.row {
            Row::Work(a, b) => tl.steps(a.ix..b.ix + 1, turn, kids).next().is_none(),
            Row::Item(a) if tl.allowed(a.ix) => {
                tl.steps(a.ix - 1..a.ix, turn, kids).next().is_none()
            }
            _ => m.is_some_and(|(role, text, _)| role == Role::System && reports(text)),
        };
        if on_card {
            continue;
        }
        // A streaming reply is newer than every card, as it will be once it is a message.
        let tail = matches!(r.row, Row::Live | Row::Working | Row::Error);
        while next < kids.len() && (tail || m.is_some_and(|(.., at)| at > kids[next].created_at)) {
            out.push(card(&kids[next]));
            next += 1;
        }
        // The steps on both sides of what went are one run.
        if let (Some(Row::Work(_, end)), Row::Work(_, last)) =
            (out.last_mut().map(|r| &mut r.row), r.row)
        {
            *end = last;
            continue;
        }
        out.push(r);
    }
    out.extend(kids[next..].iter().map(card));
    out
}

/// `rows` without what `detail` leaves out. `leads(first, last)` says whether that run of steps
/// has links to show. What waits for the user always stays.
fn pared(
    rows: Vec<TlRow>,
    tl: &TimelineState,
    detail: ChatDetail,
    working: bool,
    leads: impl Fn(usize, usize) -> bool,
) -> Vec<TlRow> {
    let minimal = match detail {
        ChatDetail::Full | ChatDetail::Little => return rows,
        ChatDetail::Failed => false,
        ChatDetail::Minimal => true,
    };
    // From the end up: whether the next reply above is one to keep. It ends its turn, or comes
    // right before a question, which may be about it.
    let mut reply = !working;
    let mut keep = |r: &TlRow| match r.row {
        Row::Work(a, b) => {
            let failed = |i: &Item| matches!(i, Item::Tool(t) if t.ok == Some(false));
            !minimal && (tl.items[a.ix..=b.ix].iter().any(failed) || leads(a.ix, b.ix))
        }
        Row::Thinking(_) | Row::Plan | Row::Live => !minimal,
        Row::User(..) => {
            reply = true;
            true
        }
        Row::Item(a) => match &tl.items[a.ix] {
            Item::Approval(ask) if ask.resolved.is_none() => {
                reply = true;
                true
            }
            Item::Approval(_) => !minimal && !tl.allowed(a.ix),
            Item::Msg {
                role: Role::Assistant,
                ..
            } => !minimal || std::mem::take(&mut reply),
            _ => true,
        },
        _ => true,
    };
    let mut out: Vec<TlRow> = rows.into_iter().rev().filter(|r| keep(r)).collect();
    out.reverse();
    out
}

/// A streaming assistant message that its final `MessageAppended` will replace.
pub struct Live {
    pub message_id: String,
    pub text: String,
}

/// One stretch of live reasoning, drawn as a collapsible row before item `at`.
/// Reasoning is not stored, so these are gone after a reload.
pub struct Thinking {
    pub at: usize,
    pub text: String,
    pub started: i64,
    /// Set when text, a tool or the turn end follows it.
    pub ended: Option<i64>,
    pub open: bool,
}

#[derive(Default)]
pub struct TimelineState {
    pub items: Vec<Item>,
    pub live: Option<Live>,
    pub thinking: Vec<Thinking>,
    /// Set when the last turn failed; cleared when the next one starts.
    pub turn_error: Option<String>,
    /// The agent's latest plan.
    pub plan: Option<Vec<PlanEntry>>,
    /// Item index where the plan was first emitted (live, or from the server's record of the
    /// message it followed). `None` renders it at the end.
    pub plan_at: Option<usize>,
    /// Work-log groups the user toggled, by first call id (default: open while a call runs).
    pub group_open: std::collections::HashMap<String, bool>,
    /// Older messages exist on the server; `first_id` (the oldest loaded) is the cursor for them.
    pub more: bool,
    pub first_id: Option<i64>,
    /// User messages before the loaded ones, so turns still pair with user messages by order.
    pub users_before: usize,
    /// An older page has been asked for.
    pub fetching: bool,
    /// Parsed markdown per element id, so rows scrolled back into view are not parsed again.
    pub md: std::cell::RefCell<std::collections::HashMap<SharedString, Entity<TextViewState>>>,
}

fn is_cleared(i: &Item) -> bool {
    matches!(i, Item::Msg { role: Role::System, text, .. } if text == CONTEXT_CLEARED)
}

fn place(st: &mut TimelineState, t: &Timeline, placed: &mut [bool], after: i64) {
    for (i, c) in t.tool_calls.iter().enumerate() {
        if !placed[i] && c.after_message_id == after {
            placed[i] = true;
            st.items.push(Item::Tool(ToolItem {
                call_id: c.call_id.clone(),
                name: c.name.clone(),
                summary: c.input_summary.clone(),
                input_json: c.input_json.clone(),
                ok: c.ok,
                output: c.output_excerpt.clone(),
                expanded: false,
                shown: OnceCell::new(),
                started_at: c.started_at,
                finished_at: c.finished_at,
            }));
        }
    }
}

impl TimelineState {
    /// Place tool calls after the message whose id equals `after_message_id`, in list order;
    /// pending approvals follow their tool call.
    pub fn from_timeline(t: Timeline) -> Self {
        let mut st = Self::default();
        let mut placed = vec![false; t.tool_calls.len()];
        if t.plan_after_message_id == Some(0) {
            st.plan_at = Some(0);
        }
        place(&mut st, &t, &mut placed, 0);
        for m in &t.messages {
            st.items
                .push(Item::message(m.role, m.text.clone(), m.created_at));
            // The plan comes straight after the message it first followed, ahead of the work
            // (agents send their plan before acting on it).
            if t.plan_after_message_id == Some(m.id) {
                st.plan_at = Some(st.items.len());
            }
            place(&mut st, &t, &mut placed, m.id);
        }
        // Calls placed after a message that no longer exists go last.
        for i in 0..placed.len() {
            if !placed[i] {
                place(&mut st, &t, &mut placed, t.tool_calls[i].after_message_id);
            }
        }
        for a in t.approvals {
            let mut item = ApprovalItem::new(
                a.approval_id,
                a.call_id,
                a.tool_name,
                a.input_summary,
                a.input_json,
            );
            item.ask(a.questions);
            st.add_approval(item);
        }
        st.plan = t.plan;
        st
    }

    /// The newest page of a thread (or an older one, for [`Self::prepend`]).
    pub fn from_page(t: Timeline, more: bool, users_before: u32) -> Self {
        let first_id = t.messages.first().map(|m| m.id);
        let plan_after = t.plan_after_message_id;
        let mut st = Self::from_timeline(t);
        st.more = more;
        st.first_id = first_id;
        st.users_before = users_before as usize;
        // The plan followed a message not loaded yet: show it at the top until it is.
        if more && st.plan_at.is_none() && plan_after.zip(first_id).is_some_and(|(p, f)| p < f) {
            st.plan_at = Some(0);
        }
        st
    }

    /// Put an older page in front of what is loaded.
    pub fn prepend(&mut self, page: Timeline, more: bool, users_before: u32) {
        let plan_after = page.plan_after_message_id;
        let old_first = self.first_id;
        let page = Timeline {
            approvals: Vec::new(),
            ..page
        };
        let mut earlier = Self::from_page(page, more, users_before);
        let n = earlier.items.len();
        self.plan_at = if plan_after.zip(old_first).is_some_and(|(p, f)| p < f) {
            earlier.plan_at
        } else {
            self.plan_at.map(|i| i + n)
        };
        for t in &mut self.thinking {
            t.at += n;
        }
        earlier.items.append(&mut self.items);
        self.items = earlier.items;
        self.more = more;
        self.first_id = earlier.first_id.or(old_first);
        self.users_before = earlier.users_before;
    }

    fn add_approval(&mut self, a: ApprovalItem) {
        let at = a.call_id.as_ref().and_then(|id| {
            self.items
                .iter()
                .position(|i| matches!(i, Item::Tool(t) if &t.call_id == id))
        });
        match at {
            Some(ix) => self.items.insert(ix + 1, Item::Approval(a)),
            None => self.items.push(Item::Approval(a)),
        }
    }

    /// The latest loaded user prompt (what a failed turn ran).
    pub fn last_prompt(&self) -> Option<&str> {
        self.items.iter().rev().find_map(|i| match i {
            Item::Msg {
                role: Role::User,
                text,
                ..
            } => Some(text.as_str()),
            _ => None,
        })
    }

    pub fn pending_approval(&self) -> Option<&ApprovalItem> {
        self.items.iter().rev().find_map(|i| match i {
            Item::Approval(a) if a.resolved.is_none() => Some(a),
            _ => None,
        })
    }

    pub fn reasoning(&mut self, text: &str) {
        match self.thinking.last_mut() {
            Some(t) if t.ended.is_none() => t.text.push_str(text),
            _ => self.thinking.push(Thinking {
                at: self.items.len(),
                text: text.to_owned(),
                started: now_ms(),
                ended: None,
                open: false,
            }),
        }
    }

    fn end_thinking(&mut self) {
        if let Some(t) = self.thinking.last_mut()
            && t.ended.is_none()
        {
            t.ended = Some(now_ms());
        }
    }

    pub fn delta(&mut self, message_id: &str, text: &str) {
        self.end_thinking();
        match &mut self.live {
            Some(l) if l.message_id == message_id => l.text.push_str(text),
            _ => {
                self.live = Some(Live {
                    message_id: message_id.to_owned(),
                    text: text.to_owned(),
                })
            }
        }
    }

    /// Apply a live event for this thread. Returns the token usage of a completed turn.
    pub fn apply(&mut self, ev: Event) {
        if matches!(
            ev,
            Event::MessageAppended { .. }
                | Event::ToolCallStarted { .. }
                | Event::ApprovalRequested { .. }
                | Event::TurnCompleted { .. }
        ) {
            self.end_thinking();
        }
        match ev {
            Event::MessageAppended {
                role,
                text,
                message_id,
                ..
            } => {
                if self
                    .live
                    .as_ref()
                    .is_some_and(|l| message_id.as_ref().is_none_or(|m| m == &l.message_id))
                {
                    // The final message is parsed under its own key: drop the streamed copy.
                    if let Some(l) = self.live.take() {
                        let tail = format!("-live-{}", l.message_id);
                        self.md.borrow_mut().retain(|k, _| !k.ends_with(&tail));
                    }
                }
                self.items.push(Item::message(role, text, now_ms()));
            }
            Event::TurnStarted { .. } => self.turn_error = None,
            Event::ToolCallStarted {
                call_id,
                name,
                input_summary,
                input_json,
                ..
            } => self.items.push(Item::Tool(ToolItem {
                call_id,
                name,
                summary: input_summary,
                input_json,
                ok: None,
                output: None,
                expanded: false,
                shown: OnceCell::new(),
                started_at: now_ms(),
                finished_at: None,
            })),
            Event::ToolCallFinished {
                call_id,
                ok,
                output_excerpt,
                ..
            } => {
                for i in &mut self.items {
                    if let Item::Tool(t) = i
                        && t.call_id == call_id
                    {
                        t.ok = Some(ok);
                        t.finished_at = Some(now_ms());
                        t.output = Some(output_excerpt);
                        t.shown = OnceCell::new();
                        break;
                    }
                }
            }
            Event::ApprovalRequested {
                approval_id,
                tool_name,
                input_summary,
                input_json,
                call_id,
                ..
            } => self.add_approval(ApprovalItem::new(
                approval_id,
                call_id,
                tool_name,
                input_summary,
                input_json,
            )),
            Event::QuestionAsked {
                approval_id,
                questions,
                ..
            } => {
                for i in &mut self.items {
                    if let Item::Approval(a) = i
                        && a.id == approval_id
                    {
                        a.ask(questions.clone());
                    }
                }
            }
            Event::ApprovalResolved {
                approval_id,
                decision,
                ..
            } => {
                for i in &mut self.items {
                    if let Item::Approval(a) = i
                        && a.id == approval_id
                    {
                        a.resolved = Some(decision);
                    }
                }
            }
            Event::TurnCompleted { ok, error, .. } => {
                self.live = None;
                for t in &mut self.thinking {
                    t.open = false;
                }
                self.turn_error = (!ok).then(|| error.unwrap_or_else(|| "failed".into()));
            }
            Event::PlanUpdated { entries, .. } => {
                if self.plan.is_none() {
                    self.plan_at = Some(self.items.len());
                }
                self.plan = Some(entries);
            }
            _ => {}
        }
    }

    /// The chat list's rows, in one pass over the items (`turns` pair with user messages by order).
    pub fn rows(&self, turns: &[TurnInfo], working: bool) -> Vec<TlRow> {
        let items = &self.items;
        let at = |ix: usize| At {
            ix,
            key: items[ix].key(),
        };
        let mut rows = Vec::with_capacity(items.len() + 4);
        let mut muted: Vec<bool> = Vec::new();
        let mut plan_done = self.plan.as_ref().is_none_or(|p| p.is_empty());
        // The k-th user message belongs to the k-th turn. Rows added while a reverted turn was
        // current are muted.
        let mut user_n = self.users_before;
        let turn = |i: usize| (i < turns.len()).then_some(i);
        let mut cur = user_n.checked_sub(1).and_then(turn);
        let changed = |c: Option<usize>| {
            c.filter(|&i| turns[i].finished_at.is_some() && turns[i].files_changed > 0)
        };
        let reverted = |c: Option<usize>| c.is_some_and(|i| turns[i].reverted);
        if self.more {
            rows.push(Row::LoadEarlier);
        }
        // Rows before this one are from before the agent forgot the conversation.
        let mut forgotten = 0;
        // Reasoning stretches are in item order, so one cursor walks them.
        let mut th = 0;
        let mut ix = 0;
        while ix < items.len() {
            while self.thinking.get(th).is_some_and(|t| t.at <= ix) {
                rows.push(Row::Thinking(th));
                th += 1;
            }
            if !plan_done && self.plan_at == Some(ix) {
                plan_done = true;
                rows.push(Row::Plan);
            }
            match &items[ix] {
                Item::Tool(_) => {
                    let start = ix;
                    ix += 1;
                    while matches!(items.get(ix), Some(Item::Tool(_)))
                        && self.plan_at != Some(ix)
                        && self.thinking.get(th).is_none_or(|t| t.at > ix)
                    {
                        ix += 1;
                    }
                    rows.push(Row::Work(at(start), at(ix - 1)));
                    continue;
                }
                Item::Msg {
                    role: Role::User, ..
                } => {
                    if let Some(t) = changed(cur) {
                        rows.push(Row::Changed(t));
                    }
                    muted.resize(rows.len(), reverted(cur));
                    cur = turn(user_n);
                    rows.push(Row::User(at(ix), user_n));
                    user_n += 1;
                }
                item => {
                    if is_cleared(item) {
                        forgotten = rows.len();
                    }
                    rows.push(Row::Item(at(ix)));
                }
            }
            ix += 1;
        }
        rows.extend((th..self.thinking.len()).map(Row::Thinking));
        if self.live.is_some() {
            rows.push(Row::Live);
        }
        if !plan_done {
            rows.push(Row::Plan);
        }
        if let Some(t) = changed(cur) {
            rows.push(Row::Changed(t));
        }
        muted.resize(rows.len(), reverted(cur));
        if working {
            rows.push(Row::Working);
        }
        if self.turn_error.is_some() {
            rows.push(Row::Error);
        }
        rows.into_iter()
            .enumerate()
            .map(|(i, row)| TlRow {
                row,
                muted: i < forgotten || muted.get(i).copied().unwrap_or(false),
            })
            .collect()
    }

    /// The agent knows of no conversation: nothing was said since it was cleared.
    pub fn cleared(&self) -> bool {
        let told =
            |i: &&Item| is_cleared(i) || matches!(i, Item::Msg { role, .. } if *role == Role::User);
        self.items.iter().rev().find(told).is_some_and(is_cleared)
    }

    /// Where the turn holding item `ix` starts: at its user message.
    pub(crate) fn turn_start(&self, ix: usize) -> usize {
        let user = |i: &Item| {
            matches!(
                i,
                Item::Msg {
                    role: Role::User,
                    ..
                }
            )
        };
        self.items[..ix].iter().rposition(user).unwrap_or(0)
    }

    /// The step at `ix` is on the card right below it: it waits for approval, or is a question.
    pub(crate) fn asked(&self, ix: usize) -> bool {
        matches!(
            (self.items.get(ix), self.items.get(ix + 1)),
            (Some(Item::Tool(t)), Some(Item::Approval(a)))
                if a.call_id.as_ref() == Some(&t.call_id)
                    && (a.resolved.is_none() || !a.questions.is_empty())
        )
    }

    /// The approval at `ix` only says that the step right above it was allowed.
    pub(crate) fn allowed(&self, ix: usize) -> bool {
        let step = ix.checked_sub(1).and_then(|i| self.items.get(i));
        matches!(
            (step, self.items.get(ix)),
            (Some(Item::Tool(t)), Some(Item::Approval(a)))
                if a.call_id.as_ref().is_none_or(|id| *id == t.call_id)
                    && a.questions.is_empty()
                    && a.resolved.is_some_and(|d| d != ApprovalDecision::Deny)
        )
    }

    /// The steps the chat lists among these items of the turn starting at `turn`. Left out is what
    /// a card in the same turn shows: what [`Self::asked`] covers, the plan's updates, a
    /// sub-thread's start and the waits on it (unless they failed).
    pub(crate) fn steps<'a>(
        &'a self,
        range: Range<usize>,
        turn: usize,
        kids: &'a [Kid],
    ) -> impl Iterator<Item = (usize, &'a ToolItem)> {
        let since = match self.items.get(turn) {
            Some(Item::Msg { at, .. }) => *at,
            _ => 0,
        };
        let plan = self.plan_at.is_some_and(|at| at >= turn)
            && self.plan.as_ref().is_some_and(|p| !p.is_empty());
        let on_card = move |t: &ToolItem| {
            if t.name.eq_ignore_ascii_case("todowrite") {
                return plan;
            }
            // A start returns the sub-thread's id; a wait is given it. A start that has not
            // returned is about to be a card.
            let text = match own_tool(&t.name) {
                Some("spawn_thread") => match &t.output {
                    Some(out) => out,
                    None => return true,
                },
                Some("wait_thread") => &t.input_json,
                _ => return false,
            };
            kids.iter()
                .any(|k| k.created_at >= since && text.contains(k.id))
        };
        range.filter_map(move |ix| match &self.items[ix] {
            Item::Tool(t) if !self.asked(ix) && (t.ok == Some(false) || !on_card(t)) => {
                Some((ix, t))
            }
            _ => None,
        })
    }

    /// When the current turn began: the last user message.
    pub fn working_since(&self) -> Option<i64> {
        self.items.iter().rev().find_map(|i| match i {
            Item::Msg {
                role: Role::User,
                at,
                ..
            } => Some(*at),
            _ => None,
        })
    }
}

pub(crate) fn hash(s: &str) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

fn md_style(pal: &theme::Palette) -> TextViewStyle {
    let code = StyleRefinement::default()
        .bg(pal.code_bg)
        .border_1()
        .border_color(pal.border)
        .rounded(px(8.))
        .px(px(12.))
        .py(px(8.))
        .font_family(theme::mono())
        .text_size(px(theme::code_block_size()));
    TextViewStyle {
        highlight_theme: theme::highlight_theme(),
        ..Default::default()
    }
    .paragraph_gap(rems(0.6))
    .heading_font_size(|level, base| match level {
        1 => base * 1.45,
        2 => base * 1.25,
        3 => base * 1.1,
        _ => base,
    })
    .code_block(code)
}

pub(crate) fn markdown(id: impl Into<ElementId>, text: &str, pal: &theme::Palette) -> TextView {
    styled(TextView::markdown(id, text.to_owned()), pal)
}

/// Bunshn's markdown look on a text view.
pub(crate) fn styled(view: TextView, pal: &theme::Palette) -> TextView {
    let inline = StyleRefinement::default()
        .bg(pal.code_bg)
        .font_family(theme::mono())
        .text_size(px(theme::code_block_size() - 1.));
    view
        // Chat overrides this with Bunshn's bounded image loader.
        .image_source(|_| ImageSource::from(|_: &mut Window, _: &mut App| None))
        .style(md_style(pal))
        .inline_code_style(inline)
        .code_block_actions(|cb, _, cx| {
            let code = cb.code();
            let pal = palette(cx);
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(px(crate::theme::text::XS))
                .text_color(pal.muted_fg)
                .children(cb.lang().filter(|l| !l.is_empty()).map(|l| div().child(l)))
                .child(
                    Clipboard::new(ElementId::Name(format!("copy-{}", hash(&code)).into()))
                        .value(code)
                        .tooltip("Copy"),
                )
        })
}

/// A message's clock time, shown while the message is hovered (it keeps its space, so nothing
/// shifts).
pub(crate) fn hover_time(at: i64, group: SharedString, pal: &theme::Palette) -> Div {
    div()
        .h(px(16.))
        .text_size(px(crate::theme::text::XS))
        .text_color(pal.muted_fg)
        .opacity(0.)
        .group_hover(group, |s| s.opacity(1.))
        .child(clock_time(at, chrono::Local::now()))
}

/// `14:05` today, `3 Dec 14:05` on other days of this year, else with the year.
pub(crate) fn clock_time(ms: i64, now: chrono::DateTime<chrono::Local>) -> String {
    use chrono::{Datelike as _, TimeZone as _};
    let Some(t) = chrono::Local.timestamp_millis_opt(ms).single() else {
        return String::new();
    };
    if t.date_naive() == now.date_naive() {
        t.format("%H:%M").to_string()
    } else if t.year() == now.year() {
        t.format("%-d %b %H:%M").to_string()
    } else {
        t.format("%-d %b %Y %H:%M").to_string()
    }
}

impl BunshnApp {
    /// Bring the list in line with the timeline's rows in one splice, so measured heights and
    /// the scroll place survive. Cheap: one pass over the items.
    pub(crate) fn sync_timeline(&mut self, working: bool) {
        let rows = with_cards(
            self.tl.rows(&self.turns, working),
            &self.tl,
            &self.kid_cards(),
        );
        let root = self.thread_root();
        let rows = pared(
            rows,
            &self.tl,
            self.settings.chat_detail,
            working,
            |a, b| {
                let own = |i: &Item| matches!(i, Item::Tool(t) if own_tool(&t.name).is_some());
                self.tl.items[a..=b].iter().any(own) && !self.places(&(a..b + 1), &root).is_empty()
            },
        );
        if let Some((range, count)) = splice(&self.tl_rows, &rows) {
            self.tl_list.splice(range, count);
        }
        self.tl_rows = rows;
    }

    /// The chat as a GPUI list: only rows on screen are built.
    pub(crate) fn render_timeline(&self, working: bool, cx: &mut Context<Self>) -> AnyElement {
        if self.tl_rows.is_empty() && !self.loading {
            return self.render_empty(cx);
        }
        let visible_images = Visibility::default();
        let seen = visible_images.clone();
        div()
            .id("timeline")
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                list(
                    self.tl_list.clone(),
                    cx.processor(move |app: &mut Self, ix: usize, _, cx| {
                        app.render_tl_row(ix, working, &seen, cx)
                    }),
                )
                .flex_1()
                .min_h_0()
                .pt_4()
                .pb_2(),
            )
            .child(visible_images.finish(self.linked_images.clone()))
            .child(self.note_ask())
            .into_any_element()
    }

    fn render_tl_row(
        &self,
        ix: usize,
        working: bool,
        visible_images: &Visibility,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(&TlRow { row, muted }) = self.tl_rows.get(ix) else {
            return div().into_any_element();
        };
        let pal = palette(cx);
        let items = &self.tl.items;
        let image_workspace = || self.image_workspace().map(Rc::<Path>::from);
        let el = match row {
            Row::LoadEarlier => div()
                .flex()
                .justify_center()
                .child(
                    Button::new("load-earlier")
                        .ghost()
                        .small()
                        .child("Load earlier messages")
                        .on_click(cx.listener(|app, _, _, cx| app.load_earlier(cx))),
                )
                .into_any_element(),
            Row::Thinking(i) => match self.tl.thinking.get(i) {
                Some(t) => self.render_thinking(i, t, cx),
                None => div().into_any_element(),
            },
            Row::Plan => match self.tl.plan.as_deref() {
                Some(p) => self.render_plan(p, working, cx),
                None => div().into_any_element(),
            },
            Row::Work(a, b) => {
                self.render_work_group(a.ix..b.ix + 1, &self.thread_root(), working, cx)
            }
            Row::Changed(t) => match self.turns.get(t) {
                Some(t) => self.render_changed_row(t, cx),
                None => div().into_any_element(),
            },
            Row::User(a, n) => match items.get(a.ix) {
                Some(Item::Msg { text, at, .. }) => {
                    self.render_user_msg(a.ix, n as u32, text, *at, self.turns.get(n), cx)
                }
                _ => div().into_any_element(),
            },
            Row::Item(a) => match items.get(a.ix) {
                Some(Item::Approval(ap)) => self.render_approval(ap, self.selected_thread(), cx),
                // A child thread's report: a heading line, then its reply.
                Some(Item::Msg {
                    role: Role::System,
                    text,
                    prepared,
                    ..
                }) if let Some((head, body)) = text.split_once("\n\n") => div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .px_3()
                    .py_2()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(pal.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(crate::theme::text::SM))
                            .text_color(pal.muted_fg)
                            .child(icon("list-tree").with_size(px(13.)))
                            .child(head.to_owned()),
                    )
                    .child({
                        let message = prepared.prepare(body, image_workspace().as_ref(), false);
                        self.rich_text(format!("note{}", a.key), message.markdown(body), &pal, cx)
                    })
                    .into_any_element(),
                Some(item) if is_cleared(item) => {
                    let line = || div().flex_1().h(px(1.)).bg(pal.border);
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .text_size(px(crate::theme::text::SM))
                        .text_color(pal.muted_fg)
                        .child(line())
                        .child(CONTEXT_CLEARED)
                        .child(line())
                        .into_any_element()
                }
                Some(Item::Msg {
                    role: Role::System,
                    text,
                    ..
                }) => div()
                    .flex()
                    .justify_center()
                    .text_size(px(crate::theme::text::SM))
                    .text_color(pal.muted_fg)
                    .child(text.clone())
                    .into_any_element(),
                Some(Item::Msg {
                    text, at, prepared, ..
                }) => {
                    let group = SharedString::from(format!("amsg-{}", a.key));
                    let message = prepared.prepare(text, image_workspace().as_ref(), true);
                    div()
                        .group(group.clone())
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(self.gallery_message(
                            format!("msg{}", a.key),
                            text,
                            &message,
                            visible_images,
                            &pal,
                            cx,
                        ))
                        .when(self.settings.show_timestamps, |d| {
                            d.child(hover_time(*at, group, &pal))
                        })
                        .into_any_element()
                }
                _ => div().into_any_element(),
            },
            Row::Live => match &self.tl.live {
                // Image markup is prepared after completion, once the full message is available.
                Some(live) => self
                    .chat_markdown(&format!("live-{}", live.message_id), &live.text, &pal, cx)
                    .stream_fade(!theme::reduce_motion())
                    .into_any_element(),
                None => div().into_any_element(),
            },
            Row::Working => {
                let secs = self
                    .tl
                    .working_since()
                    .map_or(0, |t| (now_ms() - t).max(0) / 1000);
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(crate::theme::text::MD))
                    .text_color(pal.muted_fg)
                    .child(crate::sidebar::spinner(&pal, 14.))
                    .child(format!("Working for {}", fmt_secs(secs)))
                    .into_any_element()
            }
            Row::Error => self.render_turn_error(cx),
            Row::Kid(key) => self.render_kid(key, cx),
        };
        self.chat_row()
            .when(ix > 0, |d| d.pt(px(14.)))
            .when(muted, |d| d.opacity(0.5))
            .child(el)
            .into_any_element()
    }

    /// An empty chat row, in the font picked for chats.
    pub(crate) fn chat_row(&self) -> Div {
        div()
            .px_4()
            .font_family(if self.settings.chat_font.is_empty() {
                theme::sans()
            } else {
                self.settings.chat_font.clone().into()
            })
            .text_size(px(self.settings.chat_font_size))
            .line_height(relative(self.settings.chat_line_height.factor()))
    }

    fn render_turn_error(&self, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let Some(err) = &self.tl.turn_error else {
            return div().into_any_element();
        };
        // Resend the turn's prompt as it was, or put it in the composer to change first.
        let actions = self
            .tl
            .last_prompt()
            .filter(|_| self.idle() && self.connected())
            .map(|p| {
                let (retry, edit) = (p.to_owned(), p.to_owned());
                [
                    Button::new("turn-retry")
                        .ghost()
                        .xsmall()
                        .icon(icon("rotate-ccw"))
                        .label("Retry")
                        .on_click(cx.listener(move |app, _, window, cx| {
                            if let Some(id) = app.selected.clone() {
                                app.send_message(message(id, retry.clone()), window, cx);
                            }
                        })),
                    Button::new("turn-edit")
                        .ghost()
                        .xsmall()
                        .icon(icon("pencil"))
                        .label("Edit and resend")
                        .on_click(cx.listener(move |app, _, window, cx| {
                            if let Some(id) = app.selected.clone() {
                                app.restore(message(id, edit.clone()), window, cx);
                            }
                            app.input.update(cx, |i, cx| i.focus(window, cx));
                        })),
                ]
            });
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(px(crate::theme::text::MD))
            .text_color(pal.error_fg)
            .child(icon("circle-x").with_size(Size::Size(px(crate::theme::glyph::MD))))
            .child(error_text(err))
            .children(actions.into_iter().flatten())
            .into_any_element()
    }

    pub(crate) fn render_no_thread(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.projects.iter().all(|p| p.main_thread().is_none()) {
            return self.render_onboarding(cx);
        }
        let pal = palette(cx);
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .text_color(pal.muted_fg)
            .child(icon("message-square").with_size(Size::Size(px(crate::theme::glyph::XL))))
            .child(
                div()
                    .mt(px(6.))
                    .text_size(px(crate::theme::text::XL))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.foreground)
                    .child("No thread selected"),
            )
            .child(
                div()
                    .text_size(px(crate::theme::text::MD))
                    .child("Pick one from the sidebar, or press Ctrl+N to start a new thread."),
            )
            .into_any_element()
    }

    /// An empty thread or draft: a hint and the keys that matter.
    pub(crate) fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.projects.is_empty() {
            return self.render_onboarding(cx);
        }
        let pal = palette(cx);
        let project = self
            .cview()
            .and_then(|v| self.project(&v.project_id))
            .map(|p| p.name.as_str());
        let key = |k: &'static str, what: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(5.))
                        .border_1()
                        .border_color(pal.border)
                        .bg(pal.card)
                        .font_family(theme::mono())
                        .text_size(px(crate::theme::text::XS))
                        .child(k),
                )
                .child(what)
        };
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .text_color(pal.muted_fg)
            .child(
                icon("sparkles")
                    .with_size(Size::Size(px(crate::theme::glyph::XL)))
                    .text_color(pal.primary),
            )
            .child(
                div()
                    .mt(px(6.))
                    .text_size(px(crate::theme::text::XL))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.foreground)
                    .child(match project {
                        Some(name) => format!("What should we work on in {name}?"),
                        None => "What should we work on?".to_owned(),
                    }),
            )
            .children(project.map(|_| {
                div()
                    .text_size(px(crate::theme::text::MD))
                    .child("Describe a task, or mention files with @.")
            }))
            .child(
                div()
                    .mt(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .text_size(px(crate::theme::text::SM))
                    .child(key("Ctrl+N", "New thread"))
                    .child(key("Enter", "Send, Shift+Enter for a new line"))
                    .child(key("Ctrl+K", "Command palette")),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bunshn_protocol::{Approval, Message, ThreadId, ToolCall};

    #[core::prelude::v1::test]
    fn clock_times() {
        use chrono::TimeZone as _;
        let now = chrono::Local
            .with_ymd_and_hms(2026, 12, 3, 18, 0, 0)
            .unwrap();
        let ms = |y, mo, d, h, mi| {
            chrono::Local
                .with_ymd_and_hms(y, mo, d, h, mi, 0)
                .unwrap()
                .timestamp_millis()
        };
        assert_eq!(clock_time(ms(2026, 12, 3, 9, 5), now), "09:05");
        assert_eq!(clock_time(ms(2026, 11, 28, 14, 30), now), "28 Nov 14:30");
        assert_eq!(clock_time(ms(2025, 1, 2, 7, 0), now), "2 Jan 2025 07:00");
    }

    fn msg(id: i64) -> Message {
        Message {
            id,
            thread_id: ThreadId("t".into()),
            role: Role::Assistant,
            text: format!("m{id}"),
            created_at: 0,
            message_id: None,
        }
    }

    fn kid<'a>(id: &'a str, created_at: i64, title: &'a str) -> Kid<'a> {
        Kid {
            id,
            created_at,
            title,
        }
    }

    fn call(id: &str, after: i64) -> ToolCall {
        ToolCall {
            thread_id: ThreadId("t".into()),
            call_id: id.into(),
            name: "Bash".into(),
            input_summary: String::new(),
            input_json: String::new(),
            ok: None,
            output_excerpt: None,
            after_message_id: after,
            started_at: 0,
            finished_at: None,
        }
    }

    #[core::prelude::v1::test]
    fn tool_calls_follow_their_message_and_approvals_follow_calls() {
        let st = TimelineState::from_timeline(Timeline {
            messages: vec![msg(5), msg(9)],
            tool_calls: vec![call("a", 5), call("b", 5), call("c", 9), call("z", 0)],
            approvals: vec![Approval {
                approval_id: ApprovalId("ap".into()),
                thread_id: ThreadId("t".into()),
                call_id: Some("b".into()),
                tool_name: "Bash".into(),
                input_summary: String::new(),
                input_json: String::new(),
                questions: Vec::new(),
            }],
            plan: None,
            plan_after_message_id: None,
        });
        let seq: Vec<String> = st
            .items
            .iter()
            .map(|i| match i {
                Item::Msg { text, .. } => text.clone(),
                Item::Tool(t) => t.call_id.clone(),
                Item::Approval(a) => format!("ap:{}", a.id.0),
            })
            .collect();
        assert_eq!(seq, ["z", "m5", "a", "b", "ap:ap", "m9", "c"]);
        assert!(st.pending_approval().is_some());
    }

    #[core::prelude::v1::test]
    fn final_message_replaces_live_text() {
        let mut st = TimelineState::default();
        st.delta("m1", "he");
        st.delta("m1", "llo");
        assert_eq!(st.live.as_ref().unwrap().text, "hello");
        st.apply(Event::MessageAppended {
            thread_id: ThreadId("t".into()),
            role: Role::Assistant,
            text: "hello".into(),
            message_id: Some("m1".into()),
        });
        assert!(st.live.is_none());
        assert_eq!(st.items.len(), 1);
    }

    #[core::prelude::v1::test]
    fn reasoning_stretches_end_at_text_and_close_with_the_turn() {
        let mut st = TimelineState::default();
        st.reasoning("a");
        st.reasoning("b");
        st.thinking[0].open = true;
        st.delta("m1", "hi");
        st.apply(Event::MessageAppended {
            thread_id: ThreadId("t".into()),
            role: Role::Assistant,
            text: "hi".into(),
            message_id: Some("m1".into()),
        });
        st.reasoning("c");
        let rows: Vec<_> = st
            .thinking
            .iter()
            .map(|t| (t.at, t.text.as_str()))
            .collect();
        assert_eq!(rows, [(0, "ab"), (1, "c")]);
        assert!(st.thinking[0].ended.is_some() && st.thinking[1].ended.is_none());
        st.apply(Event::TurnCompleted {
            thread_id: ThreadId("t".into()),
            turn_id: bunshn_protocol::TurnId("u".into()),
            ok: true,
            error: None,
            usage: None,
        });
        assert!(st.thinking.iter().all(|t| t.ended.is_some() && !t.open));
    }

    #[core::prelude::v1::test]
    fn older_page_goes_on_top_and_places_the_plan() {
        let page = |messages, tool_calls| Timeline {
            messages,
            tool_calls,
            approvals: Vec::new(),
            plan: Some(Vec::new()),
            // The plan followed message 2, which only the older page holds.
            plan_after_message_id: Some(2),
        };
        let mut st =
            TimelineState::from_page(page(vec![msg(5), msg(9)], vec![call("c", 5)]), true, 3);
        assert_eq!(
            (st.plan_at, st.first_id, st.users_before),
            (Some(0), Some(5), 3)
        );
        st.prepend(page(vec![msg(1), msg(2)], vec![call("z", 0)]), false, 0);
        let seq: Vec<String> = st
            .items
            .iter()
            .map(|i| match i {
                Item::Msg { text, .. } => text.clone(),
                Item::Tool(t) => t.call_id.clone(),
                Item::Approval(a) => format!("ap:{}", a.id.0),
            })
            .collect();
        assert_eq!(seq, ["z", "m1", "m2", "m5", "c", "m9"]);
        // Right after m2.
        assert_eq!(st.plan_at, Some(3));
        assert_eq!((st.more, st.first_id, st.users_before), (false, Some(1), 0));
    }

    fn user(id: i64) -> Message {
        Message {
            role: Role::User,
            ..msg(id)
        }
    }

    fn turn(files_changed: u32, reverted: bool) -> TurnInfo {
        TurnInfo {
            turn_id: bunshn_protocol::TurnId("u".into()),
            thread_id: ThreadId("t".into()),
            started_at: 0,
            finished_at: Some(1),
            ok: Some(true),
            has_checkpoint: true,
            reverted,
            files_changed,
            additions: 0,
            deletions: 0,
            usage: None,
        }
    }

    /// Rows with item positions instead of keys, for asserting.
    fn shape(rows: &[TlRow]) -> Vec<String> {
        rows.iter()
            .map(|r| {
                let s = match r.row {
                    Row::LoadEarlier => "load".to_owned(),
                    Row::Thinking(i) => format!("think{i}"),
                    Row::Plan => "plan".to_owned(),
                    Row::Work(a, b) => format!("work{}-{}", a.ix, b.ix),
                    Row::User(a, n) => format!("user{}#{n}", a.ix),
                    Row::Item(a) => format!("item{}", a.ix),
                    Row::Changed(t) => format!("changed{t}"),
                    Row::Live => "live".to_owned(),
                    Row::Working => "working".to_owned(),
                    Row::Error => "error".to_owned(),
                    Row::Kid(k) => {
                        let id = ["a", "b"].into_iter().find(|id| hash(id) == k);
                        format!("kid-{}", id.unwrap_or("?"))
                    }
                };
                if r.muted { format!("~{s}") } else { s }
            })
            .collect()
    }

    #[core::prelude::v1::test]
    fn rows_group_work_place_the_plan_and_mark_turns() {
        let mut st = TimelineState::from_page(
            Timeline {
                messages: vec![user(1), msg(2), user(3), msg(4)],
                tool_calls: vec![call("a", 2), call("b", 2), call("c", 4)],
                approvals: Vec::new(),
                plan: Some(vec![PlanEntry {
                    content: "p".into(),
                    status: bunshn_protocol::PlanStatus::Pending,
                }]),
                plan_after_message_id: Some(2),
            },
            true,
            0,
        );
        // Items: u1 m2 a b u3 m4 c; a reasoning stretch before c splits nothing (c is alone).
        st.thinking.push(Thinking {
            at: 6,
            text: "t".into(),
            started: 0,
            ended: Some(1),
            open: false,
        });
        st.delta("m9", "hi");
        st.turn_error = Some("failed".into());
        // Turn 0 changed files and was rewound; turn 1 changed files.
        let turns = [turn(2, true), turn(1, false)];
        assert_eq!(
            shape(&st.rows(&turns, true)),
            [
                "load",
                "~user0#0",
                "~item1",
                "~plan",
                "~work2-3",
                "~changed0",
                "user4#1",
                "item5",
                "think0",
                "work6-6",
                "live",
                "changed1",
                "working",
                "error"
            ]
        );
    }

    #[core::prelude::v1::test]
    fn what_the_agent_forgot_is_muted() {
        let mut st = TimelineState::from_timeline(Timeline {
            messages: vec![
                user(1),
                msg(2),
                Message {
                    role: Role::System,
                    text: CONTEXT_CLEARED.into(),
                    ..msg(3)
                },
            ],
            tool_calls: Vec::new(),
            approvals: Vec::new(),
            plan: None,
            plan_after_message_id: None,
        });
        assert!(st.cleared());
        assert_eq!(shape(&st.rows(&[], false)), ["~user0#0", "~item1", "item2"]);
        st.items.push(Item::message(Role::User, "more".into(), 4));
        assert!(!st.cleared());
        assert_eq!(
            shape(&st.rows(&[], false)),
            ["~user0#0", "~item1", "item2", "user3#1"]
        );
    }

    #[core::prelude::v1::test]
    fn less_detail_keeps_failures_final_replies_and_questions() {
        let mut st = TimelineState::from_timeline(Timeline {
            messages: vec![user(1), msg(2), msg(3), user(4), msg(5), msg(6)],
            tool_calls: vec![call("a", 2), call("b", 3), call("c", 5)],
            approvals: Vec::new(),
            plan: None,
            plan_after_message_id: None,
        });
        // Items: u0 m1 a2 m3 b4 u5 m6 c7 m8.
        let Item::Tool(a) = &mut st.items[2] else {
            panic!("a step")
        };
        a.ok = Some(false);
        st.live = Some(Live {
            message_id: "9".into(),
            text: "and".into(),
        });
        let pared = |st: &TimelineState, detail, working, leads: usize| {
            shape(&super::pared(
                st.rows(&[], working),
                st,
                detail,
                working,
                |a, _| a == leads,
            ))
        };
        use ChatDetail::*;
        assert_eq!(pared(&st, Little, true, 0), shape(&st.rows(&[], true)));
        // The failed step stays, and one that leads somewhere.
        assert_eq!(
            pared(&st, Failed, true, 7),
            [
                "user0#0", "item1", "work2-2", "item3", "user5#1", "item6", "work7-7", "item8",
                "live", "working"
            ]
        );
        // The turn that goes on has no final reply yet.
        assert_eq!(
            pared(&st, Minimal, true, 7),
            ["user0#0", "item3", "user5#1", "working"]
        );
        st.live = None;
        assert_eq!(
            pared(&st, Minimal, false, 7),
            ["user0#0", "item3", "user5#1", "item8"]
        );
        // A question stays, with the text right before it.
        st.items.push(Item::Approval(ApprovalItem::new(
            ApprovalId("q".into()),
            None,
            "Bash".into(),
            "ls".into(),
            "{}".into(),
        )));
        assert_eq!(
            pared(&st, Minimal, true, 7),
            ["user0#0", "item3", "user5#1", "item8", "item9", "working"]
        );
    }

    #[core::prelude::v1::test]
    fn sub_thread_cards_sit_where_the_sub_thread_started() {
        let at = |id: i64, role: Role, text: &str| Message {
            role,
            text: text.into(),
            created_at: id * 10,
            ..msg(id)
        };
        let mut st = TimelineState::from_timeline(Timeline {
            messages: vec![
                at(1, Role::User, "go"),
                at(2, Role::Assistant, "started two"),
                at(3, Role::System, "\u{201c}A\u{201d} finished:\n\nIts reply"),
                at(
                    4,
                    Role::System,
                    "\u{201c}B\u{201d} stopped without finishing.",
                ),
                // A deleted sub-thread has no card, so its report stays; so do other notes.
                at(
                    5,
                    Role::System,
                    "\u{201c}Gone\u{201d} finished:\n\nIts reply",
                ),
                at(6, Role::System, "Note\n\nwith two parts"),
                at(7, Role::User, "more"),
            ],
            // Waiting on A, then on B: their reports fell between the calls.
            tool_calls: vec![call("a", 2), call("b", 3), call("c", 4)],
            approvals: Vec::new(),
            plan: None,
            plan_after_message_id: None,
        });
        st.live = Some(Live {
            message_id: "8".into(),
            text: "Both".into(),
        });
        // One started between the first prompt and the reply, one after every message.
        let kids = [kid("a", 15, "A"), kid("b", 99, "B")];
        let rows = with_cards(st.rows(&[], true), &st, &kids);
        // The three calls are one run. The last card stays above the reply being streamed, where
        // it will be once that is a message.
        assert_eq!(
            shape(&rows),
            [
                "user0#0", "kid-a", "item1", "work2-6", "item7", "item8", "user9#1", "kid-b",
                "live", "working"
            ]
        );
    }

    #[core::prelude::v1::test]
    fn steps_that_a_card_shows_are_not_listed() {
        let at = |id: i64, role: Role| Message {
            role,
            created_at: id * 10,
            ..msg(id)
        };
        let step = |id: &str, after: i64, name: &str| ToolCall {
            name: name.into(),
            input_json: r#"{"thread_id":"a"}"#.into(),
            output_excerpt: Some(r#"{"thread_id":"a"}"#.into()),
            ..call(id, after)
        };
        let mut st = TimelineState::from_timeline(Timeline {
            messages: vec![at(1, Role::User), at(2, Role::Assistant), at(3, Role::User)],
            tool_calls: vec![
                step("plan", 1, "TodoWrite"),
                step("read", 1, "Read"),
                step("start", 1, "mcp__bunshn__spawn_thread"),
                step("wait", 2, "bunshn.wait_thread"),
                step("again", 3, "mcp__bunshn__wait_thread"),
                step("plan2", 3, "TodoWrite"),
            ],
            approvals: Vec::new(),
            plan: Some(vec![PlanEntry {
                content: "p".into(),
                status: bunshn_protocol::PlanStatus::Pending,
            }]),
            plan_after_message_id: Some(1),
        });
        let kids = [kid("a", 15, "A")];
        // The first turn has both cards. In the next one they are far up, so its steps stay.
        let steps = |st: &TimelineState, range, turn| -> Vec<String> {
            let listed = st.steps(range, turn, &kids);
            listed.map(|(_, t)| t.call_id.clone()).collect()
        };
        assert_eq!(steps(&st, 1..4, st.turn_start(1)), ["read"]);
        assert_eq!(steps(&st, 7..9, st.turn_start(7)), ["again", "plan2"]);
        let rows = |st: &TimelineState| shape(&with_cards(st.rows(&[], false), st, &kids));
        assert_eq!(
            rows(&st),
            [
                "user0#0", "plan", "work1-3", "kid-a", "item4", "user6#1", "work7-8"
            ]
        );
        // A start that has not returned is not listed either; a wait that failed is.
        for (ix, ok, output) in [(3, None, None), (5, Some(false), Some("gone".to_owned()))] {
            if let Item::Tool(t) = &mut st.items[ix] {
                (t.ok, t.output) = (ok, output);
            }
        }
        assert_eq!(steps(&st, 1..4, 0), ["read"]);
        assert_eq!(rows(&st)[5], "work5-5");
        // What waits for approval is on its card, and a step again once allowed.
        for call in ["read", "start"] {
            st.add_approval(ApprovalItem::new(
                ApprovalId(call.into()),
                Some(call.into()),
                String::new(),
                String::new(),
                String::new(),
            ));
        }
        let mut decide = |ix: usize, d| {
            if let Item::Approval(a) = &mut st.items[ix] {
                a.resolved = Some(d);
            }
            (steps(&st, 1..5, 0), rows(&st)[2..].to_vec())
        };
        let (listed, after) = decide(5, ApprovalDecision::AllowOnce);
        assert!(listed.is_empty());
        // The start that was allowed is gone with its note: the card says it.
        assert_eq!(after[..2], ["item3", "kid-a"]);
        let (listed, after) = decide(3, ApprovalDecision::AllowOnce);
        assert_eq!(listed, ["read"]);
        assert_eq!(after[..3], ["work1-2", "item3", "kid-a"]);
    }

    #[core::prelude::v1::test]
    fn splices_cover_only_what_changed() {
        assert_eq!(splice(&[1, 2, 3], &[1, 2, 3]), None);
        assert_eq!(splice(&[1, 2], &[1, 2, 3]), Some((2..2, 1)));
        assert_eq!(splice(&[0, 5, 6], &[0, 3, 4, 5, 6]), Some((1..1, 2)));
        assert_eq!(splice(&[1, 2, 3], &[1, 9, 3]), Some((1..2, 1)));
        assert_eq!(splice(&[1, 1], &[1]), Some((1..2, 0)));
        assert_eq!(splice::<i32>(&[], &[]), None);

        // An older page goes in under "Load earlier": the loaded rows keep their identity.
        let page = |messages| Timeline {
            messages,
            tool_calls: Vec::new(),
            approvals: Vec::new(),
            plan: None,
            plan_after_message_id: None,
        };
        let mut st = TimelineState::from_page(page(vec![user(5), msg(6)]), true, 1);
        let old = st.rows(&[], false);
        st.prepend(page(vec![user(1), msg(2)]), true, 0);
        let new = st.rows(&[], false);
        assert_eq!(splice(&old, &new), Some((1..1, 2)));
        // A streamed reply only adds at the end.
        st.delta("m", "x");
        assert_eq!(splice(&new, &st.rows(&[], false)), Some((5..5, 1)));
    }

    /// Row building is one pass: 2000 messages (plus tool calls) take well under a frame.
    #[core::prelude::v1::test]
    fn rows_for_a_long_thread_are_linear() {
        let n = 2000;
        let messages: Vec<Message> = (1..=n)
            .map(|i| if i % 2 == 1 { user(i) } else { msg(i) })
            .collect();
        let tool_calls: Vec<ToolCall> = (2..=n)
            .step_by(2)
            .map(|i| call(&format!("c{i}"), i))
            .collect();
        let mut st = TimelineState::from_page(
            Timeline {
                messages,
                tool_calls,
                approvals: Vec::new(),
                plan: None,
                plan_after_message_id: None,
            },
            false,
            0,
        );
        for i in 0..50 {
            st.thinking.push(Thinking {
                at: i * 60,
                text: String::new(),
                started: 0,
                ended: Some(0),
                open: false,
            });
        }
        let turns: Vec<TurnInfo> = (0..n / 2).map(|_| turn(1, false)).collect();
        let t = std::time::Instant::now();
        let rows = st.rows(&turns, false);
        let took = t.elapsed();
        // One row per message and tool run, plus reasoning and "Changed" rows: no more.
        assert_eq!(rows.len(), 3000 + 50 + 1000);
        assert_eq!(splice(&rows, &st.rows(&turns, false)), None);
        eprintln!("rows for {} items: {took:?}", st.items.len());
    }
}
