//! Timeline model (messages, tool calls, approvals, streaming text) and its rendering.

use std::{cell::OnceCell, ops::Range, path::Path, rc::Rc};

use bunshn_client::words::{error_text, fmt_secs, is_report, own_tool};
use bunshn_protocol::{
    ApprovalDecision, ApprovalId, CONTEXT_CLEARED, ChildReport, Event, GOAL_NOTE, HANDOFF,
    HalfAnswer, HandedOver, NOTE, NoteCard, PlanEntry, Question, Role, STEERED, Timeline, TurnInfo,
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
use crate::keymap::{Cmd, hint};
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

    /// What is filled in so far, for each question.
    pub(crate) fn half(&self, cx: &App) -> Vec<HalfAnswer> {
        let typed = |at: usize| {
            let input = self.other.get(at).and_then(Option::as_ref);
            input.map_or_else(String::new, |e| e.read(cx).value().to_string())
        };
        let picks = self.picks.iter().enumerate();
        picks
            .map(|(at, picks)| HalfAnswer {
                picks: picks.clone(),
                typed: typed(at),
            })
            .collect()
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
        /// The server's id; none for one that came since the page was loaded.
        id: Option<i64>,
        /// Unique for the app's life (see [`Item::key`]).
        key: u64,
        /// The user's, for a turn that ran already: it starts none.
        steered: bool,
        /// Bunshn's, about the thread's goal.
        goal: bool,
    },
    Tool(ToolItem),
    Approval(ApprovalItem),
    /// The agent got the conversation with the user message after it.
    HandedOver {
        info: HandedOver,
        at: i64,
        /// That message is on an earlier page.
        early: bool,
    },
    /// What the agent did with a note.
    Note {
        card: NoteCard,
        at: i64,
    },
}

static NEXT_KEY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl Item {
    pub fn message(role: Role, text: String, at: i64) -> Self {
        Self::Msg {
            role,
            text,
            at,
            prepared: MessageCache::default(),
            id: None,
            key: NEXT_KEY.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            steered: false,
            goal: false,
        }
    }

    /// [`Self::message`] as the server names it.
    fn named(role: Role, text: String, at: i64, message_id: Option<&str>) -> Self {
        let mut item = Self::message(role, text, at);
        if let Self::Msg { steered, goal, .. } = &mut item {
            *steered = message_id == Some(STEERED);
            *goal = message_id == Some(GOAL_NOTE);
        }
        item
    }

    /// A message of the user that starts a turn.
    pub(crate) fn is_user(&self) -> bool {
        matches!(
            self,
            Self::Msg {
                role: Role::User,
                steered: false,
                ..
            }
        )
    }

    /// The item's identity, which survives older pages being put in front of it.
    pub fn key(&self) -> u64 {
        match self {
            Self::Msg { key, .. } => *key,
            Self::Tool(t) => hash(&t.call_id),
            Self::Approval(a) => hash(&a.id.0),
            Self::HandedOver { info, .. } => hash(&format!("handoff {}", info.id)),
            Self::Note { card, .. } => hash(&format!("note {}", card.id)),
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
    Work(At, At, Run),
    /// A user message and its turn number (index into the turns).
    User(At, usize),
    /// Any other message, or an approval.
    Item(At),
    /// The header of a turn with agent work: its user message and turn number.
    Turn(At, usize, Fold),
    /// What a turn made or showed, to open: its first and last item, and the turn whose changed
    /// files go on the same line.
    Links(At, At, Option<usize>),
    /// "Changed N files" for the turn at this index.
    Changed(usize),
    Live,
    Error,
    /// What works below this chat (`crate::workers::key`).
    Worker(u64, Edge),
    /// The older finished rows of the block that begins with this one: how many, and whether they
    /// show.
    Older(u64, usize, bool),
    /// A fork or a side chat, by the hash of its thread id.
    Beside(u64),
    /// The card of an action that failed, by its run.
    Failed(u64),
    /// The first message, which waits for the worktree, and the card of what is done to it.
    Waiting,
    Setup,
    /// The conflicts in the thread's checkout.
    Merge,
    /// The branch was rebased, which can be undone or must be pushed.
    Rebased,
}

/// Where a row is in the frame it shares with those next to it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Edge {
    pub first: bool,
    pub last: bool,
}

/// How a run of steps is listed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Run {
    /// One line that says what was done; it opens to the steps.
    Summary,
    /// Its steps, with no line over them: every run in full detail, else the only run of an
    /// opened turn.
    Only,
}

/// Whether an ended turn shows its work.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fold {
    Open,
    Closed,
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

/// Where the row at the top of the view went when a splice replaces `range` of `old` and a card is
/// in it, or it is to stay in view (`hold`): its index in `new`, and whether it is that same row.
/// A card that was at the top is not followed; the row after it is.
fn moved_top(
    old: &[TlRow],
    new: &[TlRow],
    range: &Range<usize>,
    top: usize,
    hold: bool,
) -> Option<(usize, bool)> {
    let card = |r: &TlRow| matches!(r.row, Row::Worker(..) | Row::Beside(_));
    if !range.contains(&top) || !(hold || old[range.clone()].iter().any(card)) {
        return None;
    }
    old[top..].iter().enumerate().find_map(|(i, r)| {
        let found = (!card(r)).then(|| new.iter().position(|n| n.row == r.row))??;
        Some((found, i == 0))
    })
}

/// A thread under this one, with a row in the chat.
pub struct Kid<'a> {
    pub id: &'a str,
    /// Where in time its row goes.
    pub at: i64,
    pub title: &'a str,
    /// A fork or a side chat.
    pub beside: bool,
}

/// `rows` with a row for each step that began a worker (`worker` says which), in its place.
pub fn with_workers(
    rows: Vec<TlRow>,
    tl: &TimelineState,
    worker: impl Fn(&ToolItem) -> Option<u64>,
) -> Vec<TlRow> {
    // What waits for approval is on its card.
    let of = |ix: usize| match &tl.items[ix] {
        Item::Tool(t) if !tl.asked(ix) => worker(t),
        _ => None,
    };
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let (a, b, run) = match r.row {
            Row::Work(a, b, run) => (a, b, run),
            // That it was allowed shows on its row.
            Row::Item(a) if tl.allowed(a.ix) && of(a.ix - 1).is_some() => continue,
            _ => {
                out.push(r);
                continue;
            }
        };
        let mut from = a;
        for ix in a.ix..=b.ix {
            let at = |ix: usize| At {
                ix,
                key: tl.items[ix].key(),
            };
            let Some(key) = of(ix) else { continue };
            if from.ix < ix {
                let row = Row::Work(from, at(ix - 1), run);
                out.push(TlRow { row, ..r });
            }
            let row = Row::Worker(key, Edge::default());
            out.push(TlRow { row, ..r });
            if ix == b.ix {
                from.ix = ix + 1;
            } else {
                from = at(ix + 1);
            }
        }
        if from.ix <= b.ix {
            let row = Row::Work(from, b, run);
            out.push(TlRow { row, ..r });
        }
    }
    out
}

