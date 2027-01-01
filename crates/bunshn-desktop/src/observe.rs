//! One thread in Observability: its events on the time line and its figures
//! (`Request::GetEvents`, `GetFigures`), which the server works out over the whole thread, and
//! the summary of one turn picked among all threads. The first level, all threads, is
//! `overview.rs`.

use std::collections::HashSet;

use bunshn_client::figures::{self, Block, Part, clock, event_words, result_word, took, tool_name};
use bunshn_client::words::shorten_cmd;
use bunshn_protocol::{
    EventAsk, EventDetail, EventFilter, EventKind, EventResult, Events, Figures, Request, Response,
    ThreadEvent, ThreadId, ThreadStatus, TurnFigures, TurnId,
};
use gpui_kit::component::{
    Selectable as _, Sizable as _, Size,
    button::{Button, ButtonGroup, ButtonVariants as _},
    switch::Switch,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::env::EnvId;
use crate::sidebar::icon;
use crate::theme::{Palette, palette, text};

/// Events asked for at first, and with each "Earlier events".
const PAGE: u32 = 100;
const FILTERS: [(EventFilter, &str); 7] = [
    (EventFilter::All, "All"),
    (EventFilter::Tools, "Tools"),
    (EventFilter::Model, "Model"),
    (EventFilter::Thinking, "Thinking"),
    (EventFilter::Questions, "Questions"),
    (EventFilter::SubThreads, "Sub-threads"),
    (EventFilter::Errors, "Errors"),
];
/// Narrower than this, a picked event takes the list's place.
const BESIDE: f32 = 760.;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Tab {
    #[default]
    Events,
    Figures,
}

/// A turn picked among all threads, for its summary.
pub(crate) struct Pick {
    pub thread: ThreadId,
    pub turn: TurnId,
    events: Option<Events>,
}

/// A row of the list of events.
#[derive(Clone, Copy, PartialEq)]
enum Row {
    /// "Earlier events".
    Earlier,
    /// An index into `Figures::turns`.
    Turn(usize),
    /// An index into `events`.
    Event(usize),
}

pub(crate) struct Observe {
    /// The thread shown; `None` is the first level, all threads.
    pub thread: Option<ThreadId>,
    pub tab: Tab,
    filter: EventFilter,
    slowest: bool,
    /// Only this turn's events.
    turn: Option<TurnId>,
    figures: Option<Figures>,
    /// In the order the server gives them: newest, or longest, first.
    events: Vec<ThreadEvent>,
    next: Option<bunshn_protocol::EventCursor>,
    total: u32,
    rows: Vec<Row>,
    list: ListState,
    /// The event whose input and output are on show, and them once they came.
    picked: Option<(ThreadEvent, Option<EventDetail>)>,
    pub pick: Option<Pick>,
    /// Grows when the thread or what is asked of it changes: older answers are dropped.
    asked: u64,
    /// A refetch is waiting, after a burst of events.
    queued: bool,
    failed: Option<String>,
    /// The environments whose server answers these requests.
    pub servers: HashSet<EnvId>,
}

impl Default for Observe {
    fn default() -> Self {
        Self {
            thread: None,
            tab: Tab::default(),
            filter: EventFilter::All,
            slowest: false,
            turn: None,
            figures: None,
            events: Vec::new(),
            next: None,
            total: 0,
            rows: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(600.)),
            picked: None,
            pick: None,
            asked: 0,
            queued: false,
            failed: None,
            servers: HashSet::new(),
        }
    }
}

/// The rows of the list, oldest at the top, each turn's events under its name. Longest first has
/// no turns between them.
fn rows_of(
    events: &[ThreadEvent],
    turns: &[TurnFigures],
    slowest: bool,
    earlier: bool,
) -> Vec<Row> {
    let mut rows = Vec::with_capacity(events.len() + turns.len() + 1);
    if slowest {
        rows.extend((0..events.len()).map(Row::Event));
        rows.extend(earlier.then_some(Row::Earlier));
        return rows;
    }
    rows.extend(earlier.then_some(Row::Earlier));
    let mut under = None;
    for (i, e) in events.iter().enumerate().rev() {
        // By the time, so that a sub-thread's events stand under this thread's turn.
        let turn = turns
            .partition_point(|t| t.started_at <= e.at)
            .checked_sub(1);
        if turn != under {
            rows.extend(turn.map(Row::Turn));
            under = turn;
        }
        rows.push(Row::Event(i));
    }
    rows
}

/// `newest` in front of what was loaded before it.
fn merged(newest: Vec<ThreadEvent>, old: Vec<ThreadEvent>) -> Vec<ThreadEvent> {
    let Some(last) = newest.last().map(|e| (e.at, e.id.clone())) else {
        return newest;
    };
    let older = old
        .into_iter()
        .filter(|e| (e.at, &e.id) < (last.0, &last.1));
    newest.into_iter().chain(older).collect()
}

