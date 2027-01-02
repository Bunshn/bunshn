//! The turns of the chat: `bunshn_client::turn` says what shows of each, this makes list rows of
//! that and draws the head, the line under a text, and its steps.
//!
//! The rule runs twice. [`lay`] asks it for the shape of every turn, for those that changed and
//! without any words. The words of a line are made only while it is on screen ([`BunshnApp::line_words`]):
//! they need each step's input read.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;

use bunshn_client::turn::{
    Detail, Did, Event, Head, Is, Kind, Layout, Line, Lines, Part, Row as Step, State, Turn,
    lay_out,
};
use bunshn_client::words::{Described, LookedUp, UNFINISHED, describe, exit_code};
use bunshn_protocol::{ApprovalDecision, Role, Thread, TurnId, TurnInfo};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::cards::{glyph, mono};
use crate::panes::Key;
use crate::theme::{self, Palette, palette};
use crate::timeline::{ApprovalItem, At, Item, Row, TimelineState, TlRow, hash};

/// What the rows of the chat list point at.
#[derive(Default)]
pub(crate) struct Laid {
    /// [`Row::Turn`].
    pub heads: Vec<Head>,
    /// [`Row::Why`].
    pub whys: Vec<String>,
    /// [`Row::Line`]: its steps and thoughts.
    pub lines: Vec<Vec<Row>>,
    /// Texts from along the way of a turn that is over, by [`Item::key`].
    pub past: HashSet<u64>,
    /// The permissions given for steps that still run, by their place in the items.
    pub allowed: Vec<usize>,
    /// [`BunshnApp::names`].
    pub names: u64,
    /// The latest report of each sub-thread in the chat.
    pub reported: crate::reports::Latest,
}

/// A chat as its rows are drawn: the open one, or that of a panel.
pub(crate) struct Chat<'a> {
    /// The panel; none for the open chat.
    pub of: Option<&'a Key>,
    pub tl: &'a TimelineState,
    pub laid: &'a Laid,
    pub thread: Option<&'a Thread>,
    /// The folder that the agent works in.
    pub root: String,
}

/// The errors of turns.
pub(crate) type Errors = HashMap<TurnId, String>;

/// Lines by all that their words depend on.
pub(crate) type Words = HashMap<u64, Rc<Line>>;
/// More than a screen has, so that scrolling back finds them too.
const WORDS: usize = 1000;

/// What a step or thought is known by.
pub(crate) fn step_key(row: Row) -> u64 {
    match row {
        Row::Thinking(i) => hash(&format!("thought {i}")),
        Row::Step(a) => a.key,
        _ => 0,
    }
}

const NO_WORDS: Did = Did {
    icon: "",
    verb: "",
    target: "",
    scope: None,
    added: 0,
    removed: 0,
};

/// The time between two moments, if both are known.
fn between(from: i64, to: Option<i64>) -> Option<i64> {
    to.map(|to| (to - from).max(0))
}

/// A row as the rule knows it. `did`: what a step or a permission is about.
fn event<'a>(row: Row, tl: &'a TimelineState, did: Did<'a>) -> Event<'a> {
    let asked = |a: &'a ApprovalItem| match a.questions.is_empty() {
        true => Event::Approval {
            call: a.call_id.as_deref(),
            did,
            allowed: a.resolved.map(|d| d != ApprovalDecision::Deny),
        },
        false => Event::Question {
            answered: a.resolved.is_some(),
        },
    };
    match row {
        Row::Live => Event::Text,
        Row::Plan => Event::Plan,
        Row::Worker(..) | Row::Subs(..) => Event::Worker { call: None },
        Row::Thinking(i) => Event::Thought {
            ms: (tl.thinking.get(i)).and_then(|t| between(t.started, t.ended)),
        },
        Row::Step(a) | Row::Item(a) => match &tl.items[a.ix] {
            Item::Tool(t) => Event::Step {
                call: &t.call_id,
                did,
                ok: t.ok,
                exit: (t.ok == Some(false) && !did.icon.is_empty())
                    .then(|| t.output.as_deref().and_then(exit_code))
                    .flatten(),
                ms: between(t.started_at, t.finished_at),
            },
            Item::Approval(a) => asked(a),
            Item::Msg {
                role: Role::Assistant,
                ..
            } => Event::Text,
            _ => Event::Aside,
        },
        _ => Event::Aside,
    }
}

/// Layouts by [`asked`].
pub(crate) type Layouts = HashMap<u64, Rc<Layout>>;

