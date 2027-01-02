//! What works below the open chat (`bunshn_client::workers`): the rows in the chat, the working
//! line above the message box, and the Work card of the chat's panel.

use std::collections::HashSet;

use bunshn_client::asks::asked_at;
use bunshn_client::helpers::Known;
use bunshn_client::words::{field, one_line, own_tool, permit, step_run};
use bunshn_client::workers::{
    self, Kind, Line, Mark, Now, Of, State, Turn, Work, Worker, apart, beside, is_helper, is_wait,
};
use bunshn_protocol::{Thread, ThreadId, ThreadStatus};
use gpui_kit::component::{
    Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::cards::{glyph, mono};
use crate::panes::Key;
use crate::runs::run_label;
use crate::settings::PanelTab;
use crate::sidebar::{icon, spinner};
use crate::subthread::result_line;
use crate::theme::{self, Palette, palette, text};
use crate::timeline::{Edge, Item, Row, TimelineState, ToolItem, hash, now_ms};
use crate::turns::Chat;

/// The lines of the open working line, each with how many it sits under.
pub(crate) type Lines = Vec<(usize, Worker)>;

/// The height of a line of the open working line.
const LINE_H: f32 = 28.;
/// The rows of the Work card that are over; the others are in the chat.
const FINISHED: usize = 30;
/// The most sub-threads started together with a line in the chat; the tool has all.
const SUBS: usize = 12;
/// And how many a click on the rest adds: each is drawn, on screen or not.
const MORE: usize = 200;

pub(crate) fn key(of: &Of) -> u64 {
    match of {
        Of::Thread(id) => hash(&id.0),
        Of::Helper(call) => hash(&format!("helper {call}")),
        Of::Command(run) => hash(&format!("command {run}")),
    }
}

/// The [`key`] of the helper that a step began.
pub(crate) fn helper_key(t: &ToolItem) -> Option<u64> {
    is_helper(&t.name).then(|| key(&Of::Helper(t.call_id.clone())))
}

pub(crate) fn dot(color: Hsla) -> AnyElement {
    div()
        .flex_none()
        .size(px(8.))
        .rounded_full()
        .bg(color)
        .into_any_element()
}

/// How a worker stands, on the right of its row; `read`: its end is no news.
pub(crate) fn state_mark(state: State, read: bool, pal: &Palette) -> AnyElement {
    let ended = |name, color| glyph(name, theme::glyph::MD, color).into_any_element();
    let mark = match state {
        State::Working => spinner(pal, theme::glyph::MD),
        State::NeedsYou => dot(pal.warning_fg),
        State::Below => crate::below::ring(pal).into_any_element(),
        State::Done if read => ended("circle-check", pal.muted_fg),
        State::Done => ended("circle-check", pal.success_fg),
        State::Failed => ended("circle-x", pal.error_fg),
        State::Stopped => ended("circle-stop", pal.muted_fg),
        State::Ended => ended("circle", pal.muted_fg),
    };
    div()
        .flex_none()
        .flex()
        .justify_center()
        .w(px(theme::glyph::MD))
        .child(mark)
        .into_any_element()
}

fn small(text: String, pal: &Palette) -> Div {
    div()
        .flex_none()
        .text_size(px(text::SM))
        .text_color(pal.muted_fg)
        .child(text)
}

/// `news`: the sub-thread is over and nobody has read its reply; `None`: not known of this one.
fn title(w: &Worker, news: Option<bool>) -> Div {
    let weight = match news {
        Some(true) => FontWeight::BOLD,
        Some(false) => FontWeight::NORMAL,
        None => FontWeight::MEDIUM,
    };
    match w.of {
        Of::Command(_) => mono(w.title.clone(), text::SM),
        _ => div().child(w.title.clone()),
    }
    .min_w_0()
    .truncate()
    .font_weight(weight)
}

/// "Sub-thread · Codex · Reading CHANGELOG.md".
fn about(w: &Worker, line: &str, pal: &Palette) -> Div {
    let failed = w.state == State::Failed;
    div()
        .flex()
        .min_w_0()
        .text_size(px(text::SM))
        .text_color(pal.muted_fg)
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .child(w.about()),
        )
        .when(!line.is_empty(), |d| {
            let line = format!("\u{a0}\u{b7} {line}");
            d.child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(failed, |d| d.text_color(pal.error_fg))
                    .child(line),
            )
        })
}

/// A click there leaves the focus where it is, mostly in the message box.
fn keep_focus(_: &MouseDownEvent, window: &mut Window, _: &mut App) {
    window.prevent_default();
}

fn kind_icon(w: &Worker, pal: &Palette) -> Icon {
    let color = match w.state.over() {
        true => pal.muted_fg,
        false => pal.foreground,
    };
    glyph(w.kind().icon(), theme::glyph::MD, color)
}

impl BunshnApp {
    /// All that works below the open chat.
    pub(crate) fn work_below(&self) -> Work {
        let Some(top) = self.selected_thread() else {
            return Work::default();
        };
        let works = workers::works_below(&self.threads);
        let asks = self.threads.iter().any(bunshn_client::asks::waits);
        let nav = self.nav();
        let kids = workers::under(top, &self.threads);
        let kids = kids.into_iter().map(|(t, up)| (t, Some(up)));
        let mut all = Vec::new();
        for (t, up) in std::iter::once((top, None)).chain(kids) {
            let tl = match t.id == top.id {
                true => Some(&self.tl),
                false => self.kids.tl.get(&t.id),
            };
            if let Some(up) = up {
                let below = (
                    if asks { nav.waiting(&t.id).len() } else { 0 },
                    works.get(&t.id).copied().unwrap_or(0),
                );
                let differs = apart(t, up, &self.projects, |p| {
                    crate::providers::label(p).to_owned()
                });
                let turn = self.latest_turn(t, tl);
                all.push(workers::sub_thread(
                    t,
                    t.title.clone(),
                    differs,
                    turn,
                    below,
                ));
            }
            all.extend(tl.into_iter().flat_map(|tl| helpers(t, tl, &self.helpers)));
        }
        // Those of its sub-threads show in their own chats: the phone knows no others either.
        let root = self.thread_dir(top);
        let runs = self.runs.get(&top.id).into_iter().flatten();
        all.extend(runs.map(|r| workers::command(&top.id, r, run_label(r, &root))));
        Work::new(&top.id, all)
    }

    /// Whether a sub-thread that is over has news for the user; `None` for all else.
    fn news(&self, w: &Worker) -> Option<bool> {
        let id = w.thread().filter(|_| w.state.over())?;
        let t = self.threads.iter().find(|t| t.id == *id)?;
        Some(t.unread_at.is_some())
    }