/// It changes files, or runs a command that can.
pub(crate) fn writes(name: &str) -> bool {
    let n = name.to_lowercase();
    let words = [
        "bash", "shell", "command", "exec", "terminal", "edit", "write", "patch", "create",
        "delete",
    ];
    words.iter().any(|w| n.contains(w))
}

pub(crate) fn tile(pal: &Palette, label: &str, value: String, tone: Option<Hsla>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .p(px(10.))
        .rounded(px(8.))
        .bg(pal.card)
        .border_1()
        .border_color(pal.border)
        .child(
            div()
                .text_size(px(crate::theme::text::XL))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tone.unwrap_or(pal.foreground))
                .truncate()
                .child(value),
        )
        .child(
            div()
                .text_size(px(crate::theme::text::XS))
                .text_color(pal.muted_fg)
                .truncate()
                .child(label.to_owned()),
        )
}

fn tone(pal: &Palette, e: &ThreadEvent) -> Hsla {
    match (e.result, e.kind) {
        (EventResult::Failed, _) => pal.error,
        (_, EventKind::Tool) => pal.primary,
        (_, EventKind::Ask) => pal.warning_fg,
        (_, EventKind::Thought) => pal.info,
        (_, EventKind::Reply) => pal.muted_fg,
    }
}

fn part_tone(pal: &Palette, p: Part) -> Hsla {
    match p {
        Part::Tools => pal.primary,
        Part::Model => pal.muted_fg,
        Part::Waited => pal.warning_fg,
        Part::Thinking => pal.info,
    }
}

/// A fixed place for a bar: how far into `span` it begins and how long it is.
fn bar(pal: &Palette, from: i64, ms: u64, span: u64, colour: Hsla) -> Div {
    let span = span.max(1) as f32;
    let left = (from.max(0) as f32 / span).min(0.995);
    let width = (ms as f32 / span).min(1. - left);
    div().flex_1().min_w_0().h(px(12.)).relative().child(
        div()
            .absolute()
            .h_full()
            .left(relative(left))
            .w(relative(width))
            .min_w(px(3.))
            .rounded(px(3.))
            .bg(colour)
            .when(pal.background.l < 0.5, |d| d.opacity(0.9)),
    )
}

fn tiles(pal: &Palette, facts: Vec<figures::Fact>) -> Div {
    div()
        .flex()
        .flex_wrap()
        .gap(px(8.))
        .children(facts.into_iter().map(|f| {
            let tone = f.bad.then_some(pal.error_fg);
            tile(pal, &f.label, f.value, tone)
                .flex_basis(px(120.))
                .min_w(px(110.))
        }))
}

fn card(pal: &Palette, title: String) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(12.))
        .rounded(px(10.))
        .bg(pal.card)
        .border_1()
        .border_color(pal.border)
        .child(
            div()
                .text_size(px(text::MD))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
}

impl BunshnApp {
    /// Open Observability at this thread, and with `turn` at that turn alone.
    pub(crate) fn observe_thread(
        &mut self,
        id: ThreadId,
        turn: Option<TurnId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_in_main(window, cx, move |app, _, cx| {
            let o = &mut app.observe;
            if o.thread.as_ref() != Some(&id) || o.turn != turn {
                o.thread = Some(id);
                o.turn = turn;
                o.tab = Tab::Events;
                o.filter = EventFilter::All;
                o.slowest = false;
                app.observe_reset();
            }
            app.open_overview(cx);
        });
    }

    /// The selected thread's figures, which begin with its goal's rounds.
    pub(crate) fn observe_rounds(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        self.observe_thread(id, None, window, cx);
        self.observe.tab = Tab::Figures;
    }

    /// Back to all threads.
    pub(crate) fn observe_all(&mut self, cx: &mut Context<Self>) {
        self.observe.thread = None;
        self.observe_reset();
        cx.notify();
    }

    fn observe_reset(&mut self) {
        let o = &mut self.observe;
        o.figures = None;
        o.events.clear();
        o.next = None;
        o.total = 0;
        o.rows.clear();
        o.list.reset(0);
        o.picked = None;
        o.failed = None;
        o.asked += 1;
    }

    /// Whether the thread's server answers these requests.
    pub(crate) fn observe_able(&self, id: &ThreadId) -> bool {
        let req = Request::GetFigures {
            thread_id: id.clone(),
            subs: false,
            turn: None,
        };
        self.observe.servers.contains(&self.route(&req).cfg.id)
    }