/// Workers one after another share a frame. In it the older ones that `may` fold do, unless the
/// user opened them.
fn blocks(
    rows: Vec<TlRow>,
    may: impl Fn(u64) -> bool,
    open: &std::collections::HashSet<u64>,
) -> Vec<TlRow> {
    let key = |r: &TlRow| match r.row {
        Row::Worker(key, _) => Some(key),
        _ => None,
    };
    let mut out = Vec::with_capacity(rows.len());
    for block in rows.chunk_by(|a, b| key(a).is_some() && key(b).is_some()) {
        let Some(first) = key(&block[0]) else {
            out.extend_from_slice(block);
            continue;
        };
        let start = out.len();
        let may: Vec<bool> = block.iter().filter_map(key).map(&may).collect();
        let folds = bunshn_client::workers::folds(&may);
        let n = folds.iter().filter(|f| **f).count();
        let open = open.contains(&first);
        if n > 0 {
            out.push(TlRow {
                row: Row::Older(first, n, open),
                muted: false,
            });
        }
        let shown = block.iter().zip(folds).filter(|(_, folds)| open || !folds);
        out.extend(shown.map(|(r, _)| *r));
        let end = out.len() - 1;
        for (ix, r) in out.iter_mut().enumerate().skip(start) {
            if let Row::Worker(_, edge) = &mut r.row {
                *edge = Edge {
                    first: ix == start,
                    last: ix == end,
                };
            }
        }
    }
    out
}