    /// How the latest turn of a sub-thread stands, as far as that is known here.
    pub(crate) fn latest_turn(&self, t: &Thread, tl: Option<&TimelineState>) -> Turn {
        let working = t.status != ThreadStatus::Idle;
        let last = self.kids.turns.get(&t.id).and_then(|all| all.last());
        // Once its turns are here, what happens is heard.
        let heard = last.is_some();
        // A turn that does not match the thread's state is about to be fetched again.
        let last = last.filter(|l| l.finished_at.is_none() == working && l.started_at > 0);
        let mut turn = Turn {
            began: match last {
                Some(l) => Some(l.started_at),
                // Of a chat that is not loaded.
                None => (working && tl.is_none()).then_some(t.updated_at),
            },
            ended: last.and_then(|l| l.finished_at),
            ..Turn::default()
        };
        if t.status == ThreadStatus::NeedsYou {
            if let Some(l) = self.first_line(&t.id) {
                turn.began = asked_at(&l.id).or(turn.began);
                turn.line = match l.command {
                    true => format!("Run command?  {}", l.what),
                    false => l.what.clone(),
                };
            }
        } else if let Some(tl) = tl {
            if !working {
                turn.error = tl.turn_error.clone();
                turn.known = heard;
            }
            let (line, question) = self.says(t, tl);
            turn.line = if line.is_empty() { question } else { line };
        }
        turn
    }

    /// What a sub-thread does now, or its reply and the question it ends on.
    fn says(&self, t: &Thread, tl: &TimelineState) -> (String, String) {
        let root = self.thread_dir(t);
        result_line(tl, t.status == ThreadStatus::Working, |tool| {
            let d = bunshn_client::words::describe(
                &tool.name,
                &tool.summary,
                &tool.input_json,
                &root,
                &|id| self.thread_label(id),
            );
            let verb = tool.ok.map_or(d.verb_run, |ok| {
                bunshn_client::words::ended_verb(d.verb, ok)
            });
            format!("{verb} {}", d.target)
        })
    }

    /// Whether each of these sub-threads has its line: once all are done, unless the user says so.
    pub(crate) fn batch_open(&self, key: u64, kids: &[ThreadId]) -> bool {
        let said = self.tl.group_open.get(&key).copied();
        said.unwrap_or_else(|| self.batch_over(kids))
    }

    fn batch_over(&self, kids: &[ThreadId]) -> bool {
        (kids.iter()).all(|id| self.work_of(id).is_none_or(|w| w.state.over()))
    }

    /// The row that stands for a step of the open chat, if it began a worker.
    pub(crate) fn step_worker(&self, t: &ToolItem) -> Option<u64> {
        if let Some(key) = helper_key(t) {
            return Some(key);
        }
        if own_tool(&t.name) != Some("run_command") {
            return None;
        }
        let runs = self.runs_here();
        match step_run(&t.name, &t.input_json, t.output.as_deref(), runs)? {
            (run, true) => Some(key(&Of::Command(run.id))),
            _ => None,
        }
    }

    fn worker(&self, row: u64) -> Option<&Worker> {
        let mut own = self.work.rows.iter().filter(|(depth, _)| *depth == 0);
        own.find(|(_, w)| key(&w.of) == row).map(|(_, w)| w)
    }

    /// The row may fold away behind newer ones.
    pub(crate) fn worker_folds(&self, row: u64) -> bool {
        let w = self.worker(row);
        w.is_some_and(|w| matches!(w.state, State::Done | State::Stopped))
    }

    /// The line of the open chat above the message box.
    pub(crate) fn working_line(&self) -> Option<Line> {
        let status = self.cview()?.status;
        let none = ThreadId(String::new());
        let top = self.selected.as_ref().filter(|_| self.draft.is_none());
        let from = self.tl.turn_start(self.tl.items.len());
        let running = |t: &&ToolItem| t.ok.is_none() && !is_helper(&t.name);
        let steps = self.tl.items[from..].iter().rev().filter_map(|i| match i {
            Item::Tool(t) => Some(t),
            _ => None,
        });
        let steps: Vec<&ToolItem> = steps.filter(running).collect();
        let waits_for = steps.iter().find(|t| is_wait(&t.name)).and_then(|t| {
            let v = serde_json::from_str(&t.input_json).ok()?;
            let id = ThreadId(field(&v, &["thread_id"])?.to_owned());
            let known = self.work.rows.iter().any(|(_, w)| w.thread() == Some(&id));
            known.then_some(id)
        });
        let step = steps.first().filter(|_| waits_for.is_none());
        let ask = self.tl.first_approval().map(|a| {
            let what = match a.questions.first() {
                Some(q) => one_line(&q.question),
                None => permit(&a.tool_name, &a.summary, &a.input_json, &str::to_owned).title,
            };
            (what, asked_at(&a.id))
        });
        let now = Now {
            status: Some(status),
            ask,
            limit: self.stop_on_screen(),
            goal: self.goal_on_screen(),
            step: step.map(|t| self.step_words(t, &self.thread_root())),
            waits_for,
            thinks: self.tl.thinking.last().is_some_and(|t| t.ended.is_none()),
            writes: self.tl.live.is_some(),
            since: self.tl.working_since(),
        };
        workers::line(top.unwrap_or(&none), now, &self.work, &crate::limitstop::at)
    }

    pub(crate) fn toggle_lines(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = &self.selected {
            self.work_open.toggle(id);
            self.work_held = None;
            cx.notify();
        }
    }

    /// The pointer is over the lines, or no more.
    fn hold_lines(&mut self, on: bool, cx: &mut Context<Self>) {
        let live = || self.work.lines().map(|(d, w)| (d, w.clone())).collect();
        let chat = self.selected.clone().filter(|_| on);
        self.work_held = chat.map(|id| (id, live()));
        cx.notify();
    }

    /// The chat is not on screen.
    pub(crate) fn leave_lines(&mut self) {
        self.work_open.leave();
        self.work_held = None;
    }

    /// The lines that the working line has, if it `shows`, and for how many it has room, if it is
    /// open. Under the pointer neither moves.
    pub(crate) fn lines_now(&mut self, shows: bool) -> (Lines, Option<usize>) {
        let held = self.work_held.take();
        let Some(chat) = self.selected.clone().filter(|_| self.draft.is_none()) else {
            return (Vec::new(), None);
        };
        if !shows {
            self.work_open.room(&chat, 0);
            return (Vec::new(), None);
        }
        if let Some((_, mut lines)) = held.filter(|(id, _)| *id == chat) {
            self.work.hold(&mut lines);
            let room = self.work_open.last_room(&chat);
            self.work_held = Some((chat, lines.clone()));
            return (lines, room);
        }
        let lines: Lines = self.work.lines().map(|(d, w)| (d, w.clone())).collect();
        // Forgetting first: here the room is that of the lines, and only the phone keeps that of
        // lines that are over.
        self.work_open.room(&chat, 0);
        let room = self.work_open.room(&chat, lines.len());
        (lines, room.filter(|n| *n > 0))
    }