    fn observe_ask(&self) -> EventAsk {
        EventAsk {
            subs: !self.settings.activity_alone,
            turn: self.observe.turn.clone(),
            filter: self.observe.filter,
            slowest: self.observe.slowest,
            after: None,
            limit: PAGE,
        }
    }

    /// The figures, and the newest events anew.
    pub(crate) fn observe_load(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.observe.thread.clone() else {
            return;
        };
        if !self.observe_able(&id) {
            return;
        }
        let asked = self.observe.asked;
        let mut ask = self.observe_ask();
        ask.limit = (self.observe.events.len() as u32).clamp(PAGE, bunshn_protocol::EVENT_PAGE);
        self.request(
            Request::GetFigures {
                thread_id: id.clone(),
                subs: ask.subs,
                turn: ask.turn.clone(),
            },
            cx,
            move |app, reply, cx| {
                if app.observe.asked != asked {
                    return;
                }
                match reply {
                    Some(Ok(Response::Figures(f))) => app.observe.figures = Some(*f),
                    Some(Err(e)) => app.observe.failed = Some(e),
                    _ => return,
                }
                app.observe_rows();
                cx.notify();
            },
        );
        self.request(
            Request::GetEvents { thread_id: id, ask },
            cx,
            move |app, reply, cx| {
                if app.observe.asked != asked {
                    return;
                }
                let Some(Ok(Response::Events(page))) = reply else {
                    return;
                };
                let o = &mut app.observe;
                o.total = page.total;
                let more = page.next.is_some();
                let old = std::mem::take(&mut o.events);
                // Loaded further back than one page: that stays, and so does where it goes on.
                // Not if one of the older ones can have changed since.
                let settled = old.iter().skip(page.events.len()).all(|e| {
                    !matches!(e.result, EventResult::Running | EventResult::Waiting)
                        && !e.id.starts_with("l:")
                });
                if !o.slowest && more && settled && old.len() > page.events.len() {
                    o.events = merged(page.events, old);
                } else {
                    o.events = page.events;
                    o.next = page.next;
                }
                app.observe_rows();
                app.observe_show_again(cx);
                cx.notify();
            },
        );
    }

    /// The open event changed: what it holds is asked for again.
    fn observe_show_again(&mut self, cx: &mut Context<Self>) {
        let Some((open, _)) = &self.observe.picked else {
            return;
        };
        let mut events = self.observe.events.iter();
        let now = events.find(|e| e.id == open.id && e.thread_id == open.thread_id);
        if let Some(e) = now.filter(|e| *e != open).cloned() {
            self.observe_show(e, cx);
        }
    }

    fn observe_earlier(&mut self, cx: &mut Context<Self>) {
        let (Some(id), Some(next)) = (self.observe.thread.clone(), self.observe.next.take()) else {
            return;
        };
        let asked = self.observe.asked;
        let ask = EventAsk {
            after: Some(next.clone()),
            ..self.observe_ask()
        };
        self.request(
            Request::GetEvents { thread_id: id, ask },
            cx,
            move |app, reply, cx| {
                if app.observe.asked != asked {
                    return;
                }
                match reply {
                    Some(Ok(Response::Events(page))) => {
                        app.observe.events.extend(page.events);
                        app.observe.next = page.next;
                        app.observe.total = page.total;
                    }
                    _ => app.observe.next = Some(next),
                }
                app.observe_rows();
                cx.notify();
            },
        );
    }

    /// Lay the rows out again, keeping the place in the list.
    fn observe_rows(&mut self) {
        let o = &mut self.observe;
        let turns = o.figures.as_ref().map_or(&[][..], |f| &f.turns);
        let rows = rows_of(&o.events, turns, o.slowest, o.next.is_some());
        let old = o.rows.len();
        // What is new stands at an end: at the bottom when newest last.
        if o.slowest || old == 0 {
            if rows != o.rows {
                o.list.reset(rows.len());
                // A short list stands at the top, a long one shows its newest.
                o.list.set_follow_mode(match o.slowest {
                    true => FollowMode::Normal,
                    false => FollowMode::Tail,
                });
            }
        } else if rows.len() != old {
            let top = o.list.logical_scroll_top();
            let at_end = o.list.is_following_tail();
            o.list.reset(rows.len());
            if !at_end && top.item_ix < old {
                let item_ix = (top.item_ix + rows.len()).saturating_sub(old);
                o.list.scroll_to(ListOffset {
                    item_ix,
                    offset_in_item: top.offset_in_item,
                });
            }
        }
        o.rows = rows;
    }