/// All that the layout of a turn without words depends on, in short.
fn asked(turn: &Turn, detail: Detail, opened: Option<bool>) -> u64 {
    let mut h = DefaultHasher::new();
    let error = match turn.state {
        State::Working => None,
        State::Over { error } => Some(error),
    };
    (error, turn.latest, turn.ms, opened).hash(&mut h);
    std::mem::discriminant(&detail).hash(&mut h);
    for e in turn.events {
        std::mem::discriminant(e).hash(&mut h);
        match *e {
            Event::Thought { ms } => ms.hash(&mut h),
            Event::Step {
                call, ok, exit, ms, ..
            } => (call, ok, exit, ms).hash(&mut h),
            Event::Approval { call, allowed, .. } => (call, allowed).hash(&mut h),
            Event::Question { answered } => answered.hash(&mut h),
            Event::Worker { call } => call.hash(&mut h),
            Event::Text | Event::Plan | Event::Aside => {}
        }
    }
    h.finish()
}

/// `rows` as `detail` shows them, turn by turn, and what they then point at. A turn whose items
/// `leads` somewhere ends with a row of those places.
pub(crate) fn lay(
    rows: Vec<TlRow>,
    tl: &TimelineState,
    detail: Detail,
    working: bool,
    turns: &[TurnInfo],
    errors: &Errors,
    leads: impl Fn(Range<usize>) -> bool,
) -> (Vec<TlRow>, Laid) {
    let mut out = Vec::with_capacity(rows.len() + 8);
    let mut laid = Laid::default();
    let before = tl.layouts.take();
    let mut layouts = Layouts::with_capacity(before.len());
    let mut chunks = rows
        .chunk_by(|_, next| !matches!(next.row, Row::User(..)))
        .peekable();
    while let Some(chunk) = chunks.next() {
        let last = chunks.peek().is_none();
        let muted = chunk[0].muted;
        // One that began on an earlier page has no message here.
        let (key, n, from) = match chunk[0].row {
            Row::User(a, n) => (a.key, Some(n), a.ix + 1),
            _ => (0, tl.users_before.checked_sub(1), 0),
        };
        let above = usize::from(matches!(chunk[0].row, Row::User(..) | Row::LoadEarlier));
        out.extend_from_slice(&chunk[..above]);
        let (ends, body): (Vec<_>, Vec<_>) =
            (chunk[above..].iter().copied()).partition(|r| r.row == Row::Error);
        let body = with_links(body, tl, from, muted, &leads);

        let info = n.and_then(|n| turns.get(n));
        let error = tl.turn_error.as_deref().filter(|_| last);
        let error = error.or_else(|| {
            let info = info?;
            let known = errors.get(&info.turn_id).map(String::as_str);
            known.or((info.ok == Some(false)).then_some(UNFINISHED))
        });
        let events: Vec<Event> = body.iter().map(|r| event(r.row, tl, NO_WORDS)).collect();
        let turn = Turn {
            events: &events,
            state: match last && working {
                true => State::Working,
                false => State::Over { error },
            },
            latest: last,
            ms: info
                .filter(|t| t.started_at > 0)
                .and_then(|t| between(t.started_at, t.finished_at))
                .filter(|ms| *ms >= 1000),
        };
        let mut ask = |opened| {
            let key = asked(&turn, detail, opened);
            let new = || Rc::new(lay_out(&turn, detail, opened));
            let layout = before.get(&key).cloned().unwrap_or_else(new);
            layouts.insert(key, layout.clone());
            layout
        };
        let mut layout = ask(tl.turn_open.get(&key).copied());
        // What a search went to shows, also where its turn is folded.
        let sought = |i: usize| matches!(body[i].row, Row::Item(a) if tl.shown == Some(a.key));
        let hides = |i: &bunshn_client::turn::Item| {
            !i.stays && matches!(i.is, Is::Text { event, .. } if sought(event))
        };
        if !layout.open() && layout.items.iter().any(hides) {
            layout = ask(Some(true));
        }

        let open = layout.open();
        if let Some(head) = &layout.head {
            let ix = laid.heads.len();
            laid.heads.push(head.clone());
            let row = Row::Turn(At { ix, key }, open);
            out.push(TlRow { row, muted });
        }
        // A turn that only "failed" has no more to say.
        if let Some(why) = layout.why.as_ref().filter(|why| *why != "failed") {
            let ix = laid.whys.len();
            laid.whys.push(why.clone());
            let row = Row::Why(At { ix, key });
            out.push(TlRow { row, muted });
        }
        let step = |event: usize| match body[event].row {
            Row::Item(a) => Row::Step(a),
            row => row,
        };
        laid.allowed
            .extend(layout.allowed.iter().filter_map(|&i| match body[i].row {
                Row::Item(a) => Some(a.ix),
                _ => None,
            }));
        for item in layout.shown() {
            match &item.is {
                &Is::Text { event, past } => {
                    if let (true, Row::Item(a)) = (past, body[event].row) {
                        laid.past.insert(a.key);
                    }
                    out.push(body[event]);
                }
                &Is::Card { event, .. } => out.push(body[event]),
                Is::Line(line) => {
                    let muted = body[line.rows[0].event].muted;
                    let steps: Vec<Row> = line.rows.iter().map(|r| step(r.event)).collect();
                    let key = step_key(step(line.id));
                    let open = tl.line_open.get(&key).copied().unwrap_or(line.open);
                    let ix = laid.lines.len();
                    let row = Row::Line(At { ix, key }, steps.len(), open);
                    out.push(TlRow { row, muted });
                    if open {
                        out.extend(steps.iter().map(|&row| TlRow { row, muted }));
                    }
                    laid.lines.push(steps);
                }
            }
        }
        out.extend(ends);
    }
    tl.layouts.replace(layouts);
    (out, laid)
}