/// `rows` with one card per sub-thread (by [`Kid::at`]), each put where its latest turn began:
/// before the first message that came after it. What a card shows goes from the list: the steps
/// [`TimelineState::steps`] leaves out, the "Allowed" notes of those steps, and the server's notes
/// that a sub-thread ended (`Store::report_to_parent`).
pub fn with_cards(rows: Vec<TlRow>, tl: &TimelineState, kids: &[Kid]) -> Vec<TlRow> {
    let msg = |r: &Row| match r {
        Row::User(a, _) | Row::Item(a) => match tl.items.get(a.ix) {
            Some(Item::Msg { role, text, at, .. }) => Some((*role, text.as_str(), *at)),
            Some(Item::HandedOver { at, .. } | Item::Note { at, .. }) => {
                Some((Role::System, "", *at))
            }
            _ => None,
        },
        _ => None,
    };
    let reports = |text: &str| kids.iter().any(|k| is_report(text, k.title));
    let card = |k: &Kid| TlRow {
        row: match k.beside {
            true => Row::Beside(hash(k.id)),
            false => Row::Worker(hash(k.id), Edge::default()),
        },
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
            Row::Work(a, b, _) => tl.steps(a.ix..b.ix + 1, turn, kids).next().is_none(),
            Row::Item(a) if tl.allowed(a.ix) => {
                tl.steps(a.ix - 1..a.ix, turn, kids).next().is_none()
            }
            _ => m.is_some_and(|(role, text, _)| role == Role::System && reports(text)),
        };
        if on_card {
            continue;
        }
        // A streaming reply is newer than every card, as it will be once it is a message.
        let tail = matches!(r.row, Row::Live | Row::Error);
        while next < kids.len() && (tail || m.is_some_and(|(.., at)| at > kids[next].at)) {
            out.push(card(&kids[next]));
            next += 1;
        }
        // The steps on both sides of what went are one run.
        if let (Some(Row::Work(_, end, _)), Row::Work(_, last, _)) =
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

/// The cards about notes go below the reply of a turn that has ended.
fn notes_last(rows: Vec<TlRow>, tl: &TimelineState, working: bool) -> Vec<TlRow> {
    let is_note =
        |r: &TlRow| matches!(r.row, Row::Item(a) if matches!(tl.items[a.ix], Item::Note { .. }));
    if !rows.iter().any(is_note) {
        return rows;
    }
    let mut out = Vec::with_capacity(rows.len());
    let mut chunks = rows
        .chunk_by(|_, next| !matches!(next.row, Row::User(..)))
        .peekable();
    while let Some(chunk) = chunks.next() {
        let reply =
            |r: &TlRow| matches!(r.row, Row::Item(a) if matches!(tl.items[a.ix], Item::Msg { .. }));
        let last = chunk.iter().rposition(reply);
        match last.filter(|_| !working || chunks.peek().is_some()) {
            None => out.extend_from_slice(chunk),
            Some(last) => {
                let (before, after) = chunk.split_at(last + 1);
                out.extend(before.iter().filter(|r| !is_note(r)));
                out.extend(before.iter().filter(|r| is_note(r)));
                out.extend_from_slice(after);
            }
        }
    }
    out
}

/// `rows` as `detail` shows them, turn by turn. Once a turn with agent work has ended, its work
/// folds under a header below its user message. While it runs, the working line above the message
/// box has the step going on. [`ChatDetail::ShowAll`] is complete: turns start open and every step is
/// listed. What waits for the
/// user, questions, the reply right before either, the final reply and all that is not the
/// agent's work stay. [`ChatDetail::Minimal`] has no
/// headers and no work. A turn whose items `leads` somewhere ends with a row of those places.
fn pared(
    rows: Vec<TlRow>,
    tl: &TimelineState,
    detail: ChatDetail,
    working: bool,
    kids: &[Kid],
    turns: &[TurnInfo],
    leads: impl Fn(Range<usize>) -> bool,
) -> Vec<TlRow> {
    let approval = |r: &TlRow| match r.row {
        Row::Item(a) => match &tl.items[a.ix] {
            Item::Approval(ask) => Some(ask),
            _ => None,
        },
        _ => None,
    };
    let minimal = detail == ChatDetail::Minimal;
    let rows = notes_last(rows, tl, working);
    let mut out = Vec::with_capacity(rows.len() + 8);
    let mut chunks = rows
        .chunk_by(|_, next| !matches!(next.row, Row::User(..)))
        .peekable();
    while let Some(chunk) = chunks.next() {
        let user = match chunk[0].row {
            Row::User(a, n) => Some((a, n)),
            _ => None,
        };
        let turn = user.map_or(0, |(a, _)| a.ix);
        let last = chunks.peek().is_none();
        let asks = chunk
            .iter()
            .any(|r| approval(r).is_some_and(|a| a.resolved.is_none()));
        let running = last && (working || asks);
        // Which rows are agent work. From the end up: whether the next reply above is one to
        // keep. It ends its turn, or comes right before a question or what waits for the user.
        let mut reply = !running;
        let mut body = vec![false; chunk.len()];
        for (i, r) in chunk.iter().enumerate().rev() {
            body[i] = match r.row {
                Row::Work(..) | Row::Thinking(_) | Row::Plan => true,
                Row::Item(a) => match &tl.items[a.ix] {
                    Item::Approval(ask) => {
                        let stays = ask.resolved.is_none() || !ask.questions.is_empty();
                        reply |= stays;
                        !stays
                    }
                    Item::Msg {
                        role: Role::Assistant,
                        ..
                    } => !std::mem::take(&mut reply),
                    _ => false,
                },
                _ => false,
            };
        }
        // A turn that was stopped or failed stays open until the next one starts.
        let fold = match user {
            _ if running => Fold::Open,
            Some((a, n)) => {
                let stopped = last && turns.get(n).is_some_and(|t| t.ok == Some(false));
                let open = stopped || detail == ChatDetail::ShowAll;
                if tl.turn_open.get(&a.key).copied().unwrap_or(open) {
                    Fold::Open
                } else {
                    Fold::Closed
                }
            }
            None => Fold::Open,
        };
        // Whether the option lists this piece of work at all.
        let lists = |r: &TlRow| match (r.row, approval(r)) {
            _ if minimal => false,
            (_, Some(ask)) => {
                detail == ChatDetail::ShowAll
                    || detail == ChatDetail::Summarised
                        && ask.resolved == Some(ApprovalDecision::Deny)
            }
            _ => true,
        };
        let header = user.filter(|_| {
            !minimal && !running && chunk.iter().zip(&body).any(|(r, &b)| b && lists(r))
        });
        let start = out.len();
        for (i, r) in chunk.iter().enumerate() {
            let r = *r;
            let sought = matches!(r.row, Row::Item(a) if tl.shown == Some(a.key));
            let keep = if sought {
                true
            } else if !body[i] {
                // Minimal shows a reply only once its turn has ended.
                !(r.row == Row::Live && minimal && running)
            } else {
                fold != Fold::Closed && lists(&r)
            };
            if keep {
                out.push(r);
            }
            if i == 0
                && let Some((a, n)) = header
            {
                out.push(TlRow {
                    row: Row::Turn(a, n, fold),
                    muted: r.muted,
                });
            }
        }
        let complete = detail == ChatDetail::ShowAll;
        if complete {
            for r in &mut out[start..] {
                if let Row::Work(.., run) = &mut r.row {
                    *run = Run::Only;
                }
            }
        }
        // Opening a turn with one run is asking for its steps.
        let mut runs = out[start..].iter_mut().filter_map(|r| match &mut r.row {
            Row::Work(.., run) => Some(run),
            _ => None,
        });
        if fold == Fold::Open
            && !running
            && user.is_some()
            && let (Some(run), None) = (runs.next(), runs.next())
        {
            *run = Run::Only;
        }
        // A folded run that nothing came after and that has finished no step yet: the working line
        // is all of it.
        let tail = out[start..].iter().rposition(|r| {
            let ends = matches!(r.row, Row::Changed(_) | Row::Error);
            !ends && !matches!(r.row, Row::Worker(..) | Row::Beside(_))
        });
        if running
            && !asks
            && !complete
            && let Some(at) = tail.map(|i| start + i)
            && let Row::Work(a, b, _) = out[at].row
            && !tl.run_open(a.ix)
            && tl
                .steps(a.ix..b.ix + 1, turn, kids)
                .all(|(_, t)| t.ok.is_none())
        {
            out.remove(at);
        }
        // On the line of the changed files, which end the turn.
        let from = user.map_or(0, |(a, _)| a.ix + 1);
        let after = tl.items.get(from..).unwrap_or_default();
        let end = from + after.iter().position(Item::is_user).unwrap_or(after.len());
        if from < end && leads(from..end) {
            let at = |ix: usize| At {
                ix,
                key: tl.items[ix].key(),
            };
            let links = |changed| Row::Links(at(from), at(end - 1), changed);
            let muted = chunk[0].muted;
            let next = |a: At| matches!(tl.items[a.ix], Item::HandedOver { .. });
            let tail = out[start..]
                .iter()
                .position(|r| match r.row {
                    Row::Changed(_) | Row::Error => true,
                    Row::Item(a) => next(a),
                    _ => false,
                })
                .map(|i| start + i);
            match tail.map(|i| (i, out[i].row)) {
                Some((i, Row::Changed(t))) => out[i].row = links(Some(t)),
                found => out.insert(
                    found.map_or(out.len(), |(i, _)| i),
                    TlRow {
                        row: links(None),
                        muted,
                    },
                ),
            }
        }
    }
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
    /// Runs of steps the user toggled, by first call id (default: closed).
    pub group_open: std::collections::HashMap<String, bool>,
    /// Ended turns the user opened or closed, by the [`Item::key`] of their user message.
    pub turn_open: std::collections::HashMap<u64, bool>,
    /// Blocks of workers whose older rows the user opened, by the first one.
    pub older_open: std::collections::HashSet<u64>,
    /// The message that a search went to, by its [`Item::key`]: listed whatever is folded.
    pub shown: Option<u64>,
    /// The scroll place of each opened run of steps, by first call id.
    pub run_scroll: std::cell::RefCell<std::collections::HashMap<String, ScrollHandle>>,
    /// Older messages exist on the server; `first_id` (the oldest loaded) is the cursor for them.
    pub more: bool,
    pub first_id: Option<i64>,
    /// User messages before the loaded ones, so turns still pair with user messages by order.
    pub users_before: usize,
    /// An older page has been asked for.
    pub fetching: bool,
    /// Parsed markdown per element id, so rows scrolled back into view are not parsed again.
    pub md: std::cell::RefCell<std::collections::HashMap<SharedString, Entity<TextViewState>>>,
    /// A card whose message is about to come.
    new_note: Option<NoteCard>,
}

fn is_cleared(i: &Item) -> bool {
    matches!(i, Item::Msg { role: Role::System, text, .. } if text == CONTEXT_CLEARED)
}

/// The number of the handoff that a message says in words.
fn handoff_id(message_id: &str) -> Option<i64> {
    message_id.strip_prefix(HANDOFF)?.parse().ok()
}

/// The number of the card about a note that a message says in words.
fn note_id(message_id: &str) -> Option<i64> {
    message_id.strip_prefix(NOTE)?.parse().ok()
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

impl From<bunshn_protocol::Approval> for ApprovalItem {
    fn from(a: bunshn_protocol::Approval) -> Self {
        let mut item = Self::new(
            a.approval_id,
            a.call_id,
            a.tool_name,
            a.input_summary,
            a.input_json,
        );
        item.ask(a.questions);
        item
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
        for (n, m) in t.messages.iter().enumerate() {
            let number = m.message_id.as_deref().and_then(handoff_id);
            if let Some(info) = t.handoffs.iter().find(|h| Some(h.id) == number) {
                st.put_handed_over(info.clone(), m.created_at, n == 0);
                place(&mut st, &t, &mut placed, m.id);
                continue;
            }
            let number = m.message_id.as_deref().and_then(note_id);
            let card = t.notes.iter().find(|c| Some(c.id) == number);
            let mut item = match card {
                Some(card) => Item::Note {
                    card: card.clone(),
                    at: m.created_at,
                },
                None => Item::named(
                    m.role,
                    m.text.clone(),
                    m.created_at,
                    m.message_id.as_deref(),
                ),
            };
            if let Item::Msg { id, .. } = &mut item {
                *id = Some(m.id);
            }
            st.items.push(item);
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
            st.add_approval(a.into());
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
        let early = matches!(
            self.items.first(),
            Some(Item::HandedOver { early: true, .. })
        );
        self.plan_at = if plan_after.zip(old_first).is_some_and(|(p, f)| p < f) {
            earlier.plan_at
        } else {
            self.plan_at.map(|i| i + n)
        };
        for t in &mut self.thinking {
            t.at += n;
        }
        if early && let Item::HandedOver { info, at, .. } = self.items.remove(0) {
            earlier.put_handed_over(info, at, false);
        }
        earlier.items.append(&mut self.items);
        self.items = earlier.items;
        self.more = more;
        self.first_id = earlier.first_id.or(old_first);
        self.users_before = earlier.users_before;
    }

    /// Its message has just begun its turn: the line goes before that.
    fn put_handed_over(&mut self, info: HandedOver, at: i64, early: bool) {
        let end = self.items.len();
        let ix = self.items.iter().rposition(Item::is_user).unwrap_or(end);
        self.items.insert(ix, Item::HandedOver { info, at, early });
        for i in (self.thinking.iter_mut().map(|t| &mut t.at)).chain(&mut self.plan_at) {
            *i += usize::from(*i > ix);
        }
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
                steered: false,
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

    /// The request that waits longest.
    pub fn first_approval(&self) -> Option<&ApprovalItem> {
        let its = self.items.iter().filter_map(|i| match i {
            Item::Approval(a) if a.resolved.is_none() => Some(a),
            _ => None,
        });
        // An id sorts by the time it was made.
        its.min_by(|a, b| a.id.0.cmp(&b.id.0))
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

    /// Drop the streamed copy of a reply, and what was parsed for it.
    fn drop_live(&mut self) {
        if let Some(l) = self.live.take() {
            let tail = format!("-live-{}", l.message_id);
            self.md.borrow_mut().retain(|k, _| !k.ends_with(&tail));
        }
    }

    /// Apply a live event for this thread.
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
            Event::HandedOver { handoff, .. } => self.put_handed_over(handoff, now_ms(), false),
            // Its message comes next, if the card is new. One on an earlier page has none.
            Event::NoteChanged { card, .. } => {
                let same =
                    |i: &&mut Item| matches!(i, Item::Note { card: c, .. } if c.id == card.id);
                match self.items.iter_mut().find(same) {
                    Some(Item::Note { card: c, .. }) => *c = card,
                    _ => self.new_note = Some(card),
                }
            }
            Event::MessageAppended {
                message_id: Some(id),
                ..
            } if note_id(&id).is_some() => {
                let card = self.new_note.take();
                if let Some(card) = card.filter(|c| Some(c.id) == note_id(&id)) {
                    self.items.push(Item::Note { card, at: now_ms() });
                }
            }
            // The same in words.
            Event::MessageAppended { message_id, .. }
                if message_id.as_deref().and_then(handoff_id).is_some() => {}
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
                    // The final message is parsed under its own key.
                    self.drop_live();
                }
                let id = message_id.as_deref();
                self.items.push(Item::named(role, text, now_ms(), id));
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
                // Also of a turn that ends without a final message.
                self.drop_live();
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
    pub fn rows(&self, turns: &[TurnInfo]) -> Vec<TlRow> {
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
                    rows.push(Row::Work(at(start), at(ix - 1), Run::Summary));
                    continue;
                }
                item if item.is_user() => {
                    if let Some(t) = changed(cur) {
                        rows.push(Row::Changed(t));
                    }
                    muted.resize(rows.len(), reverted(cur));
                    cur = turn(user_n);
                    rows.push(Row::User(at(ix), user_n));
                    user_n += 1;
                }
                // It belongs to the message below: what the turn above changed goes first.
                Item::HandedOver { .. } if items.get(ix + 1).is_some_and(Item::is_user) => {
                    if let Some(t) = changed(cur) {
                        rows.push(Row::Changed(t));
                    }
                    muted.resize(rows.len(), reverted(cur));
                    cur = None;
                    rows.push(Row::Item(at(ix)));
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
        let told = |i: &&Item| is_cleared(i) || i.is_user();
        self.items.iter().rev().find(told).is_some_and(is_cleared)
    }

    /// Where the turn holding item `ix` starts: at its user message.
    pub(crate) fn turn_start(&self, ix: usize) -> usize {
        self.items[..ix]
            .iter()
            .rposition(Item::is_user)
            .unwrap_or(0)
    }

    /// The user opened the run of steps that starts at item `ix`.
    pub(crate) fn run_open(&self, ix: usize) -> bool {
        matches!(self.items.get(ix), Some(Item::Tool(t))
            if self.group_open.get(&t.call_id) == Some(&true))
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
        let asked_at = |i: &Item| match i {
            Item::Msg {
                role: Role::User,
                at,
                steered: false,
                ..
            } => Some(*at),
            _ => None,
        };
        let since = self.items.get(turn).and_then(asked_at).unwrap_or(0);
        let next = self.items.iter().skip(turn + 1).find_map(asked_at);
        let until = next.unwrap_or(i64::MAX);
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
                .any(|k| (since..until).contains(&k.at) && text.contains(k.id))
        };
        range.filter_map(move |ix| match &self.items[ix] {
            Item::Tool(t) if !self.asked(ix) && (t.ok == Some(false) || !on_card(t)) => {
                Some((ix, t))
            }
            _ => None,
        })
    }

    /// When the current turn began: the last user message that started one.
    pub fn working_since(&self) -> Option<i64> {
        self.items.iter().rev().find_map(|i| match i {
            Item::Msg {
                role: Role::User,
                at,
                steered: false,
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
        self.work = self.work_below();
        let kids = self.kid_cards();
        let mut rows = self.tl.rows(&self.turns);
        // Its card stands where the error does. After a start of the app, or while the harness
        // waits by itself, there is none.
        if self.stop_on_screen().is_some() && !rows.iter().any(|r| r.row == Row::Error) {
            rows.push(TlRow {
                row: Row::Error,
                muted: false,
            });
        }
        let rows = with_workers(rows, &self.tl, |t| self.step_worker(t));
        let rows = with_cards(rows, &self.tl, &kids);
        let detail = self.settings.chat_detail;
        let root = self.thread_root();
        let rows = pared(
            rows,
            &self.tl,
            detail,
            working,
            &kids,
            &self.turns,
            |range| {
                // Only Bunshn's own tools lead anywhere: most turns are not looked into.
                let own = |i: &Item| matches!(i, Item::Tool(t) if own_tool(&t.name).is_some());
                self.tl.items[range.clone()].iter().any(own)
                    && !self.places(&range, &root).is_empty()
            },
        );
        let rows = blocks(rows, |key| self.worker_folds(key), &self.tl.older_open);
        let mut rows = self.setup_rows(rows);
        rows.extend(self.failed_actions().into_iter().map(|id| TlRow {
            row: Row::Failed(id),
            muted: false,
        }));
        if self.merge_on_screen().is_some() {
            rows.push(TlRow {
                row: Row::Merge,
                muted: false,
            });
        }
        if self.rebased_on_screen().is_some() {
            rows.push(TlRow {
                row: Row::Rebased,
                muted: false,
            });
        }
        if let Some((range, count)) = splice(&self.tl_rows, &rows) {
            let hold = self.tl.shown.is_some();
            // A card that moved takes the rows between with it in the splice, and the list
            // would jump to the first of them: stay on the row that was at the top.
            let top = self.tl_list.logical_scroll_top();
            let keep = (!self.tl_list.is_following_tail())
                .then(|| moved_top(&self.tl_rows, &rows, &range, top.item_ix, hold))
                .flatten();
            self.tl_list.splice(range, count);
            if let Some((item_ix, same)) = keep {
                let offset_in_item = if same { top.offset_in_item } else { px(0.) };
                self.tl_list.scroll_to(ListOffset {
                    item_ix,
                    offset_in_item,
                });
            }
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
            .on_scroll(cx.listener(|app, _, _, _| app.aloud_scrolled()))
            .children(self.render_find(cx))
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
            Row::Work(a, b, run) => {
                self.render_work_group(a.ix..b.ix + 1, run, &self.thread_root(), working, cx)
            }
            Row::Turn(a, n, fold) => self.render_turn_header(a, n, fold, cx),
            Row::Links(a, b, changed) => {
                let changed = changed.and_then(|t| self.turns.get(t));
                self.render_links(a.ix..b.ix + 1, changed, &self.thread_root(), cx)
            }
            Row::Changed(t) => match self.turns.get(t) {
                Some(t) => self.render_changed_row(t, cx),
                None => div().into_any_element(),
            },
            Row::User(a, n) => match items.get(a.ix) {
                Some(Item::Msg {
                    text, at, prepared, ..
                }) => match ChildReport::parse(text) {
                    Some(report) => self.render_report(
                        format!("report-{:?}-{}", self.selected, a.key),
                        Some(a.key),
                        report,
                        prepared,
                        *at,
                        self.turns.get(n).is_some_and(|t| t.reverted),
                        cx,
                    ),
                    None => self.render_user_msg(a, n as u32, text, *at, self.turns.get(n), cx),
                },
                _ => div().into_any_element(),
            },
            Row::Item(a) => match items.get(a.ix) {
                Some(Item::Msg {
                    role: Role::User,
                    text,
                    at,
                    ..
                }) => self.render_steered_msg(a, text, *at, cx),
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
                Some(Item::HandedOver { info, .. }) => match &self.selected {
                    Some(id) => self.render_handed_over(id, info, cx),
                    None => div().into_any_element(),
                },
                Some(Item::Note { card, .. }) => match &self.selected {
                    Some(id) => self.render_note(id, card, cx),
                    None => div().into_any_element(),
                },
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
                    goal: true, text, ..
                }) => crate::goal::render_note(text, &pal),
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
                    let id = format!("msg{}", a.key);
                    let read = self.render_read(a.key, message.markdown(text), &pal, cx);
                    let shown = read.unwrap_or_else(|| {
                        self.gallery_message(id, text, &message, visible_images, &pal, cx)
                    });
                    let speaker = self.render_speaker(a.key, cx);
                    let stays = self.speaker_stays(a.key);
                    self.mark_message(&format!("msg{}", a.key), a.key, message.markdown(text), cx);
                    div()
                        .group(group.clone())
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(shown)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .ml(px(-5.))
                                .child(
                                    div()
                                        .when(!stays, |d| {
                                            d.opacity(0.)
                                                .group_hover(group.clone(), |s| s.opacity(1.))
                                        })
                                        .child(speaker),
                                )
                                .when(self.settings.show_timestamps, |d| {
                                    d.child(hover_time(*at, group, &pal))
                                }),
                        )
                        .children(self.render_voice_ask(a.key, cx))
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
            Row::Error => self.render_turn_error(cx),
            Row::Worker(key, edge) => self.render_worker(key, edge, cx),
            Row::Older(key, n, open) => self.render_older(key, n, open, cx),
            Row::Beside(key) => self.render_beside(key, cx),
            Row::Failed(run) => self.render_failed_action(run, cx),
            Row::Waiting => self.render_waiting(cx),
            Row::Setup => self.render_setup(cx),
            Row::Merge => match self.merge_on_screen() {
                Some(m) => self.render_merge(m, cx),
                None => div().into_any_element(),
            },
            Row::Rebased => match self.rebased_on_screen() {
                Some(r) => self.render_rebased(r, cx),
                None => div().into_any_element(),
            },
        };
        // It goes on the frame above it.
        let joins = matches!(row, Row::Worker(_, Edge { first: false, .. }));
        self.chat_row()
            .when(ix > 0 && !joins, |d| d.pt(px(14.)))
            .when(muted, |d| d.opacity(0.5))
            .child(el)
            .into_any_element()
    }

    /// The line over an ended turn's work: how long it took. A click opens or folds the work.
    fn render_turn_header(
        &self,
        a: At,
        n: usize,
        fold: Fold,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let info = self.turns.get(n);
        let stopped = info.is_some_and(|t| t.ok == Some(false));
        let took = info.and_then(|t| {
            let secs = (t.finished_at? - t.started_at) / 1000;
            (t.started_at > 0 && secs > 0).then(|| fmt_secs(secs))
        });
        let label = match (stopped, took) {
            (false, Some(t)) => format!("Worked for {t}"),
            (false, None) => "Worked".into(),
            (true, Some(t)) => format!("Stopped after {t}"),
            (true, None) => "Stopped".into(),
        };
        let row = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(24.))
            .text_size(px(theme::text::MD))
            .font_weight(FontWeight::MEDIUM);
        let mark =
            |name: &str, color: Hsla| icon(name).with_size(px(theme::glyph::MD)).text_color(color);
        let open = fold == Fold::Open;
        let mut failed = 0;
        if !open {
            let after = self.tl.items.get(a.ix + 1..).unwrap_or_default();
            let end = a.ix + 1 + after.iter().position(Item::is_user).unwrap_or(after.len());
            let kids = self.kid_cards();
            let steps = self.tl.steps(a.ix + 1..end, a.ix, &kids);
            failed = steps.filter(|(_, t)| t.ok == Some(false)).count();
        }
        let chevron = if open {
            "chevron-down"
        } else {
            "chevron-right"
        };
        let lead = if stopped {
            mark("circle-x", pal.error_fg)
        } else {
            mark("circle-check", pal.success_fg)
        };
        let line = row
            .id(("turn", a.key as usize))
            .cursor_pointer()
            .hover(|s| s.opacity(0.8))
            .on_click(cx.listener(move |app, _, _, cx| {
                app.tl.turn_open.insert(a.key, !open);
                cx.notify();
            }))
            .child(lead)
            .child(label)
            .when(failed > 0, |d| {
                let failed = format!("{failed} failed");
                d.child("\u{b7}")
                    .child(div().text_color(pal.error_fg).child(failed))
            })
            .child(mark(chevron, pal.muted_fg));
        // A block around the line, so a click lands only on what it says.
        div().flex().child(line).into_any_element()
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
        if let Some(s) = self.stop_on_screen() {
            return self.render_stop(s, cx);
        }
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
            .child(div().text_size(px(crate::theme::text::MD)).child(format!(
                "Pick one from the sidebar, or press {} to start a new thread.",
                hint(Cmd::NewThread, cx).unwrap_or_default()
            )))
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
        let key = |k: String, what: &'static str| {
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
                    .children(hint(Cmd::NewThread, cx).map(|k| key(k, "New thread")))
                    .child(key("Enter".into(), "Send, Shift+Enter for a new line"))
                    .children(hint(Cmd::Palette, cx).map(|k| key(k, "Command palette"))),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bunshn_protocol::{Approval, Message, Provider, ThreadId, ToolCall};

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

    fn kid<'a>(id: &'a str, at: i64, title: &'a str) -> Kid<'a> {
        Kid {
            id,
            at,
            title,
            beside: false,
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
            handoffs: Vec::new(),
            notes: Vec::new(),
        });
        let seq: Vec<String> = st
            .items
            .iter()
            .map(|i| match i {
                Item::Msg { text, .. } => text.clone(),
                Item::Tool(t) => t.call_id.clone(),
                Item::Approval(a) => format!("ap:{}", a.id.0),
                Item::HandedOver { info, .. } => format!("over:{}", info.id),
                Item::Note { card, .. } => format!("note:{}", card.id),
            })
            .collect();
        assert_eq!(seq, ["z", "m5", "a", "b", "ap:ap", "m9", "c"]);
        assert!(st.pending_approval().is_some());
    }

    #[core::prelude::v1::test]
    fn a_handoff_stands_over_the_message_it_went_with() {
        let info = |id| HandedOver {
            id,
            from: Provider::ClaudeCode,
            to: Provider::Codex,
            reason: bunshn_protocol::HandoffReason::Harness,
            messages: 2,
            tokens: 9,
        };
        let asks = |id| Message {
            role: Role::User,
            ..msg(id)
        };
        let marks = |id| Message {
            role: Role::System,
            message_id: Some(format!("{HANDOFF}7")),
            ..msg(id)
        };
        let page = |messages: Vec<Message>, handoffs| Timeline {
            messages,
            tool_calls: vec![call("a", 4)],
            approvals: Vec::new(),
            plan: None,
            plan_after_message_id: None,
            handoffs,
            notes: Vec::new(),
        };
        let seen = |st: &TimelineState| -> Vec<String> {
            let name = |i: &Item| match i {
                Item::Msg { text, .. } => text.clone(),
                Item::Tool(t) => t.call_id.clone(),
                Item::HandedOver { info, .. } => format!("over:{}", info.id),
                Item::Approval(_) | Item::Note { .. } => String::new(),
            };
            st.items.iter().map(name).collect()
        };
        let all = vec![asks(1), msg(2), asks(3), marks(4), msg(5)];
        let whole = ["m1", "m2", "over:7", "m3", "a", "m5"];
        let st = TimelineState::from_timeline(page(all.clone(), vec![info(7)]));
        assert_eq!(seen(&st), whole);
        // What the turn above changed stays with that turn.
        let turns = [turn(2, false), turn(0, false)];
        let rows: Vec<Row> = st.rows(&turns).iter().map(|r| r.row).collect();
        assert_eq!(rows[2], Row::Changed(0));
        assert!(matches!(rows[3], Row::Item(a) if a.ix == 2));
        assert!(matches!(rows[4], Row::User(a, 1) if a.ix == 3));

        // Its message may be on an earlier page.
        let mut st = TimelineState::from_page(page(all[3..].to_vec(), vec![info(7)]), true, 2);
        assert_eq!(seen(&st), ["over:7", "a", "m5"]);
        let mut first = page(all[..3].to_vec(), Vec::new());
        first.tool_calls.clear();
        st.prepend(first, false, 0);
        assert_eq!(seen(&st), whole);

        // Live, the words that follow say nothing more.
        let mut st = TimelineState::from_timeline(page(all[..3].to_vec(), Vec::new()));
        let thread_id = ThreadId("t".into());
        st.apply(Event::HandedOver {
            thread_id: thread_id.clone(),
            handoff: info(7),
        });
        st.apply(Event::MessageAppended {
            thread_id,
            role: Role::System,
            text: "Codex took over".into(),
            message_id: Some(format!("{HANDOFF}7")),
        });
        assert_eq!(seen(&st), ["m1", "m2", "over:7", "m3", "a"]);
    }

    #[core::prelude::v1::test]
    fn the_card_of_a_note_follows_the_reply() {
        use bunshn_protocol::{CardState, NoteAct, NoteScope};
        let card = |id, state| NoteCard {
            id,
            note: 1,
            scope: NoteScope::You,
            act: NoteAct::Added,
            state,
            why: None,
            title: "t".into(),
            text: String::new(),
            files: Vec::new(),
            version: 1,
        };
        let asks = Message {
            role: Role::User,
            ..msg(1)
        };
        let says = |id| Message {
            role: Role::System,
            message_id: Some(format!("{NOTE}7")),
            ..msg(id)
        };
        let mut st = TimelineState::from_timeline(Timeline {
            messages: vec![asks, says(2), msg(3)],
            notes: vec![card(7, CardState::Applied)],
            ..Default::default()
        });
        let order = |st: &TimelineState, working| -> Vec<bool> {
            let rows = st.rows(&[]);
            let rows = pared(rows, st, ChatDetail::ShowAll, working, &[], &[], |_| false);
            let its = rows.iter().filter_map(|r| match r.row {
                Row::Item(a) => Some(matches!(st.items[a.ix], Item::Note { .. })),
                _ => None,
            });
            its.collect()
        };
        assert_eq!(order(&st, false), [false, true]);
        assert_eq!(order(&st, true), [true, false]);

        // What becomes of it shows on the same card; one that is not loaded stays away.
        let thread_id = ThreadId("t".into());
        for card in [card(7, CardState::Declined), card(3, CardState::Past)] {
            let thread_id = thread_id.clone();
            st.apply(Event::NoteChanged { thread_id, card });
        }
        assert_eq!(st.items.len(), 3);
        assert!(
            matches!(&st.items[1], Item::Note { card, .. } if card.state == CardState::Declined)
        );
        st.apply(Event::NoteChanged {
            thread_id: thread_id.clone(),
            card: card(8, CardState::Waiting),
        });
        st.apply(Event::MessageAppended {
            thread_id,
            role: Role::System,
            text: "in words".into(),
            message_id: Some(format!("{NOTE}8")),
        });
        assert!(matches!(&st.items[3], Item::Note { card, .. } if card.id == 8));
    }

    #[core::prelude::v1::test]
    fn a_steer_is_no_turn_of_its_own() {
        let said = |text: &str, id: Option<&str>| Event::MessageAppended {
            thread_id: ThreadId("t".into()),
            role: Role::User,
            text: text.into(),
            message_id: id.map(Into::into),
        };
        let mut st = TimelineState::default();
        st.apply(said("go", None));
        if let Some(Item::Msg { at, .. }) = st.items.last_mut() {
            *at = 5;
        }
        st.apply(said("left", Some(STEERED)));
        assert_eq!(
            (st.last_prompt(), st.working_since()),
            (Some("go"), Some(5))
        );
        st.apply(said("next", None));
        let begins: Vec<bool> = st.items.iter().map(Item::is_user).collect();
        assert_eq!(begins, [true, false, true]);
        assert_eq!(st.last_prompt(), Some("next"));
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
            handoffs: Vec::new(),
            notes: Vec::new(),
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
                Item::HandedOver { info, .. } => format!("over:{}", info.id),
                Item::Note { card, .. } => format!("note:{}", card.id),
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
                    Row::Work(a, b, run) => {
                        let kind = match run {
                            Run::Summary => "work",
                            Run::Only => "only",
                        };
                        format!("{kind}{}-{}", a.ix, b.ix)
                    }
                    Row::User(a, n) => format!("user{}#{n}", a.ix),
                    Row::Item(a) => format!("item{}", a.ix),
                    Row::Turn(a, n, fold) => format!("{fold:?}{}#{n}", a.ix),
                    Row::Links(a, b, None) => format!("links{}-{}", a.ix, b.ix),
                    Row::Links(a, b, Some(t)) => format!("links{}-{}+changed{t}", a.ix, b.ix),
                    Row::Changed(t) => format!("changed{t}"),
                    Row::Live => "live".to_owned(),
                    Row::Error => "error".to_owned(),
                    Row::Failed(_) => "failed".into(),
                    Row::Waiting => "waiting".into(),
                    Row::Setup => "setup".into(),
                    Row::Worker(k, _) | Row::Beside(k) => {
                        let id = ["a", "b"].into_iter().find(|id| hash(id) == k);
                        format!("kid-{}", id.unwrap_or("?"))
                    }
                    Row::Older(_, n, _) => format!("older{n}"),
                    Row::Merge => "merge".to_owned(),
                    Row::Rebased => "rebased".to_owned(),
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
                handoffs: Vec::new(),
                notes: Vec::new(),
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
            shape(&st.rows(&turns)),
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
            handoffs: Vec::new(),
            notes: Vec::new(),
        });
        assert!(st.cleared());
        assert_eq!(shape(&st.rows(&[])), ["~user0#0", "~item1", "item2"]);
        st.items.push(Item::message(Role::User, "more".into(), 4));
        assert!(!st.cleared());
        assert_eq!(
            shape(&st.rows(&[])),
            ["~user0#0", "~item1", "item2", "user3#1"]
        );
    }

    /// The rows `detail` shows of `st`, with no changed files and no sub-threads.
    fn view(st: &TimelineState, detail: ChatDetail, working: bool) -> Vec<String> {
        shape(&pared(st.rows(&[]), st, detail, working, &[], &[], |_| {
            false
        }))
    }

    /// Two turns. Items: u0 m1 a2(failed) m3 b4(ok) m5 | u6 m7 c8(ok) d9(running).
    fn two_turns() -> TimelineState {
        let mut st = TimelineState::from_timeline(Timeline {
            messages: vec![user(1), msg(2), msg(3), msg(4), user(5), msg(6)],
            tool_calls: vec![call("a", 2), call("b", 3), call("c", 6), call("d", 6)],
            approvals: Vec::new(),
            plan: None,
            plan_after_message_id: None,
            handoffs: Vec::new(),
            notes: Vec::new(),
        });
        for (ix, ok) in [(2, false), (4, true), (8, true)] {
            let Item::Tool(t) = &mut st.items[ix] else {
                panic!("a step")
            };
            t.ok = Some(ok);
        }
        st.thinking.push(Thinking {
            at: 3,
            text: "t".into(),
            started: 0,
            ended: Some(1),
            open: false,
        });
        st
    }

    #[core::prelude::v1::test]
    fn ended_turns_fold_and_the_running_one_shows_its_work() {
        use ChatDetail::*;
        let st = two_turns();
        let ended = ["user0#0", "Closed0#0", "item5"];
        let all = [
            "user0#0", "Open0#0", "item1", "only2-2", "think0", "item3", "only4-4", "item5",
        ];
        let cases: [(ChatDetail, &[&str], &[&str]); 3] = [
            (ShowAll, &all, &["user6#1", "item7", "only8-9"]),
            (Summarised, &ended, &["user6#1", "item7", "work8-9"]),
            (Minimal, &["user0#0", "item5"], &["user6#1"]),
        ];
        for (detail, first, second) in cases {
            assert_eq!(view(&st, detail, true), [first, second].concat());
        }
    }

    #[core::prelude::v1::test]
    fn a_run_with_no_finished_step_is_only_on_the_working_line() {
        let mut st = two_turns();
        let last = |st: &TimelineState| view(st, ChatDetail::Summarised, true).split_off(5);
        assert_eq!(last(&st), ["work8-9"]);
        st.delta("m", "and");
        assert_eq!(last(&st), ["work8-9", "live"]);
        // Minimal shows that reply only once its turn has ended.
        assert_eq!(view(&st, ChatDetail::Minimal, true)[2..], ["user6#1"]);
        st.live = None;
        for ix in [8, 9] {
            if let Item::Tool(t) = &mut st.items[ix] {
                t.ok = None;
            }
        }
        assert!(last(&st).is_empty());
        // Unless the user opened it.
        st.group_open.insert("c".into(), true);
        assert_eq!(last(&st), ["work8-9"]);
    }

    #[core::prelude::v1::test]
    fn workers_take_the_place_of_their_steps_and_share_a_frame() {
        let mut st = TimelineState::from_timeline(Timeline {
            messages: vec![user(1), msg(2)],
            tool_calls: ["x", "a", "b", "y"].map(|id| call(id, 1)).to_vec(),
            ..Timeline::default()
        });
        let begins = |t: &ToolItem| ["a", "b"].contains(&&*t.call_id).then(|| hash(&t.call_id));
        let rows = |st: &TimelineState| with_workers(st.rows(&[]), st, begins);
        assert_eq!(
            shape(&rows(&st)),
            ["user0#0", "work1-1", "kid-a", "kid-b", "work4-4", "item5"]
        );
        // What waits for the user is on its card, and what was allowed on its row.
        let ask = ApprovalItem::new(
            ApprovalId("q".into()),
            Some("b".into()),
            String::new(),
            String::new(),
            String::new(),
        );
        st.add_approval(ask);
        assert_eq!(shape(&rows(&st))[2..5], ["kid-a", "work3-3", "item4"]);
        if let Item::Approval(a) = &mut st.items[4] {
            a.resolved = Some(ApprovalDecision::AllowOnce);
        }
        assert_eq!(shape(&rows(&st))[2..5], ["kid-a", "kid-b", "work5-5"]);

        // The older finished ones of a block fold.
        let row = |row| TlRow { row, muted: false };
        let mut all: Vec<_> = (0..6)
            .map(|key| row(Row::Worker(key, Edge::default())))
            .collect();
        all.insert(0, row(Row::Plan));
        let edges = |rows: &[TlRow]| -> Vec<String> {
            let one = |r: &TlRow| match r.row {
                Row::Worker(key, e) => format!("{key}{}", if e.last { "." } else { "" }),
                Row::Older(first, n, open) => format!("older {first} {n} {open}"),
                _ => "-".into(),
            };
            rows.iter().map(one).collect()
        };
        let mut open = std::collections::HashSet::new();
        // The second one failed.
        let folded = blocks(all.clone(), |key| key != 1, &open);
        assert_eq!(
            edges(&folded),
            ["-", "older 0 2 false", "1", "3", "4", "5."]
        );
        open.insert(0);
        let shown = blocks(all, |key| key != 1, &open);
        assert_eq!(edges(&shown)[1..4], ["older 0 2 true", "0", "1"]);
    }

    #[core::prelude::v1::test]
    fn an_ended_turn_opens_by_a_click_or_when_it_was_stopped() {
        use ChatDetail::*;
        let mut st = two_turns();
        let opened = [
            "user0#0", "Open0#0", "item1", "only2-2", "think0", "item3", "only4-4", "item5",
        ];
        st.turn_open.insert(st.items[0].key(), true);
        assert_eq!(view(&st, ShowAll, false)[..8], opened);
        assert_eq!(
            view(&st, Summarised, false)[..6],
            ["user0#0", "Open0#0", "item1", "work2-2", "think0", "item3"]
        );
        // Stopped: open while it is the latest turn, unless the user folds it.
        let turns = [
            turn(0, false),
            TurnInfo {
                ok: Some(false),
                ..turn(0, false)
            },
        ];
        let second = |st: &TimelineState| {
            let rows = pared(st.rows(&turns), st, ShowAll, false, &[], &turns, |_| false);
            shape(&rows)[8..].to_vec()
        };
        assert_eq!(second(&st), ["user6#1", "Open6#1", "item7", "only8-9"]);
        st.turn_open.insert(st.items[6].key(), false);
        assert_eq!(second(&st), ["user6#1", "Closed6#1", "item7"]);
    }

    #[core::prelude::v1::test]
    fn what_a_turn_led_to_ends_it_in_every_option() {
        let st = two_turns();
        for detail in ChatDetail::ALL {
            let turns = [turn(1, false), turn(1, false)];
            let rows = st.rows(&turns);
            // The first turn led somewhere.
            let rows = pared(rows, &st, detail, false, &[], &turns, |r| r.start == 1);
            let rows = shape(&rows);
            let at = rows.iter().position(|r| r == "links1-5+changed0").unwrap();
            assert_eq!(rows[at - 1], "item5");
            assert!(!rows.iter().any(|r| r == "changed0"));
            assert_eq!(rows.iter().filter(|r| r.starts_with("links")).count(), 1);
        }
    }

    #[core::prelude::v1::test]
    fn what_waits_and_what_is_not_work_always_shows() {
        let mut st = TimelineState::from_timeline(Timeline {
            messages: vec![
                user(1),
                msg(2),
                msg(3),
                Message {
                    role: Role::System,
                    ..msg(4)
                },
            ],
            tool_calls: vec![call("a", 2)],
            approvals: Vec::new(),
            plan: None,
            plan_after_message_id: None,
            handoffs: Vec::new(),
            notes: Vec::new(),
        });
        st.items.push(Item::Approval(ApprovalItem::new(
            ApprovalId("q".into()),
            None,
            "Bash".into(),
            "ls".into(),
            "{}".into(),
        )));
        st.turn_error = Some("failed".into());
        // The question, the reply before it, notes and errors, in every option.
        for detail in ChatDetail::ALL {
            let rows = view(&st, detail, false);
            assert_eq!(rows[rows.len() - 4..], ["item3", "item4", "item5", "error"]);
        }
        // A reply with no work has no header, and a rewound turn's header is muted with it.
        let mut st = TimelineState::from_timeline(Timeline {
            messages: vec![user(1), msg(2)],
            tool_calls: Vec::new(),
            approvals: Vec::new(),
            plan: None,
            plan_after_message_id: None,
            handoffs: Vec::new(),
            notes: Vec::new(),
        });
        assert_eq!(view(&st, ChatDetail::ShowAll, false), ["user0#0", "item1"]);
        st.items
            .insert(1, Item::message(Role::Assistant, "first".into(), 0));
        let rows = st.rows(&[turn(0, true)]);
        let rows = pared(rows, &st, ChatDetail::ShowAll, false, &[], &[], |_| false);
        assert_eq!(shape(&rows), ["~user0#0", "~Open0#0", "~item1", "~item2"]);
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
            handoffs: Vec::new(),
            notes: Vec::new(),
        });
        st.live = Some(Live {
            message_id: "8".into(),
            text: "Both".into(),
        });
        // One started between the first prompt and the reply, one after every message.
        let kids = [kid("a", 15, "A"), kid("b", 99, "B")];
        let rows = with_cards(st.rows(&[]), &st, &kids);
        // The three calls are one run. The last card stays above the reply being streamed, where
        // it will be once that is a message.
        assert_eq!(
            shape(&rows),
            [
                "user0#0", "kid-a", "item1", "work2-6", "item7", "item8", "user9#1", "kid-b",
                "live"
            ]
        );
    }

    #[core::prelude::v1::test]
    fn a_card_moves_to_its_latest_turn_and_the_view_stays() {
        let at = |id: i64, role: Role| Message {
            role,
            created_at: id * 10,
            ..msg(id)
        };
        let st = TimelineState::from_timeline(Timeline {
            messages: vec![
                at(1, Role::User),
                at(2, Role::Assistant),
                at(3, Role::User),
                at(4, Role::Assistant),
            ],
            ..Timeline::default()
        });
        let rows = |when| with_cards(st.rows(&[]), &st, &[kid("a", when, "A")]);
        let (old, new) = (rows(15), rows(35));
        assert_eq!(
            shape(&old),
            ["user0#0", "kid-a", "item1", "user2#1", "item3"]
        );
        assert_eq!(
            shape(&new),
            ["user0#0", "item1", "user2#1", "kid-a", "item3"]
        );
        let (range, _) = splice(&old, &new).unwrap();
        // Reading at the second prompt, which stays at the top.
        assert_eq!(moved_top(&old, &new, &range, 3, false), Some((2, true)));
        // The card itself was at the top: the view does not go with it.
        assert_eq!(moved_top(&old, &new, &range, 1, false), Some((1, false)));
        assert_eq!(moved_top(&old, &new, &range, 0, false), None);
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
            handoffs: Vec::new(),
            notes: Vec::new(),
        });
        let kids = [kid("a", 15, "A")];
        // The first turn has both cards. In the next one they are far up, so its steps stay.
        let steps = |st: &TimelineState, range, turn| -> Vec<String> {
            let listed = st.steps(range, turn, &kids);
            listed.map(|(_, t)| t.call_id.clone()).collect()
        };
        assert_eq!(steps(&st, 1..4, st.turn_start(1)), ["read"]);
        assert_eq!(steps(&st, 7..9, st.turn_start(7)), ["again", "plan2"]);
        let rows = |st: &TimelineState| shape(&with_cards(st.rows(&[]), st, &kids));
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
            handoffs: Vec::new(),
            notes: Vec::new(),
        };
        let mut st = TimelineState::from_page(page(vec![user(5), msg(6)]), true, 1);
        let old = st.rows(&[]);
        st.prepend(page(vec![user(1), msg(2)]), true, 0);
        let new = st.rows(&[]);
        assert_eq!(splice(&old, &new), Some((1..1, 2)));
        // A streamed reply only adds at the end.
        st.delta("m", "x");
        assert_eq!(splice(&new, &st.rows(&[])), Some((5..5, 1)));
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
                handoffs: Vec::new(),
                notes: Vec::new(),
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
        let rows = st.rows(&turns);
        let took = t.elapsed();
        // One row per message and tool run, plus reasoning and "Changed" rows: no more.
        assert_eq!(rows.len(), 3000 + 50 + 1000);
        assert_eq!(splice(&rows, &st.rows(&turns)), None);
        eprintln!("rows for {} items: {took:?}", st.items.len());
    }
}
