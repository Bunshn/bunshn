//! Activity tab: what the agent did, built from the timeline. The turn list is always shown;
//! picking a turn narrows everything under it to that turn, otherwise it covers the whole thread.

use bunshn_client::words::{own_tool, shorten_cmd};
use bunshn_protocol::{ApprovalDecision, Request, Response, Role, Thread, ThreadId, TurnInfo};
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::panel::tip;
use crate::settings::PanelTab;
use crate::theme::{Palette, palette};
use crate::timeline::{Item, Row, TimelineState, now_ms};

/// One tool call, as the Activity tab sees it. It borrows from the timeline, so drawing the tab
/// copies no text.
#[derive(Clone, Copy)]
struct Call<'a> {
    /// Index into the timeline's items.
    ix: usize,
    name: &'a str,
    summary: &'a str,
    start: i64,
    /// Finish, or now while running.
    end: i64,
    ok: Option<bool>,
}

/// One approval or question the agent raised.
struct Ask<'a> {
    ix: usize,
    name: &'a str,
    summary: &'a str,
    /// `None` while it waits for an answer.
    allowed: Option<bool>,
}

/// One turn: everything after a user message, up to the next.
struct Turn<'a> {
    /// 1-based, counting user messages.
    n: usize,
    start: i64,
    end: i64,
    /// Item index of its user message (its first item, for a page that starts mid-turn).
    first: usize,
    /// First line of the user message.
    prompt: &'a str,
    calls: Vec<Call<'a>>,
    asks: Vec<Ask<'a>>,
}

/// A sub-thread's tool call, kept after its timeline is dropped.
struct SubCall {
    name: String,
    summary: String,
    start: i64,
    end: i64,
    ok: Option<bool>,
}

/// What a sub-thread did, fetched so its parent's totals can include it.
#[derive(Default)]
pub(crate) struct SubAct {
    // shortcut: calls come from the newest timeline page only, page through if sub-threads grow long.
    calls: Vec<SubCall>,
    /// Each approval: allowed, denied, or still waiting.
    asks: Vec<Option<bool>>,
    infos: Vec<TurnInfo>,
}

impl SubAct {
    fn calls(&self) -> impl Iterator<Item = Call<'_>> {
        self.calls.iter().map(|c| Call {
            ix: 0,
            name: &c.name,
            summary: &c.summary,
            start: c.start,
            end: c.end,
            ok: c.ok,
        })
    }

    /// When each of its turns ran.
    fn spans(&self, now: i64) -> impl Iterator<Item = (i64, i64)> {
        let span = move |i: &TurnInfo| (i.started_at, i.finished_at.unwrap_or(now));
        self.infos.iter().map(span)
    }

    fn cost(&self) -> Option<f64> {
        let costs = self.infos.iter().filter_map(|i| i.usage.as_ref());
        costs.map(|u| u.cost_usd).reduce(|a, b| a + b)
    }
}

/// Clock time covered by `spans`. Overlapping ones (sub-threads working side by side) count once.
fn wall(mut spans: Vec<(i64, i64)>) -> i64 {
    spans.sort_unstable();
    let (mut total, mut reach) = (0, i64::MIN);
    for (start, end) in spans {
        total += (end - start.max(reach)).max(0);
        reach = reach.max(end);
    }
    total
}

/// Turns shown in the list, and steps shown for one turn.
// shortcut: plain rows capped at these counts, virtualise the lists if threads outgrow them.
const MAX_TURNS: usize = 30;
const MAX_STEPS: usize = 150;