/// The rows of one turn, whose items begin at `from`, with a row for the places it leads to: on
/// the line of the changed files, which end the turn.
fn with_links(
    mut body: Vec<TlRow>,
    tl: &TimelineState,
    from: usize,
    muted: bool,
    leads: impl Fn(Range<usize>) -> bool,
) -> Vec<TlRow> {
    let after = tl.items.get(from..).unwrap_or_default();
    let end = from + after.iter().position(Item::is_user).unwrap_or(after.len());
    if from >= end || !leads(from..end) {
        return body;
    }
    let at = |ix: usize| At {
        ix,
        key: tl.items[ix].key(),
    };
    let links = |changed| Row::Links(at(from), at(end - 1), changed);
    // A handoff belongs to the message below.
    let next = |a: At| matches!(tl.items[a.ix], Item::HandedOver { .. });
    let tail = body.iter().position(|r| match r.row {
        Row::Changed(_) => true,
        Row::Item(a) => next(a),
        _ => false,
    });
    match tail.map(|i| (i, body[i].row)) {
        Some((i, Row::Changed(t))) => body[i].row = links(Some(t)),
        found => {
            let row = links(None);
            let at = found.map_or(body.len(), |(i, _)| i);
            body.insert(at, TlRow { row, muted });
        }
    }
    body
}

/// How many lines were added and removed. What is zero is left out.
fn counts(lines: Lines, pal: &Palette) -> impl IntoIterator<Item = Div> + use<> {
    [
        (lines.plus(), pal.success_fg),
        (lines.minus(), pal.error_fg),
    ]
    .into_iter()
    .filter(|(text, _)| !text.is_empty())
    .map(|(text, color)| mono(text, theme::text::SM).flex_none().text_color(color))
}

fn chevron(open: bool, pal: &Palette) -> gpui_kit::component::Icon {
    let name = match open {
        true => "chevron-down",
        false => "chevron-right",
    };
    glyph(name, theme::glyph::MD, pal.muted_fg)
}

/// The name of a step, cut short where there is no room: code as code.
fn name(text: String, kind: Kind) -> Div {
    let code = matches!(kind, Kind::Looked | Kind::Changed | Kind::Ran);
    let name = match code {
        true => mono(text, theme::text::SM),
        false => div().child(text),
    };
    name.min_w_0().truncate()
}

/// Why a turn failed.
pub(crate) fn why_row(chat: &Chat, a: At, pal: &Palette) -> AnyElement {
    div()
        .text_size(px(theme::text::MD))
        .text_color(pal.error_fg)
        .children(chat.laid.whys.get(a.ix).cloned())
        .into_any_element()
}

fn toggle_step(tl: &mut TimelineState, row: Row) {
    match row {
        Row::Thinking(i) => {
            if let Some(t) = tl.thinking.get_mut(i) {
                t.open = !t.open;
            }
        }
        Row::Step(a) => {
            if let Some(Item::Tool(t)) = tl.items.get_mut(a.ix) {
                t.expanded = !t.expanded;
            }
        }
        _ => {}
    }
}

impl Chat<'_> {
    /// The state of the steps. Their input does not change; what else is named is in
    /// [`Laid::names`].
    fn words_key(&self, rows: &[Row]) -> u64 {
        let mut h = DefaultHasher::new();
        self.laid.names.hash(&mut h);
        for &row in rows {
            step_key(row).hash(&mut h);
            match row {
                Row::Step(a) => match &self.tl.items[a.ix] {
                    Item::Tool(t) => (t.ok, t.started_at, t.finished_at).hash(&mut h),
                    Item::Approval(a) => {
                        a.resolved.map(|d| d != ApprovalDecision::Deny).hash(&mut h)
                    }
                    _ => {}
                },
                Row::Thinking(i) => {
                    let thought = self.tl.thinking.get(i);
                    thought.map(|t| (t.started, t.ended)).hash(&mut h);
                }
                _ => {}
            }
        }
        h.finish()
    }
}