    /// Something happened in `thread`: fetch again, once, after a burst.
    pub(crate) fn observe_heard(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        let shown = self.observe.thread.as_ref();
        if self.view != crate::View::Overview || shown.is_none() || self.observe.queued {
            return;
        }
        // Its own, or from under it.
        let mut at = Some(thread);
        while let Some(id) = at
            && Some(id) != shown
        {
            at = self
                .threads
                .iter()
                .find(|t| &t.id == id)
                .and_then(|t| t.parent_id.as_ref());
        }
        if at.is_none() {
            return;
        }
        self.observe.queued = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(2))
                .await;
            this.update(cx, |app, cx| {
                app.observe.queued = false;
                app.observe_load(cx);
            })
            .ok();
        })
        .detach();
    }

    fn observe_ask_again(&mut self, cx: &mut Context<Self>) {
        self.observe_reset();
        self.observe_load(cx);
        cx.notify();
    }

    fn observe_show(&mut self, e: ThreadEvent, cx: &mut Context<Self>) {
        let (thread_id, id) = (e.thread_id.clone(), e.id.clone());
        self.observe.picked = Some((e, None));
        let asked = id.clone();
        self.request(
            Request::GetEventDetail { thread_id, id },
            cx,
            move |app, reply, cx| {
                let d = match reply {
                    Some(Ok(Response::EventDetail(d))) => d,
                    // Why there is nothing to show.
                    Some(Err(why)) => EventDetail {
                        id: asked,
                        input: String::new(),
                        output: why,
                    },
                    _ => return,
                };
                if let Some((e, detail)) = &mut app.observe.picked
                    && e.id == d.id
                {
                    *detail = Some(d);
                    cx.notify();
                }
            },
        );
        cx.notify();
    }

    /// Show the turn's summary among all threads.
    pub(crate) fn observe_pick(&mut self, thread: ThreadId, turn: TurnId, cx: &mut Context<Self>) {
        self.observe.pick = Some(Pick {
            thread: thread.clone(),
            turn: turn.clone(),
            events: None,
        });
        if self.observe_able(&thread) {
            let ask = EventAsk {
                turn: Some(turn.clone()),
                limit: PAGE,
                ..Default::default()
            };
            let req = Request::GetEvents {
                thread_id: thread,
                ask,
            };
            self.request(req, cx, move |app, reply, cx| {
                if let Some(Ok(Response::Events(page))) = reply
                    && let Some(pick) = &mut app.observe.pick
                    && pick.turn == turn
                {
                    pick.events = Some(page);
                    cx.notify();
                }
            });
        }
        cx.notify();
    }

    /// The events of the picked turn, in the order they happened, for `overview.rs`.
    pub(crate) fn observe_picked(&self, pal: &Palette, started_at: i64) -> Option<AnyElement> {
        let pick = self.observe.pick.as_ref()?;
        let events = &pick.events.as_ref()?.events;
        let rows = events.iter().rev().take(30).map(|e| {
            let (name, line) = event_words(e);
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(text::SM))
                .child(
                    div()
                        .w(px(36.))
                        .flex_none()
                        .text_color(pal.muted_fg)
                        .child(clock(e.at - started_at)),
                )
                .child(div().flex_none().child(name))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(pal.muted_fg)
                        .child(line),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(pal.muted_fg)
                        .children(e.ms.map(took)),
                )
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .children(rows)
                .into_any_element(),
        )
    }

    pub(crate) fn render_observe(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let Some(id) = self.observe.thread.clone() else {
            return Empty.into_any_element();
        };
        let side = if self.sidebar_shown {
            self.sidebar_width(cx)
        } else {
            0.
        };
        let narrow = window.viewport_size().width.as_f32() - side < BESIDE;
        let header = self.observe_header(&pal, &id, cx);
        let note = |text: String| {
            div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .p_4()
                .text_size(px(text::MD))
                .text_color(pal.muted_fg)
                .child(text)
                .into_any_element()
        };
        let body: AnyElement = if !self.observe_able(&id) {
            note("Update this computer's server to see this.".to_owned())
        } else if let Some(failed) = &self.observe.failed {
            note(failed.clone())
        } else if self.observe.figures.is_none() {
            note("Loading…".to_owned())
        } else {
            match self.observe.tab {
                Tab::Events => self.observe_events(&pal, narrow, cx),
                Tab::Figures => self.observe_figures(&pal, &id, cx),
            }
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(header)
            .child(body)
            .into_any_element()
    }

    fn observe_header(&self, pal: &Palette, id: &ThreadId, cx: &mut Context<Self>) -> Div {
        let title = self
            .threads
            .iter()
            .find(|t| &t.id == id)
            .map_or_else(String::new, |t| t.title.clone());
        let tab = self.observe.tab;
        let app = cx.entity();
        let tabs = ButtonGroup::new("obs-tabs")
            .small()
            .child(
                Button::new("obs-events")
                    .label("Events")
                    .selected(tab == Tab::Events),
            )
            .child(
                Button::new("obs-figures")
                    .label("Figures")
                    .selected(tab == Tab::Figures),
            )
            .on_click(move |ix, _, cx| {
                let tab = match ix.first() {
                    Some(1) => Tab::Figures,
                    _ => Tab::Events,
                };
                app.update(cx, |a, cx| {
                    a.observe.tab = tab;
                    cx.notify();
                });
            });
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(crate::theme::layout::TOPBAR))
            .pl_2()
            .pr(px(8. + crate::chrome::reserved_right()))
            .border_b_1()
            .border_color(pal.border)
            .when(!self.sidebar_shown, |d| {
                d.child(self.render_sidebar_toggle(cx))
            })
            .child(
                Button::new("obs-all")
                    .ghost()
                    .small()
                    .label("Observability")
                    .on_click(cx.listener(|app, _, _, cx| app.observe_all(cx))),
            )
            .child(
                icon("chevron-right")
                    .with_size(Size::Size(px(crate::theme::glyph::SM)))
                    .text_color(pal.muted_fg),
            )
            .child(
                crate::chrome::drag_region(div())
                    .h_full()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    ),
            )
            .child(tabs)
            .child(crate::chrome::drag_region(div().flex_1().h_full()))
    }

    /// The chip that says which turn alone is on show, and lets go of it.
    fn observe_turn_chip(&self, cx: &mut Context<Self>) -> Option<Button> {
        let id = self.observe.turn.as_ref()?;
        let turns = &self.observe.figures.as_ref()?.turns;
        let t = turns.iter().find(|t| &t.turn_id == id)?;
        Some(
            Button::new("obs-turn")
                .xsmall()
                .label(format!("Turn {}", t.number))
                .icon(icon("x"))
                .selected(true)
                .tooltip("Show every turn")
                .on_click(cx.listener(|app, _, _, cx| {
                    app.observe.turn = None;
                    app.observe_ask_again(cx);
                })),
        )
    }

    /// The switch that adds the sub-threads in, if the thread has any.
    fn observe_subs(&self, cx: &mut Context<Self>) -> Option<Div> {
        let f = self.observe.figures.as_ref()?;
        (!f.sub_threads.is_empty()).then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(text::SM))
                .child("With sub-threads")
                .child(
                    Switch::new("obs-subs")
                        .checked(!self.settings.activity_alone)
                        .on_click(cx.listener(|app, on: &bool, _, cx| {
                            app.settings.activity_alone = !*on;
                            app.save_settings();
                            app.observe_ask_again(cx);
                        })),
                )
        })
    }

    fn observe_events(
        &mut self,
        pal: &Palette,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(f) = &self.observe.figures else {
            return Empty.into_any_element();
        };
        let head = tiles(pal, figures::tiles(f));
        let chips = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.))
            .children(self.observe_turn_chip(cx))
            .children(FILTERS.map(|(filter, label)| {
                Button::new(label)
                    .xsmall()
                    .ghost()
                    .label(label)
                    .selected(self.observe.filter == filter)
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.observe.filter = filter;
                        app.observe_ask_again(cx);
                    }))
            }))
            .child(
                Button::new("obs-slowest")
                    .xsmall()
                    .ghost()
                    .label("Longest first")
                    .selected(self.observe.slowest)
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.observe.slowest = !app.observe.slowest;
                        app.observe_ask_again(cx);
                    })),
            )
            .child(div().flex_1())
            .children(self.observe_subs(cx));
        let list_body: AnyElement = if self.observe.rows.is_empty() {
            div()
                .p_4()
                .text_size(px(text::MD))
                .text_color(pal.muted_fg)
                .child("No events")
                .into_any_element()
        } else {
            let this = cx.entity();
            list(self.observe.list.clone(), move |ix, _, cx| {
                this.update(cx, |app, cx| app.observe_row(ix, cx))
            })
            .size_full()
            .into_any_element()
        };
        let detail = self.observe_detail(pal, cx);
        let column = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .p_3()
                    .child(head)
                    .child(chips),
            )
            .child(div().flex_1().min_h_0().px_3().child(list_body));
        let replaced = narrow && detail.is_some();
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .when(!replaced, |d| d.child(column))
            .children(detail.map(|d| {
                div()
                    .id("obs-detail")
                    .h_full()
                    .overflow_y_scroll()
                    .border_l_1()
                    .border_color(pal.border)
                    .bg(pal.sidebar)
                    .map(|el| match replaced {
                        true => el.flex_1().min_w_0(),
                        false => el.flex_none().w(px(crate::overview::INSPECTOR)),
                    })
                    .child(d)
            }))
            .into_any_element()
    }

    fn observe_row(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let o = &self.observe;
        let (Some(row), Some(f)) = (o.rows.get(ix), &o.figures) else {
            return Empty.into_any_element();
        };
        let longest = f.turns.iter().map(|t| t.ms).max().unwrap_or(1);
        // One turn alone fills the width.
        let scale = o
            .turn
            .as_ref()
            .and_then(|id| f.turns.iter().find(|t| &t.turn_id == id))
            .map_or(longest, |t| t.ms);
        let line = || {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(28.))
                .px(px(6.))
                .rounded(px(6.))
                .text_size(px(text::SM))
        };
        let tail = |text: String| {
            div()
                .flex_none()
                .w(px(60.))
                .flex()
                .justify_end()
                .text_color(pal.muted_fg)
                .child(text)
        };
        let el = match *row {
            Row::Earlier => div().flex().justify_center().py(px(4.)).child(
                Button::new("obs-earlier")
                    .xsmall()
                    .ghost()
                    .label("Earlier events")
                    .on_click(cx.listener(|app, _, _, cx| app.observe_earlier(cx))),
            ),
            Row::Turn(i) => {
                let t = &f.turns[i];
                let turn = t.turn_id.clone();
                let name = match t.prompt.as_str() {
                    "" => format!("Turn {}", t.number),
                    p => format!("Turn {}: {p}", t.number),
                };
                let colour = if t.failed { pal.error } else { pal.muted_fg };
                let mut about = match t.calls {
                    1 => "1 call".to_owned(),
                    n => format!("{n} calls"),
                };
                if let Some(c) = t.cost_usd {
                    about = format!("{about} · {}", bunshn_client::words::cost(c));
                }
                div().child(
                    line()
                        .id(("obs-turn-row", i))
                        .cursor_pointer()
                        .hover(|s| s.bg(pal.accent))
                        .on_click(cx.listener(move |app, _, _, cx| {
                            let o = &mut app.observe;
                            o.turn = (o.turn.as_ref() != Some(&turn)).then(|| turn.clone());
                            app.observe_ask_again(cx);
                        }))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(
                            div()
                                .w(relative(0.42))
                                .min_w_0()
                                .flex()
                                .gap(px(8.))
                                .child(div().min_w_0().truncate().child(name))
                                .child(
                                    div()
                                        .flex_none()
                                        .font_weight(FontWeight::NORMAL)
                                        .text_color(pal.muted_fg)
                                        .child(about),
                                ),
                        )
                        .child(bar(&pal, 0, t.ms, scale, colour))
                        .child(tail(took(t.ms))),
                )
            }
            Row::Event(i) => {
                let e = &o.events[i];
                let turns = &f.turns;
                let from = turns
                    .partition_point(|t| t.started_at <= e.at)
                    .checked_sub(1);
                let from = from.map_or(e.at, |i| turns[i].started_at);
                let (name, words) = event_words(e);
                let words = shorten_cmd(&words, &self.thread_root());
                let words = match self.observe_subthread(e) {
                    Some(title) => format!("{title}: {words}"),
                    None => words,
                };
                let on = o.picked.as_ref().is_some_and(|(p, _)| p.id == e.id);
                let failed = e.result == EventResult::Failed;
                let event = e.clone();
                div().child(
                    line()
                        .id(("obs-event", i))
                        .cursor_pointer()
                        .when(on, |d| d.bg(pal.accent))
                        .hover(|s| s.bg(pal.accent))
                        .on_click(
                            cx.listener(move |app, _, _, cx| app.observe_show(event.clone(), cx)),
                        )
                        .child(
                            div()
                                .w(px(36.))
                                .flex_none()
                                .text_color(pal.muted_fg)
                                .child(clock(e.at - from)),
                        )
                        .child(
                            div()
                                .w(relative(0.36))
                                .min_w_0()
                                .flex()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex_none()
                                        .when(failed, |d| d.text_color(pal.error_fg))
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(pal.muted_fg)
                                        .child(words),
                                ),
                        )
                        .child(bar(
                            &pal,
                            e.at - from,
                            e.ms.unwrap_or(0),
                            scale,
                            tone(&pal, e),
                        ))
                        .child(tail(e.ms.map_or_else(|| "–".to_owned(), took))),
                )
            }
        };
        el.into_any_element()
    }

    /// The title of the sub-thread an event is of.
    fn observe_subthread(&self, e: &ThreadEvent) -> Option<String> {
        if Some(&e.thread_id) == self.observe.thread.as_ref() {
            return None;
        }
        let t = self.threads.iter().find(|t| t.id == e.thread_id)?;
        Some(t.title.clone())
    }

    fn observe_detail(&self, pal: &Palette, cx: &mut Context<Self>) -> Option<Div> {
        let (e, detail) = self.observe.picked.as_ref()?;
        let f = self.observe.figures.as_ref()?;
        let (name, _) = event_words(e);
        let row = |label: &str, value: String| {
            div()
                .flex()
                .justify_between()
                .gap(px(8.))
                .text_size(px(text::MD))
                .child(div().text_color(pal.muted_fg).child(label.to_owned()))
                .child(value)
        };
        let block = |text: &str| {
            // More than this is not read here; the chat has the call.
            let shown: String = text.chars().take(4000).collect();
            div()
                .p(px(8.))
                .rounded(px(8.))
                .bg(pal.code_bg)
                .border_1()
                .border_color(pal.border)
                .font_family(crate::theme::mono())
                .text_size(px(text::XS))
                .child(shown)
        };
        let usual = (e.kind == EventKind::Tool)
            .then(|| f.tools.iter().find(|t| t.name == e.name))
            .flatten();
        let is_tool = e.kind == EventKind::Tool;
        let target = e.clone();
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .p_3()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(text::LG))
                                .child(name),
                        )
                        .child(
                            Button::new("obs-close")
                                .ghost()
                                .xsmall()
                                .icon(icon("x"))
                                .tooltip("Close")
                                .on_click(cx.listener(|app, _, _, cx| {
                                    app.observe.picked = None;
                                    cx.notify();
                                })),
                        ),
                )
                .children(
                    detail
                        .as_ref()
                        .filter(|d| !d.input.is_empty())
                        .map(|d| block(&command_or_input(&d.input))),
                )
                .child(row(
                    "Started",
                    crate::timeline::clock_time(e.at, chrono::Local::now()),
                ))
                .child(row(
                    "Took",
                    e.ms.map_or_else(|| "not recorded".to_owned(), took),
                ))
                .when(is_tool || e.kind == EventKind::Ask, |d| {
                    d.child(row("Result", result_word(e.result).to_owned()))
                })
                .children(usual.and_then(|t| {
                    let label = format!("{} usually takes", tool_name(&t.name));
                    Some(row(&label, took(t.usual_ms?)))
                }))
                .children(detail.as_ref().filter(|d| !d.output.is_empty()).map(|d| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(text::SM))
                                .text_color(pal.muted_fg)
                                .child("Output"),
                        )
                        .child(block(&d.output))
                }))
                .child(
                    div().flex().child(
                        Button::new("obs-to-chat")
                            .small()
                            .icon(icon("message-square"))
                            .label("In the chat")
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.observe_to_chat(&target, window, cx)
                            })),
                    ),
                ),
        )
    }

    /// Show the event in its thread's chat.
    fn observe_to_chat(&mut self, e: &ThreadEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The message that began its turn: what is loaded back to, if the event is not there.
        let turns = self.observe.figures.as_ref();
        let turn = turns.and_then(|f| {
            let own = Some(&e.thread_id) == self.observe.thread.as_ref();
            let i = f.turns.partition_point(|t| t.started_at <= e.at);
            f.turns.get(i.checked_sub(1)?).filter(|_| own)
        });
        let message = e.message.or_else(|| turn.and_then(|t| t.message));
        self.show_in_chat(e.thread_id.clone(), message, e.call_id.clone(), window, cx);
    }

    fn observe_figures(
        &mut self,
        pal: &Palette,
        id: &ThreadId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(f) = &self.observe.figures else {
            return Empty.into_any_element();
        };
        let title = |id: &ThreadId| {
            let Some(t) = self.threads.iter().find(|t| &t.id == id) else {
                return "Sub-thread".to_owned();
            };
            match t.status {
                ThreadStatus::Working => format!("{} · working", t.title),
                ThreadStatus::NeedsYou => format!("{} · needs you", t.title),
                ThreadStatus::Idle => t.title.clone(),
            }
        };
        let blocks = figures::blocks(f, &title);
        let mut out: Vec<Div> = Vec::new();
        for (n, block) in blocks.into_iter().enumerate() {
            out.push(match block {
                Block::Tiles(facts) => tiles(pal, facts),
                Block::Split { title, parts } => {
                    let whole: u64 = parts.iter().map(|p| p.1).sum::<u64>().max(1);
                    let strip =
                        div()
                            .flex()
                            .h(px(12.))
                            .w_full()
                            .children(parts.iter().map(|&(p, ms)| {
                                div()
                                    .h_full()
                                    .w(relative(ms as f32 / whole as f32))
                                    .bg(part_tone(pal, p))
                            }));
                    let keys = div()
                        .flex()
                        .flex_wrap()
                        .gap(px(14.))
                        .text_size(px(text::SM))
                        .text_color(pal.muted_fg)
                        .children(parts.iter().map(|&(p, ms)| {
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(div().size(px(9.)).rounded(px(2.)).bg(part_tone(pal, p)))
                                .child(format!("{} {}", p.label(), took(ms)))
                        }));
                    card(pal, title).child(strip).child(keys)
                }
                Block::Table {
                    title,
                    columns,
                    rows,
                } => {
                    let cells = |cells: Vec<String>, bad: Option<usize>| {
                        div()
                            .flex()
                            .gap(px(8.))
                            .children(cells.into_iter().enumerate().map(|(i, c)| {
                                div()
                                    .truncate()
                                    .when(bad == Some(i), |d| d.text_color(pal.error_fg))
                                    .map(|d| match i {
                                        0 => d.flex_1().min_w(px(60.)),
                                        _ => d.flex_none().w(px(88.)).flex().justify_end(),
                                    })
                                    .child(c)
                            }))
                    };
                    let body = rows.into_iter().enumerate().map(|(i, r)| {
                        let line = cells(r.cells, r.bad).h(px(24.)).items_center();
                        match r.thread {
                            // A sub-thread's row opens it.
                            Some(id) => line
                                .id(("obs-sub", i))
                                .cursor_pointer()
                                .rounded(px(5.))
                                .hover(|s| s.bg(pal.accent))
                                .on_click(cx.listener(move |app, _, window, cx| {
                                    app.open_thread(id.clone(), window, cx)
                                }))
                                .into_any_element(),
                            None => line.into_any_element(),
                        }
                    });
                    card(pal, title).child(
                        div().id(("obs-table", n)).overflow_x_scroll().child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w(px(columns.len() as f32 * 96.))
                                .text_size(px(text::SM))
                                .child(cells(columns.clone(), None).text_color(pal.muted_fg))
                                .children(body),
                        ),
                    )
                }
                Block::Facts { title, facts } => {
                    card(pal, title).children(facts.into_iter().map(|f| {
                        div()
                            .flex()
                            .justify_between()
                            .gap(px(8.))
                            .text_size(px(text::MD))
                            .child(div().text_color(pal.muted_fg).child(f.label))
                            .child(f.value)
                    }))
                }
            });
        }
        let rounds = self.render_rounds(pal, id);
        let chip = self.observe_turn_chip(cx);
        let subs = self.observe_subs(cx);
        div()
            .id("obs-figures")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .p_3()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .children(chip)
                            .child(div().flex_1())
                            .children(subs),
                    )
                    .children(rounds)
                    .children(out),
            )
            .into_any_element()
    }

    /// "Show in observability" of a turn in the chat.
    pub(crate) fn observe_button(
        &self,
        ix: usize,
        turn: TurnId,
        cx: &mut Context<Self>,
    ) -> Option<Button> {
        let thread = self.selected.clone()?;
        Some(
            Button::new(("observe-turn", ix))
                .ghost()
                .xsmall()
                .icon(icon("activity"))
                .tooltip("Show in observability")
                .on_click(cx.listener(move |app, _, window, cx| {
                    app.observe_thread(thread.clone(), Some(turn.clone()), window, cx)
                })),
        )
    }
}