/// `users_before`: user messages before the loaded page, so numbers match the whole thread.
fn turns_of(items: &[Item], users_before: usize) -> Vec<Turn<'_>> {
    let now = now_ms();
    let mut out: Vec<Turn> = Vec::new();
    let mut users = users_before;
    let turn = |n, at, first, prompt| Turn {
        n,
        start: at,
        end: at,
        first,
        prompt,
        calls: Vec::new(),
        asks: Vec::new(),
    };
    for (ix, it) in items.iter().enumerate() {
        match it {
            Item::Msg {
                role: Role::User,
                at,
                text,
                steered: false,
                ..
            } => {
                let n = if users_before == 0 {
                    out.len() + 1
                } else {
                    users += 1;
                    users
                };
                out.push(turn(n, *at, ix, text.lines().next().unwrap_or_default()));
            }
            Item::HandedOver { .. } | Item::Note { .. } => {}
            Item::Msg { at, .. } => {
                if let Some(t) = out.last_mut() {
                    t.end = t.end.max(*at);
                }
            }
            Item::Tool(c) if c.started_at > 0 => {
                if out.is_empty() {
                    // A page that starts mid-turn: these calls belong to the last unloaded turn.
                    out.push(turn(users_before.max(1), c.started_at, ix, ""));
                }
                let t = out.last_mut().expect("a turn");
                let end = c.finished_at.unwrap_or(now).max(c.started_at);
                t.start = t.start.min(c.started_at);
                t.end = t.end.max(end);
                t.calls.push(Call {
                    ix,
                    name: &c.name,
                    summary: &c.summary,
                    start: c.started_at,
                    end,
                    ok: c.ok,
                });
            }
            Item::Approval(a) => {
                if let Some(t) = out.last_mut() {
                    t.asks.push(Ask {
                        ix,
                        name: &a.tool_name,
                        summary: &a.summary,
                        allowed: a
                            .resolved
                            .as_ref()
                            .map(|d| !matches!(d, ApprovalDecision::Deny)),
                    });
                }
            }
            _ => {}
        }
    }
    out
}

/// "850ms", "4.2s", "1m 12s".
pub(crate) fn dur(ms: i64) -> String {
    let ms = ms.max(0);
    match ms {
        0..=999 => format!("{ms}ms"),
        1000..=59_999 => format!("{:.1}s", ms as f64 / 1000.),
        _ => format!("{}m {}s", ms / 60_000, (ms % 60_000) / 1000),
    }
}

/// "1:09": how far into the turn a step began.
fn clock(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// What a tool does, by its name.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Shell,
    Edit,
    Read,
    Other,
}

fn kind(name: &str) -> Kind {
    let n = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| n.contains(w));
    if has(&["bash", "shell", "command", "exec", "terminal"]) {
        Kind::Shell
    } else if has(&["edit", "write", "patch", "create", "delete"]) {
        Kind::Edit
    } else if has(&[
        "read", "grep", "glob", "search", "list", "view", "fetch", "ls",
    ]) {
        Kind::Read
    } else {
        Kind::Other
    }
}

/// It changes files, or runs a command that can.
pub(crate) fn writes(name: &str) -> bool {
    matches!(kind(name), Kind::Shell | Kind::Edit)
}

/// A tool's name as shown.
fn label(name: &str) -> &str {
    own_tool(name).unwrap_or(name)
}

fn tool_tone(pal: &Palette, name: &str) -> Hsla {
    match kind(name) {
        Kind::Shell => pal.warning_fg,
        Kind::Edit => pal.success,
        Kind::Read => pal.info,
        Kind::Other => pal.primary,
    }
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

/// A coloured square with a label, for legends.
fn key(label: String, colour: Hsla) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(4.))
        .child(div().size(px(8.)).rounded(px(2.)).bg(colour))
        .child(label)
}

/// The heading line of a row in the list: a name, what it is about, and its totals.
fn head(pal: &Palette, name: String, failed: bool, about: String, tail: String) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(px(crate::theme::text::MD))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .when(failed, |d| d.text_color(pal.error_fg))
                .child(name),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(pal.muted_fg)
                .child(about),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(crate::theme::text::SM))
                .text_color(pal.muted_fg)
                .child(tail),
        )
}

/// A turn's calls on its own time axis.
fn track(pal: &Palette, root: &str, t: &Turn) -> Div {
    let span = (t.end - t.start).max(1) as f32;
    let root = SharedString::from(root.to_owned());
    div()
        .relative()
        .h(px(8.))
        .w_full()
        .rounded(px(3.))
        .bg(pal.muted)
        .children(t.calls.iter().enumerate().map(move |(i, c)| {
            let left = ((c.start - t.start) as f32 / span).min(0.99);
            let w = ((c.end - c.start) as f32 / span).max(0.012);
            let tone = if c.ok == Some(false) {
                pal.error
            } else {
                tool_tone(pal, c.name)
            };
            // The text is put together on hover; more than this of a command is never shown.
            let (name, took) = (c.name.to_owned(), c.end - c.start);
            let summary: String = c.summary.chars().take(600).collect();
            let root = root.clone();
            div()
                .id(SharedString::from(format!("wf-{}-{i}", t.n)))
                .absolute()
                .top(px(1.))
                .h(px(6.))
                .left(relative(left))
                .w(relative(w.min(1. - left)))
                .rounded(px(2.))
                .bg(tone)
                .opacity(0.85)
                .hover(|s| s.opacity(1.))
                .tooltip(move |window, cx| {
                    let mut text = format!("{} · {}", label(&name), dur(took));
                    if !summary.is_empty() {
                        text.push('\n');
                        text.extend(shorten_cmd(&summary, &root).chars().take(120));
                    }
                    tip(text)(window, cx)
                })
        }))
}