impl BunshnApp {
    /// The open chat.
    pub(crate) fn open_chat(&self) -> Chat<'_> {
        Chat {
            of: None,
            tl: &self.tl,
            laid: &self.tl_laid,
            thread: self.selected_thread(),
            root: self.thread_root(),
        }
    }

    /// The chat with [`Chat::of`].
    pub(crate) fn chat_mut(&mut self, of: Option<&Key>) -> Option<&mut TimelineState> {
        match of {
            None => Some(&mut self.tl),
            Some(Key::Thread(id)) => self.kids.tl.get_mut(id),
            Some(key) => Some(&mut self.kids.panes.get_mut(key)?.agent.as_mut()?.tl),
        }
    }

    /// The line over a turn. A click opens or folds the turn.
    pub(crate) fn render_turn_head(
        &self,
        chat: &Chat,
        a: At,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let Some(head) = chat.laid.heads.get(a.ix) else {
            return div().into_any_element();
        };
        let open = head.open;
        let of = chat.of.cloned();
        let line = div()
            .id(("turn", a.key as usize))
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(24.))
            .text_size(px(theme::text::MD))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if head.bad { pal.error_fg } else { pal.muted_fg })
            .when(head.bad, |d| {
                d.child(glyph("circle-x", theme::glyph::MD, pal.error_fg))
            })
            .child(head.text.clone())
            .when(head.folds, |d| {
                d.cursor_pointer()
                    .hover(|s| s.opacity(0.8))
                    .child(chevron(open, &pal))
                    .on_click(cx.listener(move |app, _, _, cx| {
                        if let Some(tl) = app.chat_mut(of.as_ref()) {
                            tl.turn_open.insert(a.key, !open);
                            tl.shown = None;
                        }
                        cx.notify();
                    }))
            });
        // A block around the line, so a click lands only on what it says.
        div().flex().child(line).into_any_element()
    }

    /// What was done for the text above, in one line. A click opens or folds its steps.
    pub(crate) fn render_step_line(
        &self,
        chat: &Chat,
        a: At,
        open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let steps = chat.laid.lines.get(a.ix).map(Vec::as_slice);
        let Some(line) = steps.and_then(|s| self.line_words(chat, s)) else {
            return div().into_any_element();
        };
        let color = if open { pal.foreground } else { pal.muted_fg };
        let of = chat.of.cloned();
        let part = |p: Part| {
            let (mark, color) = match p.bad {
                true => (pal.error_fg, pal.error_fg),
                false => (pal.muted_fg, color),
            };
            let more = (!p.more.is_empty()).then(|| format!(", {}", p.more));
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .min_w_0()
                // What failed is the last to be cut short.
                .flex_shrink(if p.bad { 0.001 } else { 1. })
                .text_color(color)
                .child(glyph(&p.icon, theme::glyph::MD, mark).flex_none())
                .child(
                    div()
                        .flex()
                        .min_w_0()
                        .child(name(p.name, p.kind))
                        .children(more.map(|more| div().flex_none().child(more))),
                )
                .children(counts(p.lines, &pal))
        };
        let line = div()
            .id(("line", a.key as usize))
            .flex()
            .items_center()
            .gap(px(14.))
            .min_w_0()
            .h(px(24.))
            .text_size(px(theme::text::SM))
            .cursor_pointer()
            .hover(|s| s.opacity(0.8))
            .on_click(cx.listener(move |app, _, _, cx| {
                if let Some(tl) = app.chat_mut(of.as_ref()) {
                    tl.line_open.insert(a.key, !open);
                }
                cx.notify();
            }))
            .children(line.parts.iter().cloned().map(part))
            .child(chevron(open, &pal).flex_none().ml(px(-6.)));
        div().flex().child(line).into_any_element()
    }

    /// One step or thought of an opened line.
    pub(crate) fn render_step(&self, chat: &Chat, row: Row, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let Some(step) = self
            .line_words(chat, &[row])
            .and_then(|l| l.rows.first().cloned())
        else {
            return div().into_any_element();
        };
        let (look, body) = match row {
            Row::Thinking(i) => {
                let thought = chat.tl.thinking.get(i).filter(|t| t.open);
                let text = thought.map(|t| {
                    div()
                        .pl(px(20.))
                        .pb(px(4.))
                        .text_size(px(theme::text::SM))
                        .text_color(pal.muted_fg)
                        .whitespace_normal()
                        .child(t.text.clone())
                });
                (None, text)
            }
            Row::Step(a) => match &chat.tl.items[a.ix] {
                Item::Tool(t) => {
                    let mut look = self.step_look(t);
                    let quoted = look.as_mut().filter(|_| t.expanded);
                    let body = match quoted.and_then(|l| l.other.take()) {
                        Some(quoted) => {
                            Some(self.render_quoted(a.ix, quoted, chat.thread, &pal, cx))
                        }
                        None => t
                            .expanded
                            .then(|| self.step_body(t, &chat.root, &pal).border_0()),
                    };
                    (look, body)
                }
                _ => (None, None),
            },
            _ => (None, None),
        };
        // A permission that no step came of has no more to it than its row.
        let opens = match row {
            Row::Step(a) => matches!(chat.tl.items[a.ix], Item::Tool(_)),
            _ => true,
        };
        let of = chat.of.cloned();
        let line = step_row(&step, look.as_ref(), &pal)
            .id(("step", step_key(row) as usize))
            .when(opens, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(pal.accent.opacity(0.4)))
                    .on_click(cx.listener(move |app, _, _, cx| {
                        if let Some(tl) = app.chat_mut(of.as_ref()) {
                            toggle_step(tl, row);
                        }
                        cx.notify();
                    }))
            });
        // The thin line on the left goes on from one row to the next.
        div()
            .ml(px(6.))
            .pl(px(9.))
            .border_l_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .child(line)
            .children(body)
            .into_any_element()
    }

    /// The mark on the working line that the user allowed what runs.
    pub(crate) fn allowed_now(&self, chat: &Chat, pal: &Palette) -> Option<Stateful<Div>> {
        let root = &chat.root;
        let its = chat.laid.allowed.iter();
        let names: Vec<String> = its
            .filter_map(|ix| match chat.tl.items.get(*ix)? {
                Item::Approval(a) => Some(self.asked_words(a, root).target),
                _ => None,
            })
            .collect();
        (!names.is_empty()).then(|| {
            shield(format!("You allowed {}", names.join(", ")), pal)
                .debug_selector(|| "allowed-now".into())
        })
    }

    /// What a permission is for, in words.
    fn asked_words(&self, a: &ApprovalItem, root: &str) -> Described {
        describe(&a.tool_name, &a.summary, &a.input_json, root, &|id| {
            self.thread_label(id)
        })
    }

    /// The line of these steps and thoughts, all of which are over, with its words.
    pub(crate) fn line_words(&self, chat: &Chat, steps: &[Row]) -> Option<Rc<Line>> {
        let mut rows = Vec::with_capacity(steps.len());
        for &row in steps {
            rows.push(row);
            if let Row::Step(a) = row
                && chat.tl.told(a.ix + 1)
            {
                let ix = a.ix + 1;
                let key = chat.tl.items[ix].key();
                rows.push(Row::Step(At { ix, key }));
            }
        }
        let key = chat.words_key(&rows);
        if let Some(line) = chat.tl.words.borrow().get(&key) {
            return Some(line.clone());
        }
        let line = Rc::new(self.make_words(chat, &rows)?);
        let mut words = chat.tl.words.borrow_mut();
        if words.len() >= WORDS {
            words.clear();
        }
        words.insert(key, line.clone());
        Some(line)
    }

    /// In short, what the words of a step can name besides its own input: the folder, threads,
    /// commands and pages.
    pub(crate) fn names(&self, root: &str) -> u64 {
        let mut h = DefaultHasher::new();
        root.hash(&mut h);
        for t in &self.threads {
            (&t.id, &t.title, t.provider.agent()).hash(&mut h);
        }
        for r in self.runs_here() {
            (r.id, &r.command, &r.action, r.ended_at).hash(&mut h);
        }
        self.scratch_titles().hash(&mut h);
        h.finish()
    }

    fn make_words(&self, chat: &Chat, rows: &[Row]) -> Option<Line> {
        let root = &chat.root;
        let said: Vec<Option<Described>> = (rows.iter())
            .map(|row| match row {
                Row::Step(a) => match &chat.tl.items[a.ix] {
                    Item::Tool(t) => Some(self.step_words(t, root)),
                    Item::Approval(a) => Some(self.asked_words(a, root)),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        let events: Vec<Event> = (rows.iter().zip(&said))
            .map(|(row, said)| event(*row, chat.tl, said.as_ref().map_or(NO_WORDS, Did::from)))
            .collect();
        let turn = Turn {
            events: &events,
            state: State::Over { error: None },
            latest: false,
            ms: None,
        };
        let items = lay_out(&turn, Detail::ShowAll, None).items;
        items.into_iter().find_map(|i| match i.is {
            Is::Line(line) => Some(line),
            _ => None,
        })
    }
}

/// Icon and name on the left; on the right what is known of how it went.
fn step_row(step: &Step, look: Option<&LookedUp>, pal: &Palette) -> Div {
    let bad = step.how.bad();
    let color = match (bad, step.kind) {
        (true, _) => pal.error_fg,
        (_, Kind::Thought) => pal.muted_fg,
        _ => pal.foreground,
    };
    let quiet = if bad { pal.error_fg } else { pal.muted_fg };
    let small = |text: &str| {
        let text = (!text.is_empty()).then(|| text.to_owned());
        text.map(|text| div().flex_none().child(text))
    };
    // What was looked up in threads is told in words, not as code.
    let kind = look.map_or(step.kind, |_| Kind::Other);
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(24.))
        .pl(px(4.))
        .rounded(px(6.))
        .text_size(px(theme::text::SM))
        .text_color(quiet)
        .child(glyph(&step.icon, theme::glyph::MD, quiet).flex_none())
        .child(name(step.name.clone(), kind).text_color(color))
        .when(!step.scope.is_empty(), |d| {
            d.child(
                mono(step.scope.clone(), theme::text::SM)
                    .min_w_0()
                    .truncate(),
            )
        })
        .children(look.and_then(|l| small(&l.found)))
        .when(look.is_some_and(|l| l.other.is_some()), |d| {
            d.child(
                div()
                    .flex_none()
                    .px(px(7.))
                    .rounded_full()
                    .bg(pal.warning_fg.opacity(0.16))
                    .text_color(pal.warning_fg)
                    .text_size(px(theme::text::XS))
                    .child("other thread"),
            )
        })
        .child(div().flex_1())
        .when(step.allowed, |d| {
            d.child(shield("You allowed it".to_owned(), pal))
        })
        .children(counts(step.lines, pal))
        .children(small(&step.exit))
        .children(small(&step.time))
}

/// The user allowed it; `tip` says what.
fn shield(tip: String, pal: &Palette) -> Stateful<Div> {
    div()
        .id("allowed")
        .flex_none()
        .tooltip(crate::panel::tip(tip))
        .child(glyph("shield-check", theme::glyph::MD, pal.muted_fg))
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use bunshn_client::turn::{How, Part, Row as Step};
    use bunshn_protocol::{
        ApprovalDecision, ApprovalId, Event, Role, ThreadId, ThreadStatus, TurnId, TurnInfo,
    };
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use crate::BunshnApp;
    use crate::drawn;
    use crate::net::NetEvent;
    use crate::timeline::{Item, Row};

    fn here() -> ThreadId {
        ThreadId("t1".into())
    }

    fn says(role: Role, text: &str) -> Event {
        Event::MessageAppended {
            thread_id: here(),
            role,
            text: text.into(),
            message_id: None,
        }
    }

    /// A step that begins, and its end with `ok` and what came back.
    fn step(call: &str, name: &str, input: &str, end: Option<(bool, &str)>) -> Vec<Event> {
        let mut out = vec![Event::ToolCallStarted {
            thread_id: here(),
            call_id: call.into(),
            name: name.into(),
            input_summary: String::new(),
            input_json: input.into(),
        }];
        out.extend(end.map(|(ok, output)| Event::ToolCallFinished {
            thread_id: here(),
            call_id: call.into(),
            ok,
            output_excerpt: output.into(),
        }));
        out
    }

    fn asks(call: &str, command: &str, decision: ApprovalDecision) -> [Event; 2] {
        let approval_id = ApprovalId(format!("ask-{call}"));
        [
            Event::ApprovalRequested {
                thread_id: here(),
                approval_id: approval_id.clone(),
                tool_name: "Bash".into(),
                input_summary: command.into(),
                input_json: format!(r#"{{"command":"{command}"}}"#),
                call_id: Some(call.into()),
            },
            Event::ApprovalResolved {
                thread_id: here(),
                approval_id,
                decision,
            },
        ]
    }

    /// A chat with these events, whose turn goes on.
    fn chat(
        events: Vec<Event>,
        cx: &mut TestAppContext,
    ) -> (Entity<BunshnApp>, &mut VisualTestContext) {
        let (app, cx) = drawn::app(cx);
        app.update(cx, |app, cx| {
            app.projects = vec![drawn::project("p", "t1")];
            app.threads = vec![drawn::working(1)].into();
            app.selected = Some(here());
            app.tl.apply(says(Role::User, "go"));
            for e in events {
                app.tl.apply(e);
            }
            cx.notify();
        });
        cx.run_until_parked();
        (app, cx)
    }

    fn line(app: &BunshnApp) -> (Vec<Part>, Vec<Step>) {
        let line = app
            .line_words(&app.open_chat(), &app.tl_laid.lines[0])
            .expect("a line");
        (line.parts.clone(), line.rows.clone())
    }

    #[gpui_kit::test]
    fn a_line_names_its_steps_and_what_failed(cx: &mut TestAppContext) {
        let edit = r#"{"file_path":"/p/src/a.rs","old_string":"x","new_string":"y\nz"}"#;
        let mut events = vec![says(Role::Assistant, "Now")];
        events.extend(step("e", "Edit", edit, Some((true, ""))));
        let test = r#"{"command":"cargo test"}"#;
        let output = Some((false, "Process exited with code 101"));
        events.extend(step("t", "Bash", test, output));
        events.extend(step("no", "Bash", r#"{"command":"rm x"}"#, None));
        events.extend(asks("no", "rm x", ApprovalDecision::Deny));
        events.extend(step("yes", "Bash", r#"{"command":"make"}"#, None));
        events.extend(asks("yes", "make", ApprovalDecision::AllowOnce));
        events.extend(step("r", "Read", r#"{"file_path":"/p/b.rs"}"#, None));
        let (app, cx) = chat(events, cx);
        app.update(cx, |app, cx| {
            let (parts, rows) = line(app);
            let names: Vec<_> = parts.iter().map(|p| (p.name.as_str(), p.bad)).collect();
            assert_eq!(names, [("a.rs", false), ("cargo test", true)]);
            assert_eq!(parts[1].more, "1 more");
            assert_eq!(parts[0].lines.plus(), "+2");
            // Those that still run are not in it.
            let rows: Vec<_> = rows
                .iter()
                .map(|r| (r.name.as_str(), r.how, r.exit.as_str()))
                .collect();
            assert_eq!(
                rows,
                [
                    ("src/a.rs", How::Done, ""),
                    ("cargo test", How::Failed, "exit 101"),
                    ("rm x", How::Denied, ""),
                ]
            );
            let done = step("yes", "Bash", "", Some((true, ""))).remove(1);
            app.tl.apply(done);
            cx.notify();
        });
        cx.run_until_parked();
        app.read_with(cx, |app, _| {
            let (_, rows) = line(app);
            assert!(rows[3].allowed && rows[3].name == "make");
        });
    }

    #[gpui_kit::test]
    fn a_step_that_runs_shows_that_it_was_allowed(cx: &mut TestAppContext) {
        let mut events = step("m", "Bash", r#"{"command":"make"}"#, None);
        events.extend(asks("m", "make", ApprovalDecision::AllowOnce));
        let (app, cx) = chat(events, cx);
        assert!(cx.debug_bounds("allowed-now").is_some());
        app.update(cx, |app, cx| {
            app.tl
                .apply(step("m", "Bash", "", Some((true, ""))).remove(1));
            cx.notify();
        });
        cx.run_until_parked();
        // Now its own row says so.
        assert!(cx.debug_bounds("allowed-now").is_none());
    }

    /// The server says only that such a turn did not end well.
    #[gpui_kit::test]
    fn a_stopped_turn_says_so_as_long_as_the_app_knows(cx: &mut TestAppContext) {
        let words = vec![says(Role::Assistant, "one")];
        let (app, cx) = chat(words, cx);
        let turn = |id: &str, ok| TurnInfo {
            turn_id: TurnId(id.into()),
            thread_id: here(),
            started_at: 1000,
            finished_at: Some(126_000),
            ok,
            has_checkpoint: false,
            reverted: false,
            files_changed: 0,
            additions: 0,
            deletions: 0,
            usage: None,
        };
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            let ends = Event::TurnCompleted {
                thread_id: here(),
                turn_id: TurnId("u1".into()),
                ok: false,
                error: Some("interrupted".into()),
                usage: None,
            };
            for e in [ends, says(Role::User, "more")] {
                app.apply(env.clone(), NetEvent::Event(e), window, cx);
            }
            app.tl.turn_error = None;
            app.turns = vec![turn("u1", Some(false)), turn("u2", None)];
            cx.notify();
        });
        cx.run_until_parked();
        let head = |app: &BunshnApp| app.tl_laid.heads[0].text.clone();
        assert_eq!(
            app.read_with(cx, |app, _| head(app)),
            "Stopped after 2m 05s"
        );
        // One that this app did not see end.
        app.update(cx, |app, cx| {
            app.turns[0].turn_id = TurnId("old".into());
            cx.notify();
        });
        cx.run_until_parked();
        let old = app.read_with(cx, |app, _| head(app));
        assert_eq!(old, "Unfinished after 2m 05s");
    }

    #[gpui_kit::test]
    fn the_input_of_a_step_is_read_once(cx: &mut TestAppContext) {
        let read = r#"{"file_path":"/p/b.rs"}"#;
        let mut events = step("a", "Read", read, Some((true, "")));
        let to = r#"{"thread_id":"t1"}"#;
        events.extend(step("b", "mcp__bunshn__wait_thread", to, Some((true, ""))));
        let (app, cx) = chat(events, cx);
        let name = |app: &BunshnApp, ix: usize| line(app).1[ix].name.clone();
        let titled = app.read_with(cx, |app, _| name(app, 1));
        app.update(cx, |app, cx| {
            let Item::Tool(t) = &mut app.tl.items[1] else {
                panic!("a step")
            };
            t.input_json = "{}".into();
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(app.read_with(cx, |app, _| name(app, 0)), "b.rs");
        // A new title of the thread it names shows.
        app.update(cx, |app, cx| {
            app.threads[0].title = "Renamed".into();
            cx.notify();
        });
        cx.run_until_parked();
        let now = app.read_with(cx, |app, _| name(app, 1));
        assert!(now != titled && now.contains("Renamed"), "{now}");
    }

    #[gpui_kit::test]
    fn only_a_turn_that_changed_is_laid_out_again(cx: &mut TestAppContext) {
        let read = |call| step(call, "Read", r#"{"file_path":"/p/b.rs"}"#, Some((true, "")));
        let mut events = vec![says(Role::Assistant, "one")];
        events.extend(read("a"));
        events.push(says(Role::User, "more"));
        events.extend(read("b"));
        let (app, cx) = chat(events, cx);
        let kept = |app: &BunshnApp| app.tl.layouts.borrow().clone();
        let before = app.read_with(cx, |app, _| kept(app));
        assert_eq!(before.len(), 2);
        app.update(cx, |app, cx| {
            read("c").into_iter().for_each(|e| app.tl.apply(e));
            cx.notify();
        });
        cx.run_until_parked();
        let after = app.read_with(cx, |app, _| kept(app));
        let same = |k: &u64| before.get(k).is_some_and(|l| Rc::ptr_eq(l, &after[k]));
        assert_eq!(
            (after.len(), after.keys().filter(|k| same(k)).count()),
            (2, 1)
        );
    }

    /// Whatever is chosen, the opened turn has every step, text and thought.
    #[gpui_kit::test]
    fn every_step_and_thought_is_in_the_opened_turn(cx: &mut TestAppContext) {
        use crate::settings::ChatDetail;
        let read = |call: &str| {
            step(
                call,
                "Read",
                r#"{"file_path":"/p/b.rs"}"#,
                Some((true, "x")),
            )
        };
        let mut events = vec![says(Role::Assistant, "one")];
        events.extend(read("a"));
        events.push(says(Role::Assistant, "two"));
        events.extend(read("b"));
        events.push(says(Role::Assistant, "done"));
        let (app, cx) = chat(events, cx);
        app.update(cx, |app, _| {
            app.tl.reasoning("hm");
            app.tl.thinking[0].at = 3;
            app.tl.apply(Event::TurnCompleted {
                thread_id: here(),
                turn_id: TurnId("u".into()),
                ok: true,
                error: None,
                usage: None,
            });
            app.threads[0].status = ThreadStatus::Idle;
        });
        for detail in ChatDetail::ALL {
            app.update(cx, |app, cx| {
                app.settings.chat_detail = detail;
                app.tl.turn_open.insert(app.tl.items[0].key(), true);
                app.sync_timeline(false);
                let lines = app.tl_rows.iter().filter_map(|r| match r.row {
                    Row::Line(a, ..) => Some((a.key, true)),
                    _ => None,
                });
                app.tl.line_open.extend(lines);
                cx.notify();
            });
            cx.run_until_parked();
            app.read_with(cx, |app, _| {
                let rows = app.tl_rows.iter().map(|r| r.row);
                let mut its: Vec<usize> = rows
                    .clone()
                    .filter_map(|r| match r {
                        Row::User(a, _) | Row::Item(a) | Row::Step(a) => Some(a.ix),
                        _ => None,
                    })
                    .collect();
                its.sort_unstable();
                assert_eq!(its, [0, 1, 2, 3, 4, 5], "{detail:?}");
                assert_eq!(rows.filter(|r| *r == Row::Thinking(0)).count(), 1);
            });
        }
    }
}