    /// Over the working line: what works below, a line each, with room for `room` of them.
    pub(crate) fn render_lines(
        &self,
        lines: &Lines,
        room: usize,
        max: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let lines = lines.iter().map(|(depth, w)| {
            let (of, under) = (w.of.clone(), w.under.clone());
            let time = w.time(now_ms());
            div()
                .id(("line", key(&w.of) as usize))
                .debug_selector(|| format!("line-{}", w.title))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .h(px(LINE_H))
                .pl(px(12. + 20. * *depth.min(&6) as f32))
                .pr_3()
                .cursor_pointer()
                .hover(|s| s.bg(pal.card))
                .on_click(cx.listener(move |app, _, window, cx| {
                    app.open_listed(of.clone(), under.clone(), window, cx)
                }))
                .child(kind_icon(w, &pal))
                .child(title(w, self.news(w)).max_w(relative(0.5)))
                .child(small(w.line.clone(), &pal).flex_1().min_w_0().truncate())
                .children((!time.is_empty()).then(|| small(time, &pal)))
                .child(state_mark(w.state, self.news(w) == Some(false), &pal))
        });
        div()
            .id("working-lines")
            .debug_selector(|| "working-lines".into())
            .on_hover(cx.listener(|app, on, _, cx| app.hold_lines(*on, cx)))
            .on_mouse_down(MouseButton::Left, keep_focus)
            .flex()
            .flex_col()
            .h(px((room as f32 * LINE_H).min(max)))
            .overflow_y_scroll()
            .border_b_1()
            .border_color(pal.border)
            .children(lines)
            .into_any_element()
    }