/// A step of one turn: order, start, colour, text, monospace, tail, tail colour, target.
type Step = (
    (usize, u8),
    Option<i64>,
    Hsla,
    String,
    bool,
    String,
    Hsla,
    Target,
);

/// Where a step of the Activity timeline lives in the chat.
#[derive(Clone, Copy)]
enum Target {
    Item(usize),
    Thinking(usize),
}

impl BunshnApp {
    /// Every thread under `id`: its sub-threads, theirs, and so on.
    fn descendants(&self, id: &ThreadId) -> Vec<&Thread> {
        let mut out: Vec<&Thread> = Vec::new();
        let (mut parent, mut at) = (id, 0);
        loop {
            let kids = self.threads.iter();
            // A side chat is no part of the work.
            let work = kids.filter(|k| !crate::flow::is_side(k));
            out.extend(work.filter(|k| k.parent_id.as_ref() == Some(parent)));
            let Some(&next) = out.get(at) else {
                return out;
            };
            (parent, at) = (&next.id, at + 1);
        }
    }

    /// The thread whose sub-threads the Activity tab is adding in, if it is doing so.
    fn activity_root(&self) -> Option<&ThreadId> {
        let s = &self.settings;
        let on = s.places.on_show(PanelTab::Activity) && !s.activity_alone;
        self.selected.as_ref().filter(|_| on)
    }

    /// Fetch what the selected thread's sub-threads did, when the Activity tab adds them in.
    pub(crate) fn activity_sync(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.activity_root() else {
            return;
        };
        let ids: Vec<ThreadId> = self
            .descendants(root)
            .iter()
            .map(|k| k.id.clone())
            .collect();
        for id in ids {
            self.activity_fetch(id, cx);
        }
    }

    /// A sub-thread finished a turn: fetch it again if the Activity tab is adding it in.
    pub(crate) fn activity_refresh(&mut self, id: &ThreadId, cx: &mut Context<Self>) {
        let under = |root| self.descendants(root).iter().any(|k| &k.id == id);
        if self.activity_root().is_some_and(under) {
            self.activity_fetch(id.clone(), cx);
        }
    }

    fn activity_fetch(&self, id: ThreadId, cx: &mut Context<Self>) {
        let Some(root) = self.selected.clone() else {
            return;
        };
        let (was, key) = (root.clone(), id.clone());
        self.request(
            Request::GetTimelinePage {
                thread_id: id.clone(),
                before: None,
                limit: crate::TIMELINE_PAGE,
            },
            cx,
            move |app, reply, cx| {
                if let Some(Ok(Response::TimelinePage {
                    timeline,
                    more,
                    users_before,
                })) = reply
                    && app.selected.as_ref() == Some(&was)
                {
                    // Keep the calls only; the sub-thread's messages are dropped here.
                    let st = TimelineState::from_page(timeline, more, users_before);
                    let turns = turns_of(&st.items, st.users_before);
                    let sub = app.activity_subs.entry(key).or_default();
                    let calls = turns.iter().flat_map(|t| &t.calls);
                    sub.calls = calls
                        .map(|c| SubCall {
                            name: c.name.to_owned(),
                            summary: c.summary.to_owned(),
                            start: c.start,
                            end: c.end,
                            ok: c.ok,
                        })
                        .collect();
                    let asks = turns.iter().flat_map(|t| &t.asks);
                    sub.asks = asks.map(|a| a.allowed).collect();
                    cx.notify();
                }
            },
        );
        let key = id.clone();
        self.request(
            Request::GetTurns { thread_id: id },
            cx,
            move |app, reply, cx| {
                if let Some(Ok(Response::Turns(t))) = reply
                    && app.selected.as_ref() == Some(&root)
                {
                    app.activity_subs.entry(key).or_default().infos = t;
                    cx.notify();
                }
            },
        );
    }