/// A command as it was typed; any other input as it is.
fn command_or_input(input: &str) -> String {
    let v: Option<serde_json::Value> = serde_json::from_str(input).ok();
    match v.as_ref().and_then(|v| v["command"].as_str()) {
        Some(command) => command.to_owned(),
        None => input.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(id: &str, at: i64) -> ThreadEvent {
        ThreadEvent {
            id: id.into(),
            thread_id: ThreadId("t".into()),
            kind: EventKind::Tool,
            at,
            ms: Some(1),
            name: "Bash".into(),
            line: String::new(),
            result: EventResult::Done,
            turn: None,
            call_id: None,
            message: None,
        }
    }

    #[core::prelude::v1::test]
    fn events_stand_under_their_turn_oldest_at_the_top() {
        let turn = |number: u32, started_at| TurnFigures {
            turn_id: TurnId(number.to_string()),
            number,
            started_at,
            ms: 10,
            running: false,
            failed: false,
            prompt: String::new(),
            message: None,
            calls: 1,
            cost_usd: None,
            tokens: None,
            context: None,
            times: None,
        };
        let turns = [turn(1u32, 0), turn(2u32, 10)];
        // Newest first, as the server gives them.
        let events = [event("c", 12), event("b", 5), event("a", 1)];
        let rows = rows_of(&events, &turns, false, true);
        use Row::*;
        assert!(rows == [Earlier, Turn(0), Event(2), Event(1), Turn(1), Event(0)]);
        assert!(rows_of(&events, &turns, true, false) == [Event(0), Event(1), Event(2)]);
        // A newer page goes in front of what was loaded further back.
        let now = merged(
            vec![event("d", 20), event("c", 12)],
            vec![event("c", 12), event("b", 5)],
        );
        let ids: Vec<&str> = now.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["d", "c", "b"]);
    }
}