    /// What the agent of a panel's chat is at, in the last row of that chat.
    pub(crate) fn render_pane_line(&self, chat: &Chat, cx: &App) -> AnyElement {
        let (pal, tl) = (palette(cx), chat.tl);
        let Some(thread) = chat.thread else {
            return div().into_any_element();
        };
        // Of a helper there is no limit and no goal.
        let own = matches!(chat.of, Some(Key::Thread(_)));
        let turn = tl.items[tl.turn_start(tl.items.len())..].iter().rev();
        let steps = turn.filter_map(|i| match i {
            Item::Tool(t) if t.ok.is_none() && !is_helper(&t.name) => Some(t),
            _ => None,
        });
        let steps: Vec<&ToolItem> = steps.collect();
        let waited = steps.iter().find(|t| is_wait(&t.name)).and_then(|t| {
            let v = serde_json::from_str(&t.input_json).ok()?;
            let id = field(&v, &["thread_id"])?;
            self.threads.iter().find(|t| t.id.0 == id)
        });
        let helpers = Self::pane_helpers(tl).filter_map(|(_, t, ix)| self.pane_helper(chat, t, ix));
        let below = helpers.chain(waited.map(|t| self.thread_worker(t)));
        let rows: Vec<(usize, Worker)> = below.map(|w| (0, w)).collect();
        let work = Work {
            going: rows.len(),
            rows,
        };
        let step = steps.first().filter(|_| waited.is_none());
        let now = Now {
            status: Some(ThreadStatus::Working),
            ask: None,
            limit: self.stop_of(&thread.id).filter(|_| own),
            goal: self.goal_of(&thread.id).filter(|_| own),
            step: step.map(|t| self.step_words(t, &chat.root)),
            waits_for: waited.map(|t| t.id.clone()),
            thinks: tl.thinking.last().is_some_and(|t| t.ended.is_none()),
            writes: tl.live.is_some(),
            since: tl.working_since().filter(|at| *at > 0),
        };
        let Some(l) = workers::line(&thread.id, now, &work, &crate::limitstop::at) else {
            return div().into_any_element();
        };
        let still = |name| glyph(name, theme::glyph::MD, pal.muted_fg).into_any_element();
        let mark = match l.mark {
            Mark::Works => spinner(&pal, theme::glyph::MD),
            Mark::NeedsYou => dot(pal.warning_fg),
            Mark::Limit => still("clock"),
            Mark::Waits => still("hourglass"),
        };
        let time = l.time(now_ms());
        let what = match l.code {
            true => mono(l.what, text::SM),
            false => div().text_color(pal.muted_fg).child(l.what),
        };
        div()
            .debug_selector(|| "kid-working".into())
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(text::MD))
            .child(mark)
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .child(l.lead),
            )
            .child(what.flex_1().min_w_0().truncate())
            .children(self.allowed_now(chat, &pal))
            .children((!time.is_empty()).then(|| small(time, &pal)))
            .into_any_element()
    }

    /// The working line; a click goes to the request, or shows what works below, if `has` any,
    /// a line each. The button at its end opens the Work card.
    pub(crate) fn render_line(
        &self,
        l: &Line,
        has: bool,
        open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let still = |name| glyph(name, theme::glyph::MD, pal.muted_fg).into_any_element();
        let mark = match l.mark {
            Mark::Works => spinner(&pal, theme::glyph::MD),
            Mark::NeedsYou => dot(pal.warning_fg),
            Mark::Limit => still("clock"),
            Mark::Waits => still("hourglass"),
        };
        let what = match l.code {
            true => mono(l.what.clone(), text::SM),
            false => div().text_color(pal.muted_fg).child(l.what.clone()),
        };
        let count = |(kind, n): &(Kind, usize)| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(5.))
                .child(glyph(kind.icon(), theme::glyph::MD, pal.muted_fg))
                .child(small(kind.count(*n), &pal))
        };
        let time = l.time(now_ms());
        let asks = l.mark == Mark::NeedsYou;
        div()
            .id("working")
            .debug_selector(|| "working".into())
            .on_mouse_down(MouseButton::Left, keep_focus)
            .flex()
            .items_center()
            .gap(px(8.))
            .w_full()
            .h(px(crate::active::ROW_H))
            .px_3()
            .cursor_pointer()
            .hover(|s| s.bg(pal.card))
            .on_click(cx.listener(move |app, _, window, cx| match asks {
                true => app.show_request(cx),
                false if has => app.toggle_lines(cx),
                false => app.set_panel_tab(PanelTab::Side, window, cx),
            }))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .justify_center()
                    .w(px(theme::glyph::MD))
                    .child(mark),
            )
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .child(l.lead.clone()),
            )
            .child(what.flex_1().min_w_0().truncate())
            .children(self.allowed_now(&self.open_chat(), &pal))
            .children(l.below.iter().map(count))
            .children((!time.is_empty()).then(|| small(time, &pal)))
            .when(has, |d| {
                let chevron = if open { "chevron-down" } else { "chevron-up" };
                let fold = div()
                    .id("working-fold")
                    .debug_selector(|| "working-fold".into())
                    .flex_none()
                    .child(glyph(chevron, theme::glyph::MD, pal.muted_fg))
                    .on_click(cx.listener(|app, _, _, cx| {
                        cx.stop_propagation();
                        app.toggle_lines(cx)
                    }));
                let panel = Button::new("working-panel")
                    .icon(icon(PanelTab::Side.glyph()))
                    .ghost()
                    .xsmall()
                    .tooltip("Show in the chat's panel")
                    .on_click(cx.listener(|app, _, window, cx| {
                        cx.stop_propagation();
                        app.set_panel_tab(PanelTab::Side, window, cx)
                    }));
                let panel = div()
                    .debug_selector(|| "working-panel".into())
                    .flex_none()
                    .child(panel);
                d.child(fold).child(panel)
            })
            .into_any_element()
    }

    /// Bring what the open chat asks into view.
    fn show_request(&mut self, cx: &mut Context<Self>) {
        let asks = |r: &crate::timeline::TlRow| match r.row {
            Row::Item(a) => matches!(self.tl.items.get(a.ix),
                Some(Item::Approval(a)) if a.resolved.is_none()),
            _ => false,
        };
        if let Some(item_ix) = self.tl_rows.iter().position(asks) {
            self.tl_list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
            cx.notify();
        }
    }

    /// A click on a row: a sub-thread's chat beside this one, a command's terminal, or a
    /// helper's steps. Where those are not known, the row unfolds what it was asked and said.
    fn open_worker(&mut self, of: &Of, window: &mut Window, cx: &mut Context<Self>) {
        match of {
            Of::Thread(id) => self.open_sub(id, window, cx),
            Of::Command(run) => self.show_terminal(*run, cx),
            Of::Helper(call) => {
                let top = self.selected.clone();
                let top = top.filter(|id| self.helpers.opens(id, call));
                let its = |i: &&mut Item| matches!(i, Item::Tool(t) if t.call_id == *call);
                if let Some(Item::Tool(t)) = self.tl.items.iter_mut().find(its) {
                    // Unfolded before its steps were known, it folds as they open.
                    t.expanded = top.is_none() && !t.expanded;
                }
                if let Some(top) = top {
                    return self.open_helper(top, call.clone(), window, cx);
                }
                cx.notify();
            }
        }
    }

    /// A click on one of a list of all that works below, which may be in another chat.
    fn open_listed(
        &mut self,
        of: Of,
        under: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let own = self.selected.as_ref() == Some(&under);
        self.show_in_main(window, cx, move |app, window, cx| match &of {
            Of::Thread(id) => app.open_sub(id, window, cx),
            Of::Helper(call)
                if app.helpers.opens(&under, call) && app.chat_of(&under).is_some() =>
            {
                app.open_helper(under, call.clone(), window, cx)
            }
            // It is in the chat of its own thread.
            _ if !own => app.select(under, window, cx),
            Of::Helper(call) => app.show_helper(call, cx),
            of => app.open_worker(of, window, cx),
        })
    }

    /// A helper or a command: one row of a block in the chat.
    pub(crate) fn render_worker(&self, row: u64, edge: Edge, cx: &mut Context<Self>) -> AnyElement {
        let Some(w) = self.worker(row) else {
            return div().into_any_element();
        };
        let step = match &w.of {
            Of::Helper(call) => self.tl.items.iter().find_map(|i| match i {
                Item::Tool(t) if t.call_id == *call && t.expanded => Some(t),
                _ => None,
            }),
            _ => None,
        };
        let step = step.map(|t| self.step_body(t, &self.thread_root(), &palette(cx)));
        let of = w.of.clone();
        let open = cx.listener(move |app, _, window, cx| app.open_worker(&of, window, cx));
        self.worker_row(row, w, edge, step, open, cx)
    }

    /// The helpers of a panel's chat: the key of each row, the step that began it, and its place.
    fn pane_helpers(tl: &TimelineState) -> impl Iterator<Item = (u64, &ToolItem, usize)> {
        tl.items.iter().enumerate().filter_map(|(ix, i)| match i {
            Item::Tool(t) => Some((helper_key(t)?, t, ix)),
            _ => None,
        })
    }

    fn pane_helper(&self, chat: &Chat, t: &ToolItem, ix: usize) -> Option<Worker> {
        let thread = chat.thread?;
        let latest = ix >= chat.tl.turn_start(chat.tl.items.len());
        let open = thread.status != ThreadStatus::Idle && latest;
        let now = self.helpers.now(&thread.id, &t.call_id);
        Some(crate::helpers::worker(&thread.id, t, now, open))
    }

    /// A helper of this panel's chat is at work, maybe after its turn.
    pub(crate) fn pane_helps(&self, chat: &Chat) -> bool {
        let mut all = Self::pane_helpers(chat.tl);
        all.any(|(_, t, ix)| {
            let w = self.pane_helper(chat, t, ix);
            w.is_some_and(|w| w.state == State::Working)
        })
    }

    /// The rows of a panel's chat of which [`Self::worker_folds`] holds.
    pub(crate) fn pane_folds(&self, chat: &Chat) -> HashSet<u64> {
        let all = Self::pane_helpers(chat.tl).filter(|(_, t, ix)| {
            let w = self.pane_helper(chat, t, *ix);
            w.is_some_and(|w| matches!(w.state, State::Done | State::Stopped))
        });
        all.map(|(key, ..)| key).collect()
    }

    /// [`Self::render_worker`] in a panel, where only helpers have such a row.
    pub(crate) fn render_pane_worker(
        &self,
        chat: &Chat,
        row: u64,
        edge: Edge,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let its = Self::pane_helpers(chat.tl).find(|(key, ..)| *key == row);
        let found = its.and_then(|(_, t, ix)| Some((self.pane_helper(chat, t, ix)?, t)));
        let Some((w, t)) = found else {
            return div().into_any_element();
        };
        let step = (t.expanded).then(|| self.step_body(t, &chat.root, &palette(cx)));
        let (pane, call) = (chat.of.cloned(), t.call_id.clone());
        let thread = chat.thread.map(|t| t.id.clone());
        let open = cx.listener(move |app, _, window, cx| {
            let knows = |id: &ThreadId| app.helpers.opens(id, &call);
            let opens = thread.clone().filter(knows);
            let its = |i: &&mut Item| matches!(i, Item::Tool(t) if t.call_id == call);
            let tl = app.chat_mut(pane.as_ref());
            if let Some(Item::Tool(t)) = tl.and_then(|tl| tl.items.iter_mut().find(its)) {
                t.expanded = opens.is_none() && !t.expanded;
            }
            match opens {
                Some(thread) => app.open_helper(thread, call.clone(), window, cx),
                None => cx.notify(),
            }
        });
        self.worker_row(row, &w, edge, step, open, cx)
    }

    fn worker_row(
        &self,
        row: u64,
        w: &Worker,
        edge: Edge,
        step: Option<Div>,
        open: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        cx: &App,
    ) -> AnyElement {
        let pal = palette(cx);
        let time = w.time(now_ms());
        let head = div()
            .id(("worker", row as usize))
            .debug_selector(|| format!("worker-{}", w.title))
            .flex()
            .items_center()
            .gap(px(10.))
            .h(px(36.))
            .px_3()
            .cursor_pointer()
            .hover(|s| s.bg(pal.card))
            .on_click(open)
            .child(kind_icon(w, &pal))
            .child(title(w, None).max_w(relative(0.5)))
            .child(about(w, &w.line, &pal).flex_1())
            .children((!time.is_empty()).then(|| small(time, &pal)))
            .child(state_mark(w.state, false, &pal));
        div()
            .relative()
            .flex()
            .flex_col()
            .overflow_hidden()
            .border_color(pal.border)
            .border_l_1()
            .border_r_1()
            .when(edge.first, |d| d.border_t_1().rounded_t(px(10.)))
            .when(edge.last, |d| d.border_b_1().rounded_b(px(10.)))
            .when(!edge.first, |d| {
                let line = div().absolute().top_0().right_0().left(px(36.)).h(px(1.));
                d.child(line.bg(pal.border))
            })
            .child(head)
            .children(step.map(|body| div().pl(px(16.)).pr_3().child(body)))
            .into_any_element()
    }

    /// Where sub-threads were started: one line that opens the tool. Once all are done it unfolds
    /// to what came of each.
    pub(crate) fn render_subs(&self, key: u64, open: bool, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let Some(kids) = self.kids.batches.get(&key).filter(|kids| !kids.is_empty()) else {
            return div().into_any_element();
        };
        let (nav, n) = (self.nav(), kids.len());
        // Those of a project's only main thread have their place in the navigation.
        let listed = kids.iter().any(|id| nav.is_main(id));
        let over = self.batch_over(kids);
        let word = if listed { "thread" } else { "sub-thread" };
        let s = if n == 1 { "" } else { "s" };
        let said = match over {
            true => format!("{n} {word}{s}"),
            false => format!("Started {n} {word}{s}"),
        };
        let count = |is: &[State]| {
            let all = kids.iter().filter_map(|id| self.work_of(id));
            all.filter(|w| is.contains(&w.state)).count()
        };
        let (asks, works) = (
            count(&[State::NeedsYou, State::Below]),
            count(&[State::Working]),
        );
        let asks = (asks > 0).then(|| {
            let verb = if asks == 1 { "needs" } else { "need" };
            small(format!("{asks} {verb} you"), &pal).text_color(pal.warning_fg)
        });
        let works = (works > 0).then(|| small(format!("{works} working"), &pal));
        let failed = count(&[State::Failed]);
        let failed =
            (failed > 0).then(|| small(format!("{failed} failed"), &pal).text_color(pal.error_fg));
        let unfolds = over || listed;
        let chevron = match unfolds && open {
            true => "chevron-down",
            false => "chevron-right",
        };
        // The one that asks before one that works.
        let first = (kids.iter())
            .filter_map(|id| Some((id, self.work_of(id)?.state)))
            .filter(|(_, state)| !state.over())
            .min_by_key(|(_, state)| !matches!(state, State::NeedsYou | State::Below))
            .map(|(id, _)| id)
            .or(kids.first())
            .cloned();
        let head = div()
            .id(("subs", key as usize))
            .debug_selector(|| "subs".into())
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(30.))
            .px(px(6.))
            .mx(px(-6.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|s| s.bg(pal.card))
            .text_size(px(text::MD))
            .on_click(cx.listener(move |app, _, window, cx| match &first {
                Some(id) if !unfolds => app.open_sub(id, window, cx),
                _ => {
                    app.tl.group_open.insert(key, !open);
                    cx.notify();
                }
            }))
            .child(glyph(
                Kind::SubThread.icon(),
                theme::glyph::MD,
                pal.muted_fg,
            ))
            .child(said)
            .child(div().flex_1())
            .children(asks)
            .children(failed)
            .children(works)
            .child(glyph(chevron, theme::glyph::MD, pal.muted_fg));
        let lines = kids.iter().take(SUBS).filter(|_| open && unfolds);
        let lines: Vec<AnyElement> = lines.filter_map(|id| self.render_sub(id, cx)).collect();
        let more = n.saturating_sub(SUBS);
        let rest = kids.get(SUBS).filter(|_| open && unfolds).cloned();
        let rest = rest.map(|id| {
            let button = Button::new(("subs-more", key as usize))
                .label(format!("{more} more"))
                .link()
                .small()
                .on_click(cx.listener(move |app, _, window, cx| app.open_sub(&id, window, cx)));
            div().flex().pl(px(22.)).child(button)
        });
        div()
            .flex()
            .flex_col()
            .child(head)
            .children(lines)
            .children(rest)
            .into_any_element()
    }

    /// What came of one of them: a sentence, and its document.
    fn render_sub(&self, id: &ThreadId, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pal = palette(cx);
        let w = self.work_of(id)?;
        let t = self.threads.iter().find(|t| t.id == *id)?;
        let key = hash(&id.0);
        let line = match w.state {
            State::Done | State::Ended => self.result_of(t).unwrap_or_else(|| w.line.clone()),
            _ => w.line.clone(),
        };
        let news = self.news(w);
        let time = w.worked(now_ms());
        let document = self
            .result_document(t)
            .and_then(|place| self.document_link(key, t, place, cx));
        let (go, failed) = (id.clone(), w.state == State::Failed);
        let whole = line.clone();
        Some(
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .id(("sub", key as usize))
                        .debug_selector(|| format!("sub-{}", t.title))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .h(px(28.))
                        .px(px(6.))
                        .ml(px(16.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(pal.card))
                        .text_size(px(text::MD))
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.tell_read(&go);
                            app.open_sub(&go, window, cx)
                        }))
                        .child(state_mark(w.state, news == Some(false), &pal))
                        .child(
                            div()
                                .flex_none()
                                .max_w(relative(0.4))
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(t.title.clone()),
                        )
                        .children((!time.is_empty()).then(|| small(time, &pal)))
                        .child(
                            div()
                                .id(("sub-said", key as usize))
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(if failed { pal.error_fg } else { pal.muted_fg })
                                .tooltip(crate::panel::tip(bunshn_client::words::visible(&whole)))
                                .child(bunshn_client::words::visible(&line)),
                        )
                        .children(document),
                )
                .children(self.answered_line(t).map(|said| {
                    let said = bunshn_client::words::visible(&said);
                    div()
                        .id(("sub-answered", key as usize))
                        .debug_selector(|| format!("sub-answered-{}", t.title))
                        .ml(px(44.))
                        .mr(px(6.))
                        .pb(px(4.))
                        .truncate()
                        .text_size(px(text::SM))
                        .text_color(pal.muted_fg)
                        .tooltip(crate::panel::tip(said.clone()))
                        .child(said)
                }))
                .children(self.render_pull_line(t, key, cx))
                .into_any_element(),
        )
    }

    /// The first line of a block whose older rows are folded; a click shows them.
    pub(crate) fn render_older(
        &self,
        of: Option<&Key>,
        row: u64,
        n: usize,
        open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (pal, of) = (palette(cx), of.cloned());
        let chevron = if open {
            "chevron-down"
        } else {
            "chevron-right"
        };
        div()
            .id(("older", row as usize))
            .flex()
            .items_center()
            .gap(px(10.))
            .h(px(36.))
            .px_3()
            .rounded_t(px(10.))
            .border_1()
            .border_b_0()
            .border_color(pal.border)
            .text_size(px(text::SM))
            .text_color(pal.muted_fg)
            .cursor_pointer()
            .hover(|s| s.bg(pal.card))
            .on_click(cx.listener(move |app, _, _, cx| {
                if let Some(tl) = app.chat_mut(of.as_ref())
                    && !tl.older_open.remove(&row)
                {
                    tl.older_open.insert(row);
                }
                cx.notify();
            }))
            .child(glyph(chevron, theme::glyph::MD, pal.muted_fg))
            .child(match open {
                true => format!("{n} finished"),
                false => format!("{n} more finished"),
            })
            .into_any_element()
    }

    /// A fork or a side chat: one plain line, as neither is work of this chat.
    pub(crate) fn render_beside(&self, row: u64, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let t = self.kid_threads().into_iter();
        let mut t = t.filter(|t| hash(&t.id.0) == row);
        let Some((t, (glyph_name, word))) = t.next().and_then(|t| Some((t, beside(t)?))) else {
            return div().into_any_element();
        };
        let word = match crate::flow::is_side(t) {
            true => crate::flow::side_label(t),
            false => word,
        };
        let id = t.id.clone();
        let mark = match t.status {
            ThreadStatus::Working => Some(spinner(&pal, theme::glyph::MD)),
            ThreadStatus::NeedsYou => Some(dot(pal.warning_fg)),
            ThreadStatus::Idle => None,
        };
        let line = div()
            .id(("beside", row as usize))
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(24.))
            .min_w_0()
            .cursor_pointer()
            .hover(|s| s.opacity(0.8))
            .text_size(px(text::SM))
            .text_color(pal.muted_fg)
            .on_click(cx.listener(move |app, _, window, cx| app.open_sub(&id, window, cx)))
            .child(glyph(glyph_name, theme::glyph::MD, pal.muted_fg))
            .child(div().flex_none().child(format!("{word} \u{b7}")))
            .child(div().min_w_0().truncate().child(t.title.clone()))
            .children(mark);
        div().flex().child(line).into_any_element()
    }

    /// The Work list, for the chat's panel, from an older server: in one line, and its rows.
    pub(crate) fn render_work(&self, cx: &mut Context<Self>) -> Option<(String, AnyElement)> {
        if self.work.rows.is_empty() {
            return None;
        }
        let pal = palette(cx);
        let (going, over) = self.work.rows.split_at(self.work.going);
        let most = match &self.work_more {
            Some((chat, n)) if self.selected.as_ref() == Some(chat) => *n,
            _ => FINISHED,
        };
        let left = over.len().saturating_sub(most);
        let line = (!going.is_empty() && !over.is_empty()).then(|| {
            let line = div().h(px(1.)).my(px(6.)).bg(pal.border);
            line.into_any_element()
        });
        let mut rows: Vec<AnyElement> = Vec::new();
        rows.extend(going.iter().map(|(d, w)| self.work_row(*d, w, &pal, cx)));
        rows.extend(line);
        let shown = over.iter().take(most);
        rows.extend(shown.map(|(d, w)| self.work_row(*d, w, &pal, cx)));
        let left = (left > 0).then(|| {
            Button::new("work-more")
                .label(format!("{left} more finished"))
                .link()
                .small()
                .on_click(cx.listener(move |app, _, _, cx| {
                    let chat = app.selected.clone();
                    app.work_more = chat.map(|id| (id, most + MORE));
                    cx.notify();
                }))
        });
        let left = left.map(|b| div().flex().child(b));
        let list = div().flex().flex_col().children(rows).children(left);
        Some((self.work.headline(), list.into_any_element()))
    }

    fn work_row(
        &self,
        depth: usize,
        w: &Worker,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let own = self.selected.as_ref() == Some(&w.under);
        let (of, under) = (w.of.clone(), w.under.clone());
        let news = self.news(w);
        let run = match w.of {
            Of::Command(id) if own && w.state == State::Working => self.run_here(id),
            _ => None,
        };
        let stop = run.map(|r| self.stop_run_button(r, cx).tooltip("Stop"));
        let time = w.time(now_ms());
        let rails = (0..depth).map(|_| {
            let rail = div().flex_none().w(px(20.)).pl(px(6.));
            rail.child(div().w(px(1.)).h_full().bg(pal.border))
        });
        div()
            .flex()
            .children(rails)
            .child(
                div()
                    .id(("work", key(&w.of) as usize))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .mx(px(-6.))
                    .px(px(6.))
                    .py(px(4.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .hover(|s| s.bg(pal.accent))
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.open_listed(of.clone(), under.clone(), window, cx)
                    }))
                    .child(div().pt(px(2.)).child(kind_icon(w, pal)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .text_size(px(text::MD))
                            .child(title(w, news))
                            .child(about(w, &w.line, pal).text_size(px(text::XS))),
                    )
                    .children(stop)
                    .children((!time.is_empty()).then(|| small(time, pal)))
                    .child(
                        div()
                            .pt(px(2.))
                            .child(state_mark(w.state, news == Some(false), pal)),
                    ),
            )
            .into_any_element()
    }

    /// Open a helper's row in the chat.
    fn show_helper(&mut self, call: &str, cx: &mut Context<Self>) {
        let row = key(&Of::Helper(call.to_owned()));
        let at = |r: &crate::timeline::TlRow| matches!(r.row, Row::Worker(k, _) if k == row);
        if let Some(item_ix) = self.tl_rows.iter().position(at) {
            self.tl_list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
        }
        let its = |i: &&mut Item| matches!(i, Item::Tool(t) if t.call_id == call);
        if let Some(Item::Tool(t)) = self.tl.items.iter_mut().find(its) {
            t.expanded = true;
        }
        cx.notify();
    }

    /// The row of a command is on screen.
    pub(crate) fn sees_run(&self, run: u64) -> bool {
        let row = key(&Of::Command(run));
        let at = |r: &crate::timeline::TlRow| matches!(r.row, Row::Worker(k, _) if k == row);
        let at = self.tl_rows.iter().position(at);
        at.is_some_and(|ix| self.tl_list.bounds_for_item(ix).is_some())
    }
}