    /// Scroll the chat to a step picked in the Activity tab.
    fn reveal(&mut self, to: Target) {
        let is_it = |row: &Row| match (row, to) {
            (Row::User(a, _) | Row::Item(a) | Row::Step(a), Target::Item(ix)) => a.ix == ix,
            (Row::Thinking(i), Target::Thinking(t)) => *i == t,
            _ => false,
        };
        let its_line = |row: &Row| match row {
            Row::Line(a, ..) => (self.tl_laid.lines.get(a.ix)).is_some_and(|l| l.iter().any(is_it)),
            _ => false,
        };
        // What the chat leaves out (a card shows it, or its turn is folded) is found at the row
        // before it, which is in the same turn: its user message always shows.
        let ix = match to {
            Target::Item(ix) => ix,
            Target::Thinking(t) => match self.tl.thinking.get(t) {
                Some(t) => t.at.saturating_sub(1),
                None => return,
            },
        };
        let before = |row: &Row| matches!(row, Row::User(a, _) | Row::Item(a) if a.ix <= ix);
        let rows = || self.tl_rows.iter().map(|r| &r.row);
        let row = (rows().position(is_it))
            .or_else(|| rows().position(its_line))
            .or_else(|| rows().rposition(before));
        if let Some(item_ix) = row {
            self.tl_list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
        }
    }

    /// The whole thread's totals and cards, then the list (whole thread, turns, sub-threads),
    /// then the same totals and cards for the picked turn, with its steps.
    pub(crate) fn render_activity(&self, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let root = self.thread_root();
        let now = now_ms();
        let turns = turns_of(&self.tl.items, self.tl.users_before);
        if turns.is_empty() {
            return div()
                .p_4()
                .text_size(px(crate::theme::text::MD))
                .text_color(pal.muted_fg)
                .child("No activity yet")
                .into_any_element();
        }
        let sel = self
            .activity_turn
            .and_then(|n| turns.iter().position(|t| t.n == n));
        let info = |t: &Turn| self.turns.get(t.n - 1);
        let span = |t: &Turn| match info(t) {
            // A call the harness never closed can outlast the turn the server recorded.
            Some(i) if i.started_at > 0 => {
                (i.finished_at.unwrap_or(now) - i.started_at).max(t.end - t.start)
            }
            _ => t.end - t.start,
        };
        let small = |text: String| {
            div()
                .flex_none()
                .text_size(px(crate::theme::text::SM))
                .text_color(pal.muted_fg)
                .child(text)
        };

        // The list: the turns (newest first), then the sub-threads. A click picks a turn; a
        // second click lets go of it.
        // Sub-threads, all the way down, and what they add when the totals include them.
        let desc = self
            .selected
            .as_ref()
            .map_or(Vec::new(), |id| self.descendants(id));
        let with_subs = !self.settings.activity_alone && !desc.is_empty();
        let kids: Vec<&SubAct> = desc
            .iter()
            .filter_map(|k| self.activity_subs.get(&k.id).filter(|_| with_subs))
            .collect();
        // Clock time: this thread's turns, plus its sub-threads where they add any.
        let own = turns.iter().map(|t| {
            let at = info(t).map_or(0, |i| i.started_at);
            let at = if at > 0 { at } else { t.start };
            (at, at + span(t))
        });
        let all_ms = wall(own.chain(kids.iter().flat_map(|s| s.spans(now))).collect());
        // Sub-threads keep their own activity: a click opens the sub-thread.
        let toggle = (!desc.is_empty()).then(|| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .pt(px(6.))
                .text_size(px(crate::theme::text::SM))
                .text_color(pal.muted_fg)
                .child("Include sub-threads")
                .child(
                    Switch::new("act-subs")
                        .checked(!self.settings.activity_alone)
                        .on_click(cx.listener(|app, on: &bool, _, cx| {
                            app.settings.activity_alone = !*on;
                            app.save_settings();
                            app.activity_sync(cx);
                            cx.notify();
                        })),
                )
        });
        let sub_rows: Vec<_> = desc
            .iter()
            .enumerate()
            .map(|(ix, k)| {
                let id = k.id.clone();
                let mut tail = Vec::new();
                match k.status {
                    bunshn_protocol::ThreadStatus::Working => tail.push("working".to_owned()),
                    bunshn_protocol::ThreadStatus::NeedsYou => tail.push("needs you".to_owned()),
                    bunshn_protocol::ThreadStatus::Idle => {}
                }
                let sub = self.activity_subs.get(&k.id).filter(|_| with_subs);
                if let Some(s) = sub {
                    tail.push(plural(s.calls.len(), "call"));
                    tail.push(dur(wall(s.spans(now).collect())));
                }
                let seen = || self.usage_sum.get(&k.id).map(|(u, _)| u.cost_usd);
                if let Some(c) = sub.and_then(SubAct::cost).or_else(seen) {
                    tail.push(crate::shell::cost(c));
                }
                div()
                    .id(("act-sub", ix))
                    .mx(px(-6.))
                    .px(px(6.))
                    .py(px(6.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .hover(|s| s.bg(pal.accent))
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.open_thread(id.clone(), window, cx)
                    }))
                    .child(head(
                        &pal,
                        k.title.clone(),
                        false,
                        String::new(),
                        tail.join(" · "),
                    ))
            })
            .collect();
        let rows = turns
            .iter()
            .enumerate()
            .rev()
            .take(MAX_TURNS)
            .map(|(i, t)| {
                let n = t.n;
                let failed = info(t).is_some_and(|i| i.ok == Some(false));
                let mut tail = format!("{} · {}", plural(t.calls.len(), "call"), dur(span(t)));
                if let Some(u) = info(t).and_then(|i| i.usage.as_ref()) {
                    tail = format!("{tail} · {}", crate::shell::cost(u.cost_usd));
                }
                div()
                    .id(("act-turn", n))
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .mx(px(-6.))
                    .px(px(6.))
                    .py(px(6.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .when(sel == Some(i), |d| d.bg(pal.accent))
                    .hover(|s| s.bg(pal.accent))
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.activity_turn = (app.activity_turn != Some(n)).then_some(n);
                        cx.notify();
                    }))
                    .child(head(
                        &pal,
                        format!("Turn {n}"),
                        failed,
                        t.prompt.to_owned(),
                        tail,
                    ))
                    .when(!t.calls.is_empty(), |d| d.child(track(&pal, &root, t)))
            });
        let hidden = turns.len().saturating_sub(MAX_TURNS);
        let list = div()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .bg(pal.card)
            .border_1()
            .border_color(pal.border)
            .px_3()
            .py(px(6.))
            .gap(px(6.))
            .children(rows)
            .when(hidden > 0, |d| {
                d.child(small(format!(
                    "{} not shown",
                    plural(hidden, "earlier turn")
                )))
            })
            .children(toggle)
            .children(sub_rows);

        // The whole thread's figures go above the list; a picked turn's go under it.
        let picked = sel;
        let mut parts: Vec<Div> = Vec::new();
        for sel in std::iter::once(None).chain(picked.map(Some)) {
            let scope: Vec<&Turn> = match sel {
                Some(i) => vec![&turns[i]],
                None => turns.iter().collect(),
            };
            // Sub-threads count towards the whole thread only: their work is not tied to a turn.
            let kids = if sel.is_none() {
                kids.clone()
            } else {
                Vec::new()
            };
            let kid_calls: Vec<Call> = kids.iter().flat_map(|s| s.calls()).collect();
            let own_calls = scope.iter().flat_map(|t| &t.calls);
            let calls: Vec<&Call> = own_calls.chain(&kid_calls).collect();
            let own_asks = scope.iter().flat_map(|t| &t.asks).map(|a| a.allowed);
            let asks: Vec<Option<bool>> = own_asks
                .chain(kids.iter().flat_map(|s| s.asks.iter().copied()))
                .collect();
            let mut infos: Vec<_> = scope.iter().filter_map(|t| info(t)).collect();
            infos.extend(kids.iter().flat_map(|s| &s.infos));
            // Thinking is only known for turns this session watched.
            let thoughts: Vec<_> = self
                .tl
                .thinking
                .iter()
                .enumerate()
                .filter(|(_, th)| match sel {
                    Some(i) => {
                        th.at > turns[i].first && turns.get(i + 1).is_none_or(|t| th.at <= t.first)
                    }
                    None => true,
                })
                .collect();
            let failed = calls.iter().filter(|c| c.ok == Some(false)).count();
            let elapsed = sel.map_or(all_ms, |i| span(&turns[i]));
            let tool_ms: i64 = calls.iter().map(|c| c.end - c.start).sum();
            let think_ms: i64 = thoughts
                .iter()
                .map(|(_, th)| th.ended.unwrap_or(now) - th.started)
                .sum();
            let usage = infos.iter().filter_map(|i| i.usage.as_ref());
            let (cost, tokens, priced) = usage.fold((0., 0, false), |(c, t, _), u| {
                (c + u.cost_usd, t + u.input_tokens + u.output_tokens, true)
            });
            // Smaller than the Overview's tiles: four have to fit the panel without crowding it.
            let stat = |label: &str, value: String, tone: Option<Hsla>| {
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .bg(pal.card)
                    .border_1()
                    .border_color(pal.border)
                    .child(
                        div()
                            .text_size(px(crate::theme::text::LG))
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
            };
            let tiles = div()
                .flex()
                .gap(px(6.))
                .child(stat("Elapsed", dur(elapsed), None))
                .child(stat("Tool calls", calls.len().to_string(), None))
                .child(stat(
                    "Failed",
                    failed.to_string(),
                    (failed > 0).then_some(pal.error_fg),
                ))
                .child(if priced {
                    let label = format!("{} tokens", crate::tokens(tokens));
                    stat(&label, crate::shell::cost(cost), None)
                } else {
                    stat("Cost", "–".to_owned(), None)
                });
            let mut body = div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .children(sel.map(|i| {
                    div()
                        .pt(px(6.))
                        .text_size(px(crate::theme::text::SM))
                        .text_color(pal.muted_fg)
                        .child(format!("Turn {}", turns[i].n))
                }))
                .child(tiles);

            // Where the time went. Calls can run side by side, so tool time is capped at the total.
            if elapsed > 0 {
                let tools = tool_ms.min(elapsed);
                let think = think_ms.min(elapsed - tools);
                let parts = [
                    ("Tools", tools, pal.primary),
                    ("Thinking", think, pal.info),
                    ("Model and waiting", elapsed - tools - think, pal.input),
                ];
                let bar = div()
                    .flex()
                    .h(px(8.))
                    .w_full()
                    .rounded_full()
                    .overflow_hidden()
                    .children(parts.map(|(_, ms, c)| {
                        div().h_full().w(relative(ms as f32 / elapsed as f32)).bg(c)
                    }));
                let keys = div()
                    .flex()
                    .flex_wrap()
                    .gap(px(10.))
                    .text_size(px(crate::theme::text::XS))
                    .text_color(pal.muted_fg)
                    .children(
                        parts
                            .into_iter()
                            .filter(|p| p.1 > 0)
                            .map(|(l, ms, c)| key(format!("{l} {}", dur(ms)), c)),
                    );
                let split = div().flex().flex_col().gap(px(8.)).child(bar).child(keys);
                body = body.child(self.card(
                    if sel.is_some() {
                        "act-turn-time"
                    } else {
                        "act-time"
                    },
                    "Where the time went",
                    dur(elapsed),
                    true,
                    split.into_any_element(),
                    cx,
                ));
            }

            // The picked turn step by step, in chat order. A click shows the step in the chat.
            if let Some(i) = sel {
                let t = &turns[i];
                let mut steps: Vec<Step> = Vec::new();
                for (ti, th) in &thoughts {
                    let text: String = th
                        .text
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .chars()
                        .take(80)
                        .collect();
                    steps.push((
                        (th.at, 0),
                        Some(th.started),
                        pal.info,
                        format!("Thought  {text}"),
                        false,
                        dur(th.ended.unwrap_or(now) - th.started),
                        pal.muted_fg,
                        Target::Thinking(*ti),
                    ));
                }
                for c in &t.calls {
                    let bad = c.ok == Some(false);
                    steps.push((
                        (c.ix, 1),
                        Some(c.start),
                        if bad {
                            pal.error
                        } else {
                            tool_tone(&pal, c.name)
                        },
                        format!("{} {}", label(c.name), shorten_cmd(c.summary, &root)),
                        true,
                        dur(c.end - c.start),
                        if bad { pal.error_fg } else { pal.muted_fg },
                        Target::Item(c.ix),
                    ));
                }
                for a in &t.asks {
                    let (tail, tone) = match a.allowed {
                        Some(true) => ("allowed", pal.muted_fg),
                        Some(false) => ("denied", pal.error_fg),
                        None => ("waiting", pal.warning_fg),
                    };
                    steps.push((
                        (a.ix, 1),
                        None,
                        pal.warning_fg,
                        format!("Asked: {} {}", label(a.name), a.summary),
                        false,
                        tail.to_owned(),
                        tone,
                        Target::Item(a.ix),
                    ));
                }
                steps.sort_by_key(|s| s.0);
                let total = steps.len();
                let rows = steps.into_iter().take(MAX_STEPS).enumerate().map(
                    |(si, (_, at, colour, text, mono, tail, tail_tone, to))| {
                        div()
                            .id(("act-step", si))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .min_h(px(24.))
                            .mx(px(-6.))
                            .px(px(6.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .hover(|s| s.bg(pal.accent))
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.reveal(to);
                                cx.notify();
                            }))
                            .text_size(px(crate::theme::text::SM))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(32.))
                                    .text_size(px(crate::theme::text::XS))
                                    .text_color(pal.muted_fg)
                                    .font_family(crate::theme::mono())
                                    .children(at.map(|at| clock(at - t.start))),
                            )
                            .child(div().flex_none().size(px(8.)).rounded(px(2.)).bg(colour))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .when(mono, |d| d.font_family(crate::theme::mono()))
                                    .child(text),
                            )
                            .child(div().flex_none().text_color(tail_tone).child(tail))
                    },
                );
                let steps = div()
                    .flex()
                    .flex_col()
                    .children(rows)
                    .when(total > MAX_STEPS, |d| {
                        d.child(small(format!("{} more in the chat", total - MAX_STEPS)))
                    });
                if total > 0 {
                    body = body.child(self.card(
                        "act-steps",
                        "Timeline",
                        plural(total, "step"),
                        true,
                        steps.into_any_element(),
                        cx,
                    ));
                }
            }

            // Receipt: what the scope touched.
            let (files, adds, dels) = infos.iter().fold((0, 0, 0), |(f, a, d), i| {
                (f + i.files_changed, a + i.additions, d + i.deletions)
            });
            let count = |f: &dyn Fn(&Call) -> bool| calls.iter().filter(|c| f(c)).count();
            let allowed = asks.iter().filter(|a| **a == Some(true)).count();
            let denied = asks.iter().filter(|a| **a == Some(false)).count();
            let waiting = asks.len() - allowed - denied;
            let subs = self.selected.as_ref().map_or(0, |id| {
                desc.iter()
                    .filter(|k| with_subs || k.parent_id.as_ref() == Some(id))
                    .filter(|k| match sel {
                        Some(i) => {
                            k.created_at >= turns[i].start
                                && turns.get(i + 1).is_none_or(|t| k.created_at < t.start)
                        }
                        None => true,
                    })
                    .count()
            });
            let approvals = [
                (allowed, "allowed"),
                (denied, "denied"),
                (waiting, "waiting"),
            ]
            .iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, word)| format!("{n} {word}"))
            .collect::<Vec<_>>()
            .join(" · ");
            let receipt = [
                (
                    "Files changed",
                    if files == 0 {
                        "0".to_owned()
                    } else {
                        format!("{files} · +{adds} −{dels}")
                    },
                    None,
                ),
                (
                    "Commands run",
                    count(&|c| kind(c.name) == Kind::Shell).to_string(),
                    None,
                ),
                (
                    "Approvals",
                    if approvals.is_empty() {
                        "0".to_owned()
                    } else {
                        approvals
                    },
                    None,
                ),
                ("Sub-threads started", subs.to_string(), None),
                (
                    "Web and MCP calls",
                    count(&|c| {
                        let n = c.name.to_lowercase();
                        n.starts_with("mcp__") || n.contains("web") || n.contains("fetch")
                    })
                    .to_string(),
                    None,
                ),
            ];
            // Rows with nothing to report are left out.
            let receipt: Vec<_> = receipt.into_iter().filter(|r| r.1 != "0").collect();
            let has_receipt = !receipt.is_empty();
            let receipt_rows =
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .children(receipt.into_iter().map(
                        |(label, value, tone): (&str, String, Option<Hsla>)| {
                            div()
                                .flex()
                                .justify_between()
                                .gap(px(8.))
                                .text_size(px(crate::theme::text::SM))
                                .child(label)
                                .child(div().text_color(tone.unwrap_or(pal.muted_fg)).child(value))
                        },
                    ));
            if has_receipt {
                body = body.child(self.card(
                    if sel.is_some() {
                        "act-turn-receipt"
                    } else {
                        "act-receipt"
                    },
                    "Receipt",
                    if files == 0 {
                        plural(calls.len(), "call")
                    } else {
                        plural(files as usize, "file")
                    },
                    false,
                    receipt_rows.into_any_element(),
                    cx,
                ));
            }

            if !calls.is_empty() {
                // By tool: count and time, the busiest first.
                let mut by: Vec<(&str, usize, i64)> = Vec::new();
                for c in &calls {
                    match by.iter_mut().find(|(n, ..)| *n == c.name) {
                        Some(e) => {
                            e.1 += 1;
                            e.2 += c.end - c.start;
                        }
                        None => by.push((c.name, 1, c.end - c.start)),
                    }
                }
                by.sort_by_key(|(_, n, ms)| std::cmp::Reverse((*n, *ms)));
                let top = by.first().map_or(1, |(_, n, _)| *n).max(1);
                let summary = by
                    .iter()
                    .take(3)
                    .map(|(name, n, _)| format!("{} {n}", label(name)))
                    .collect::<Vec<_>>()
                    .join(" · ");
                let by_tool = div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .children(by.iter().take(8).map(|(name, n, ms)| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .text_size(px(crate::theme::text::SM))
                                    .child(div().truncate().child(label(name).to_owned()))
                                    .child(small(format!("{n} · {}", dur(*ms)))),
                            )
                            .child(
                                div()
                                    .h(px(4.))
                                    .w_full()
                                    .rounded_full()
                                    .bg(pal.border)
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(*n as f32 / top as f32))
                                            .rounded_full()
                                            .bg(tool_tone(&pal, name)),
                                    ),
                            )
                    }));
                body = body.child(self.card(
                    if sel.is_some() {
                        "act-turn-tools"
                    } else {
                        "act-tools"
                    },
                    "By tool",
                    summary,
                    false,
                    by_tool.into_any_element(),
                    cx,
                ));

                let mut slow = calls.clone();
                slow.sort_by_key(|c| std::cmp::Reverse(c.end - c.start));
                let summary = format!(
                    "{} · {}",
                    label(slow[0].name),
                    dur(slow[0].end - slow[0].start)
                );
                let slowest =
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .children(slow.into_iter().take(5).map(|c| {
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .text_size(px(crate::theme::text::SM))
                                .child(
                                    div()
                                        .flex_none()
                                        .size(px(8.))
                                        .rounded(px(2.))
                                        .bg(tool_tone(&pal, c.name)),
                                )
                                .child(div().flex_none().child(label(c.name).to_owned()))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(pal.muted_fg)
                                        .font_family(crate::theme::mono())
                                        .child(shorten_cmd(c.summary, &root)),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(dur(c.end - c.start)),
                                )
                        }));
                body = body.child(self.card(
                    if sel.is_some() {
                        "act-turn-slow"
                    } else {
                        "act-slow"
                    },
                    "Slowest calls",
                    summary,
                    false,
                    slowest.into_any_element(),
                    cx,
                ));
            }
            parts.push(body);
        }
        let mut parts = parts.into_iter();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p_3()
            .children(
                self.selected
                    .as_ref()
                    .and_then(|id| self.render_rounds(&pal, id)),
            )
            .children(parts.next())
            .child(list)
            .children(parts)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeline::ToolItem;

    fn msg(role: Role, at: i64) -> Item {
        Item::Msg {
            role,
            text: String::new(),
            at,
            prepared: Default::default(),
            report: Default::default(),
            id: None,
            key: 0,
            steered: false,
            goal: false,
            passed: None,
        }
    }

    fn tool(at: i64) -> Item {
        Item::Tool(ToolItem {
            call_id: format!("c{at}"),
            name: "Bash".into(),
            summary: String::new(),
            input_json: String::new(),
            ok: Some(true),
            output: None,
            expanded: false,
            shown: Default::default(),
            started_at: at,
            finished_at: Some(at + 1),
        })
    }

    #[core::prelude::v1::test]
    fn page_starting_mid_turn_keeps_thread_numbers() {
        let items = [
            msg(Role::Assistant, 1),
            tool(2),
            msg(Role::User, 3),
            tool(4),
            msg(Role::User, 5),
        ];
        let n: Vec<usize> = turns_of(&items, 3).iter().map(|t| t.n).collect();
        assert_eq!(n, [3, 4, 5]);
        let n: Vec<usize> = turns_of(&items[2..], 0).iter().map(|t| t.n).collect();
        assert_eq!(n, [1, 2]);
    }

    #[core::prelude::v1::test]
    fn a_turn_keeps_its_prompt_and_where_its_calls_sit() {
        let mut items = vec![msg(Role::User, 1), tool(2), msg(Role::User, 3), tool(4)];
        if let Item::Msg { text, .. } = &mut items[2] {
            *text = "fix it\nplease".into();
        }
        let turns = turns_of(&items, 0);
        assert_eq!(turns[1].prompt, "fix it");
        assert_eq!((turns[1].first, turns[1].calls[0].ix), (2, 3));
        assert_eq!(clock(69_000), "1:09");
    }

    #[core::prelude::v1::test]
    fn work_side_by_side_counts_once_on_the_clock() {
        // Two overlapping spans, one inside them, and one apart.
        assert_eq!(wall(vec![(0, 10), (5, 20), (6, 8), (30, 35)]), 25);
        assert_eq!(wall(Vec::new()), 0);
    }
}