/// The helpers in what is loaded of a thread's chat.
fn helpers<'a>(
    t: &'a Thread,
    tl: &'a TimelineState,
    known: &'a Known,
) -> impl Iterator<Item = Worker> + 'a {
    let latest = tl.turn_start(tl.items.len());
    let all = tl.items.iter().enumerate();
    all.filter_map(move |(ix, i)| match i {
        // One that waits for approval has not begun.
        Item::Tool(c) if is_helper(&c.name) && !tl.asked(ix) => {
            let open = t.status != ThreadStatus::Idle && ix >= latest;
            let now = known.now(&t.id, &c.call_id);
            Some(crate::helpers::worker(&t.id, c, now, open))
        }
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use bunshn_client::workers::State;
    use bunshn_protocol::{
        Event, Role, Run, Thread, ThreadId, ThreadOrigin, ThreadStatus, TurnId, TurnInfo,
    };
    use gpui_kit::{Focusable as _, Modifiers, TestAppContext, VisualTestContext};

    use crate::BunshnApp;
    use crate::drawn::{app, project, working};
    use crate::settings::PanelTab;
    use crate::timeline::{Row, TimelineState, TlRow};

    #[gpui_kit::test]
    fn all_that_works_below_shows_in_the_chat_and_on_the_line(cx: &mut TestAppContext) {
        let (app, cx) = app(cx);
        let top = ThreadId("t1".into());
        let step = |call: &str, name: &str, input: &str| Event::ToolCallStarted {
            thread_id: ThreadId("t1".into()),
            call_id: call.into(),
            name: name.into(),
            input_summary: String::new(),
            input_json: input.into(),
        };
        let done = |call: &str, output: &str| Event::ToolCallFinished {
            thread_id: ThreadId("t1".into()),
            call_id: call.into(),
            ok: true,
            output_excerpt: output.into(),
        };
        app.update(cx, |app, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, project("p", "t1"));
            let kid = |n: i64, up: &str, status, origin| Thread {
                parent_id: Some(ThreadId(up.into())),
                origin: Some(origin),
                status,
                ..working(n)
            };
            app.threads = vec![
                working(1),
                kid(2, "t1", ThreadStatus::Idle, ThreadOrigin::Agent),
                kid(3, "t2", ThreadStatus::Working, ThreadOrigin::Agent),
                kid(4, "t1", ThreadStatus::Working, ThreadOrigin::Fork),
            ]
            .into();
            app.selected = Some(top.clone());
            app.tl.apply(Event::MessageAppended {
                thread_id: top.clone(),
                role: Role::User,
                text: "go".into(),
                message_id: None,
            });
            let look = r#"{"description":"Find the largest files"}"#;
            app.tl.apply(step("h", "Agent", look));
            let dev = r#"{"command":"npm run dev"}"#;
            app.tl.apply(step("r", "mcp__bunshn__run_command", dev));
            app.tl.apply(done("r", "Command 7 runs"));
            let run = Run {
                id: 7,
                command: "npm run dev".into(),
                started_at: 1,
                ended_at: None,
                code: None,
                last_line: "ready".into(),
                action: None,
                setup: false,
            };
            // One of a sub-thread shows in its own chat only.
            app.runs.insert(ThreadId("t2".into()), vec![run.clone()]);
            app.runs.insert(top.clone(), vec![run]);
            cx.notify();
        });
        cx.run_until_parked();
        let line = |app: &BunshnApp| app.working_line().map(|l| l.words());
        app.update(cx, |app, _| {
            let titles: Vec<_> = (app.work.rows.iter())
                .map(|(depth, w)| (*depth, w.title.clone(), w.state))
                .collect();
            let at = |title: &str| titles.iter().position(|(_, t, _)| t == title);
            // Its own turn is over, but one under it works. The fork is no work of this chat.
            let two = at("Thread 2").expect("the sub-thread");
            assert_eq!(titles[two], (0, "Thread 2".into(), State::Working));
            assert_eq!(titles[two + 1], (1, "Thread 3".into(), State::Working));
            assert_eq!((titles.len(), at("Thread 4")), (4, None));
            assert_eq!(app.work.headline(), "4 at work");
            let rows = app.tl_rows.iter();
            let rows: Vec<_> = rows.map(|r: &TlRow| r.row).collect();
            let worker = |w: &Row| matches!(w, Row::Worker(..));
            assert_eq!(rows.iter().filter(|r| worker(r)).count(), 2);
            let subs = |r: &&Row| matches!(r, Row::Subs(_, false));
            assert_eq!(rows.iter().filter(subs).count(), 1);
            assert_eq!(
                rows.iter().filter(|r| matches!(r, Row::Beside(_))).count(),
                1
            );
            assert!(!rows.iter().any(|r| matches!(r, Row::Line(..))));
            let waits = "Waiting for Find the largest files";
            assert_eq!(line(app).as_deref(), Some(waits));
        });
        assert!(cx.debug_bounds("working").is_some());
        // The agent does something itself, then its turn ends while its sub-threads go on.
        app.update(cx, |app, cx| {
            app.tl
                .apply(step("b", "Bash", r#"{"command":"cargo test"}"#));
            assert_eq!(line(app).as_deref(), Some("Running cargo test"));
            app.tl.apply(done("b", ""));
            app.tl.apply(done("h", "4 files"));
            app.threads[0].status = ThreadStatus::Idle;
            cx.notify();
        });
        cx.run_until_parked();
        app.update(cx, |app, cx| {
            assert_eq!(line(app).as_deref(), Some("2 sub-threads at work"));
            // A server alone does not keep the line.
            app.threads.truncate(1);
            cx.notify();
        });
        cx.run_until_parked();
        app.update(cx, |app, _| {
            assert_eq!(line(app), None);
            assert_eq!(app.work.headline(), "1 at work");
        });
    }

    #[gpui_kit::test]
    fn the_working_line_opens_in_place(cx: &mut TestAppContext) {
        let (app, cx) = app(cx);
        let kid = |n: i64, status| Thread {
            parent_id: Some(ThreadId("t1".into())),
            origin: Some(ThreadOrigin::Agent),
            status,
            ..working(n)
        };
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, project("p", "t1"));
            app.threads = vec![working(1), working(20)].into();
            // None of their chats is loaded.
            app.threads
                .extend((2..11).map(|n| kid(n, ThreadStatus::Working)));
            app.selected = Some(ThreadId("t1".into()));
            app.input.update(cx, |i, cx| i.focus(window, cx));
            cx.notify();
        });
        cx.run_until_parked();
        let click = |cx: &mut VisualTestContext, name: &'static str| {
            let at = cx.debug_bounds(name).expect(name).center();
            cx.simulate_click(at, Modifiers::default());
            cx.run_until_parked();
        };
        let height = |cx: &mut VisualTestContext| {
            let lines = cx.debug_bounds("working-lines");
            lines.map(|b| b.size.height.as_f32())
        };
        assert_eq!(height(cx), None);
        let row = cx.debug_bounds("working").unwrap();
        app.update(cx, |app, _| app.settings.places.show_dock(false));
        click(cx, "working");
        let six = height(cx).unwrap();
        assert!(six <= 6. * super::LINE_H, "{six}");
        assert!(cx.debug_bounds("line-Thread 2").is_some());
        assert_eq!(cx.debug_bounds("working").unwrap(), row, "it stays put");
        app.update_in(cx, |app, window, cx| {
            assert!(!app.in_sight(PanelTab::Side));
            assert!(app.input.read(cx).focus_handle(cx).is_focused(window));
            // All but one end: the room of the others goes.
            app.threads.truncate(3);
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(height(cx), Some(super::LINE_H));
        // Another chat has its own; back in this one it is still open.
        for (chat, open) in [("t20", false), ("t1", true)] {
            app.update(cx, |app, cx| {
                app.selected = Some(ThreadId(chat.into()));
                cx.notify();
            });
            cx.run_until_parked();
            assert_eq!(height(cx).is_some(), open, "{chat}");
        }
        click(cx, "working");
        assert_eq!(height(cx), None);
        click(cx, "working-fold");
        assert!(height(cx).is_some());
        click(cx, "working-panel");
        assert!(height(cx).is_some(), "the row stays as it is");
        app.update(cx, |app, _| {
            assert!(app.in_sight(PanelTab::Side));
        });
        click(cx, "line-Thread 2");
        app.update(cx, |app, cx| {
            assert_eq!(app.selected, Some(ThreadId("t1".into())));
            assert!(app.kid_beside(&ThreadId("t2".into()), cx));
        });
    }

    /// The chat "t1" with sub-threads 2 to `last` at work, its line open.
    fn opened(
        cx: &mut TestAppContext,
        last: i64,
    ) -> (gpui_kit::Entity<BunshnApp>, &mut VisualTestContext) {
        let (app, cx) = app(cx);
        app.update(cx, |app, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, project("p", "t1"));
            app.threads = vec![working(1), working(20)].into();
            app.threads.extend((2..=last).map(|n| Thread {
                parent_id: Some(ThreadId("t1".into())),
                origin: Some(ThreadOrigin::Agent),
                created_at: n,
                ..working(n)
            }));
            app.selected = Some(ThreadId("t1".into()));
            app.toggle_lines(cx);
        });
        cx.run_until_parked();
        (app, cx)
    }

    /// These threads work or are over from now on.
    fn stand(
        app: &gpui_kit::Entity<BunshnApp>,
        cx: &mut VisualTestContext,
        status: ThreadStatus,
        which: std::ops::RangeInclusive<i64>,
    ) {
        app.update(cx, |app, cx| {
            let ids: Vec<_> = which.map(|n| ThreadId(format!("t{n}"))).collect();
            let its = app.threads.iter_mut().filter(|t| ids.contains(&t.id));
            its.for_each(|t| t.status = status);
            cx.notify();
        });
        cx.run_until_parked();
    }

    fn height(cx: &mut VisualTestContext) -> Option<f32> {
        let lines = cx.debug_bounds("working-lines");
        lines.map(|b| b.size.height.as_f32())
    }

    #[gpui_kit::test]
    fn the_room_of_workers_that_are_over_goes_with_the_last(cx: &mut TestAppContext) {
        use ThreadStatus::{Idle, Working};
        let (app, cx) = opened(cx, 7);
        let one = Some(super::LINE_H);
        assert!(height(cx) > one);
        // The chat works on without them, or is idle itself: then it has no working line at all.
        for own in [Working, Idle] {
            stand(&app, cx, Working, 2..=7);
            stand(&app, cx, own, 1..=1);
            assert!(height(cx) > one, "{own:?}");
            stand(&app, cx, Idle, 2..=7);
            assert_eq!(cx.debug_bounds("working").is_some(), own == Working);
            stand(&app, cx, Working, 2..=2);
            assert_eq!(height(cx), one, "{own:?}");
        }
        // They end while the user is in another chat.
        stand(&app, cx, Working, 1..=7);
        let look = |cx: &mut VisualTestContext, chat: &str| {
            app.update(cx, |app, cx| {
                app.selected = Some(ThreadId(chat.into()));
                cx.notify();
            });
            cx.run_until_parked();
        };
        look(cx, "t20");
        stand(&app, cx, Idle, 3..=7);
        look(cx, "t1");
        assert_eq!(height(cx), one);
    }

    #[gpui_kit::test]
    fn the_open_line_is_as_tall_as_its_lines(cx: &mut TestAppContext) {
        use ThreadStatus::{Idle, Working};
        let (app, cx) = opened(cx, 4);
        let lines = |n: f32| Some(n * super::LINE_H);
        assert_eq!(height(cx), lines(3.));
        stand(&app, cx, Idle, 2..=3);
        assert_eq!(height(cx), lines(1.));
        // The box ends where the working line begins.
        let under = |cx: &mut VisualTestContext| {
            let (lines, line) = (cx.debug_bounds("working-lines"), cx.debug_bounds("working"));
            line.unwrap().top() - lines.unwrap().bottom()
        };
        assert_eq!(under(cx), gpui_kit::px(0.));
        stand(&app, cx, Working, 2..=2);
        assert_eq!(height(cx), lines(2.));
        stand(&app, cx, Idle, 2..=4);
        assert_eq!(height(cx), None);
        // Closed, it has no box, whatever comes and goes.
        app.update(cx, |app, cx| app.toggle_lines(cx));
        stand(&app, cx, Working, 2..=4);
        assert_eq!(height(cx), None);
    }

    #[gpui_kit::test]
    fn no_line_moves_under_the_pointer(cx: &mut TestAppContext) {
        use ThreadStatus::{Idle, Working};
        let (app, cx) = opened(cx, 5);
        stand(&app, cx, Idle, 5..=5);
        let three = cx.debug_bounds("line-Thread 3").unwrap();
        let away = cx.debug_bounds("working").unwrap().center();
        cx.simulate_mouse_move(three.center(), None, Modifiers::default());
        cx.run_until_parked();
        // One above it ends, and another begins.
        stand(&app, cx, Idle, 2..=2);
        stand(&app, cx, Working, 5..=5);
        assert_eq!(cx.debug_bounds("line-Thread 3"), Some(three));
        // Even when nothing works any more, a click there opens what it says.
        stand(&app, cx, Idle, 2..=5);
        assert_eq!(cx.debug_bounds("line-Thread 3"), Some(three));
        stand(&app, cx, Working, 3..=5);
        cx.simulate_mouse_move(away, None, Modifiers::default());
        cx.run_until_parked();
        let titles = |app: &BunshnApp| -> Vec<String> {
            app.work.lines().map(|(_, w)| w.title.clone()).collect()
        };
        app.update(cx, |app, _| {
            assert_eq!(titles(app), ["Thread 3", "Thread 4", "Thread 5"]);
        });
        let [three, four] = ["line-Thread 3", "line-Thread 4"].map(|l| cx.debug_bounds(l).unwrap());
        assert!(three.origin.y < four.origin.y);
        assert_eq!(cx.debug_bounds("line-Thread 2"), None);
    }

    #[gpui_kit::test]
    fn how_a_sub_thread_ended_is_not_guessed(cx: &mut TestAppContext) {
        let (app, cx) = app(cx);
        app.update(cx, |app, _| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, project("p", "t1"));
            let kid = |n: i64, up: &str| Thread {
                parent_id: Some(ThreadId(up.into())),
                origin: Some(ThreadOrigin::Agent),
                status: ThreadStatus::Idle,
                ..working(n)
            };
            app.threads = vec![working(1), kid(2, "t1"), kid(3, "t2")].into();
            app.selected = Some(ThreadId("t1".into()));
            let two = ThreadId("t2".into());
            app.kids.tl.insert(two.clone(), TimelineState::default());
            let states = |app: &BunshnApp| -> Vec<State> {
                app.work_below().rows.iter().map(|(_, w)| w.state).collect()
            };
            // The page of one is here without its turns; the other is never loaded.
            assert_eq!(states(app), [State::Ended, State::Ended]);
            app.work = app.work_below();
            let row = super::key(&bunshn_client::workers::Of::Thread(two.clone()));
            assert!(!app.worker_folds(row));
            let turn = TurnInfo {
                turn_id: TurnId("u".into()),
                thread_id: two.clone(),
                started_at: 1,
                finished_at: Some(2),
                ok: Some(true),
                has_checkpoint: false,
                reverted: false,
                files_changed: 0,
                additions: 0,
                deletions: 0,
                usage: None,
            };
            app.kids.turns.insert(two, vec![turn]);
            assert_eq!(states(app), [State::Done, State::Ended]);
        });
    }
}
