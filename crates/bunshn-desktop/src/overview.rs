//! Overview: what every thread did over a period, through three lenses over the same data
//! (`Request::Overview`): Timeline (each thread a line over time, with its spawns, forks and
//! reports), Breakdown (where cost, tokens or time went, by project and thread) and Workload
//! (agents working at once, and time blocked on you). The fourth, Limits, is in `limitlens.rs`.
//! The selected thread is inspected on the
//! right; the sidebar selection and the Overview's are the same.
//!
//! The lanes are built once per change of data or threads (`Model`, cached). The Timeline's
//! bars, waits, beads and curves are painted on one canvas, with hit-testing for hover and
//! click, so a week of turns costs a handful of elements rather than thousands.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use bunshn_protocol::{
    Provider, Request, Response, Thread, ThreadActivity, ThreadId, ThreadOrigin, ThreadStatus,
    TurnId, Workspace,
};
use gpui_kit::component::{
    Selectable as _, Sizable as _, Size,
    button::{Button, ButtonGroup, ButtonVariants as _},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::observe::tile;
use crate::panel::section;
use crate::sidebar::icon;
use crate::theme::{Palette, palette};

const ROW: f32 = 34.;
/// A lane for a thread with no activity of its own, shown for its children.
const SLIM: f32 = 22.;
const BAND: f32 = 28.;
/// Width of the thread names left of the lanes.
const LABELS: f32 = 230.;
pub(crate) const INSPECTOR: f32 = 320.;
/// Beads closer than this merge into one.
const MERGE: f32 = 9.;
const MIN: i64 = 60_000;
const HOUR: i64 = 60 * MIN;
/// The narrowest window zooming in reaches.
const MIN_SPAN: i64 = 5 * MIN;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Lens {
    #[default]
    Timeline,
    Breakdown,
    Workload,
    Limits,
}

/// How far back the Overview looks.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Span {
    #[default]
    Today,
    Day,
    Week,
}

impl Span {
    const ALL: [Span; 3] = [Span::Today, Span::Day, Span::Week];

    fn label(self) -> &'static str {
        match self {
            Span::Today => "Today",
            Span::Day => "24 hours",
            Span::Week => "7 days",
        }
    }

    pub(crate) fn since(self, now: i64) -> i64 {
        match self {
            Span::Today => {
                use chrono::TimeZone as _;
                let midnight = chrono::Local::now()
                    .date_naive()
                    .and_hms_opt(0, 0, 0)
                    .and_then(|t| chrono::Local.from_local_datetime(&t).earliest());
                midnight.map_or(now - 24 * HOUR, |t| t.timestamp_millis())
            }
            Span::Day => now - 24 * HOUR,
            Span::Week => now - 7 * 24 * HOUR,
        }
    }
}

/// What Breakdown sizes by, and beads on the Timeline.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Measure {
    #[default]
    Cost,
    Tokens,
    Time,
}

/// A drag in progress: panning the lanes, or picking a window on the activity strip.
#[derive(Clone, Copy)]
enum Drag {
    /// Pointer x and the window at the start.
    Pan(f32, i64, i64),
    /// Strip fractions from start to now.
    Brush(f32, f32),
}

/// A bead as painted last frame: one turn, or several merged.
#[derive(Clone)]
struct Bead {
    lane: usize,
    /// Indices into the lane's turns.
    first: usize,
    last: usize,
    /// Centre in window coordinates.
    x: Pixels,
    y: Pixels,
    r: f32,
}

#[derive(Default)]
pub(crate) struct OverviewState {
    pub lens: Lens,
    pub span: Span,
    pub measure: Measure,
    pub limits: crate::limitlens::LimitLens,
    /// Per environment, from `Request::Overview`.
    pub data: HashMap<crate::env::EnvId, Vec<ThreadActivity>>,
    /// Bumped whenever `data` changes, to rebuild the model.
    pub version: u64,
    /// The environments a queued refetch asks (live events arrive in bursts). A timer runs
    /// while there are any.
    queued: HashSet<crate::env::EnvId>,
    /// The request on its way to each environment.
    fetching: HashMap<crate::env::EnvId, Fetch>,
    /// Numbers the requests, so that a replaced one's answer is dropped.
    fetches: u64,
    /// When the last request was sent.
    fetched_at: Option<std::time::Instant>,
    /// Where the Timeline's lanes are scrolled to.
    scroll: ScrollHandle,
    /// The window's height: the lanes show no more.
    tall: f32,
    /// Name rows built by the last drawing of the Timeline, and the height left out above.
    #[cfg(test)]
    rows_built: Cell<(usize, f32)>,
    /// The time window zoomed to; `None` fits the whole period.
    window: Option<(i64, i64)>,
    drag: Option<Drag>,
    /// The last drag moved the lanes (so its release is not a click).
    panned: bool,
    /// The bead under the pointer (index into `beads`).
    hover: Option<usize>,
    model: Option<Rc<Model>>,
    beads: Rc<RefCell<Vec<Bead>>>,
    lanes_at: Rc<Cell<Option<Bounds<Pixels>>>>,
    strip_at: Rc<Cell<Option<Bounds<Pixels>>>>,
}

pub(crate) use crate::timeline::now_ms;

/// The least time between two requests that live events cause.
const REFETCH: std::time::Duration = std::time::Duration::from_secs(2);

struct Fetch {
    seq: u64,
    span: Span,
    /// Something happened since it was sent: ask once more after its answer.
    again: bool,
}

/// Which of the rows, stacked with these heights, reach into `top..bottom`, and the height of
/// those before and after them.
fn visible_rows(
    heights: impl Iterator<Item = f32>,
    top: f32,
    bottom: f32,
) -> (std::ops::Range<usize>, f32, f32) {
    let (mut rows, mut before, mut after, mut y) = (0..0, 0., 0., 0.);
    for (i, h) in heights.enumerate() {
        if y + h <= top {
            before += h;
            rows = i + 1..i + 1;
        } else if y < bottom {
            rows.end = i + 1;
        } else {
            after += h;
        }
        y += h;
    }
    (rows, before, after)
}

/// Whether what spans the heights `a` and `b` is wholly above or below `top..bottom`.
fn off_screen(a: f32, b: f32, top: f32, bottom: f32) -> bool {
    a.max(b) + ROW < top || a.min(b) - ROW > bottom
}

/// The colour of a harness throughout the Overview (Catppuccin peach, teal, blue, mauve, green).
fn tone(pal: &Palette, p: Provider) -> Hsla {
    let dark = pal.background.l < 0.5;
    let hex = match (p, dark) {
        (Provider::ClaudeCode, true) => 0xFAB387,
        (Provider::ClaudeCode, false) => 0xFE640B,
        (Provider::Codex, true) => 0x94E2D5,
        (Provider::Codex, false) => 0x179299,
        (Provider::OpenCode, true) => 0x89B4FA,
        (Provider::OpenCode, false) => 0x1E66F5,
        (Provider::Grok, true) => 0xCBA6F7,
        (Provider::Grok, false) => 0x8839EF,
        (Provider::Antigravity, true) => 0xA6E3A1,
        (Provider::Antigravity, false) => 0x40A02B,
    };
    rgb(hex).into()
}

pub(crate) const PROVIDERS: [Provider; 5] = [
    Provider::ClaudeCode,
    Provider::Codex,
    Provider::OpenCode,
    Provider::Grok,
    Provider::Antigravity,
];

/// A thread's numbers over the period.
#[derive(Default, Clone, Copy)]
struct Sums {
    turns: usize,
    tokens: u64,
    cost: f64,
    /// Time spent in turns.
    work: i64,
    /// Time blocked on approvals.
    wait: i64,
    files: u32,
}

fn sums(a: &ThreadActivity, now: i64) -> Sums {
    let mut s = Sums::default();
    for t in &a.turns {
        s.turns += 1;
        s.work += t.finished_at.unwrap_or(now) - t.started_at;
        s.files += t.files_changed;
        if let Some(u) = &t.usage {
            s.tokens += u.input_tokens + u.output_tokens;
            s.cost += u.cost_usd;
        }
    }
    s.wait = a
        .waits
        .iter()
        .map(|w| w.ended_at.unwrap_or(now) - w.started_at)
        .sum();
    s
}

pub(crate) fn money(v: f64) -> String {
    if v >= 100. {
        format!("${v:.0}")
    } else {
        format!("${v:.2}")
    }
}

/// "42s", "18m", "1h 05m".
fn span_text(ms: i64) -> String {
    let m = ms.max(0) / MIN;
    match m {
        0 => format!("{}s", ms.max(0) / 1000),
        1..=59 => format!("{m}m"),
        _ => format!("{}h {:02}m", m / 60, m % 60),
    }
}

/// One thread as the Overview shows it.
struct Lane {
    id: ThreadId,
    title: String,
    /// Its computer, in a project on several.
    host: Option<String>,
    provider: Provider,
    depth: usize,
    status: ThreadStatus,
    settled: bool,
    pr: Option<u64>,
    worktree: bool,
    parent: Option<ThreadId>,
    origin: Option<ThreadOrigin>,
    created_at: i64,
    /// `None` for an ancestor shown only for its children.
    act: Option<ThreadActivity>,
    /// Vertical centre and height in the Timeline.
    mid: f32,
    h: f32,
}

enum Row {
    Band(String),
    Lane(usize),
}

/// Lanes and layout, rebuilt only when the data or the threads change.
struct Model {
    key: (u64, usize, i64, usize),
    rows: Vec<Row>,
    lanes: Vec<Lane>,
    height: f32,
    /// Earliest activity.
    first: Option<i64>,
}

impl Model {
    fn lane(&self, id: &ThreadId) -> Option<&Lane> {
        self.lanes.iter().find(|l| &l.id == id)
    }

    fn acts(&self) -> Vec<(Provider, &ThreadActivity)> {
        self.lanes
            .iter()
            .filter_map(|l| l.act.as_ref().map(|a| (l.provider, a)))
            .collect()
    }
}

/// Concurrency over time: per bucket, agents working by harness and threads waiting on you.
pub(crate) struct Load {
    pub working: Vec<[u16; PROVIDERS.len()]>,
    pub waiting: Vec<u16>,
}

/// Sample `n` buckets over `t0..t1` (nothing after `now`).
pub(crate) fn load(
    acts: &[(Provider, &ThreadActivity)],
    t0: i64,
    t1: i64,
    now: i64,
    n: usize,
) -> Load {
    let mut out = Load {
        working: vec![[0; PROVIDERS.len()]; n],
        waiting: vec![0; n],
    };
    let step = (t1 - t0).max(1) as f64 / n as f64;
    let bucket = |t: i64| ((t - t0) as f64 / step).floor().clamp(0., n as f64 - 1.) as usize;
    for (p, a) in acts {
        let pi = PROVIDERS.iter().position(|x| x == p).unwrap_or(0);
        // A server whose clock is ahead starts things after `now`: they end no earlier.
        for t in &a.turns {
            let end = t.finished_at.unwrap_or(now).min(now).max(t.started_at);
            if end < t0 || t.started_at > t1 {
                continue;
            }
            for b in &mut out.working[bucket(t.started_at)..=bucket(end)] {
                b[pi] += 1;
            }
        }
        for w in &a.waits {
            let end = w.ended_at.unwrap_or(now).min(now).max(w.started_at);
            if end < t0 || w.started_at > t1 {
                continue;
            }
            for b in &mut out.waiting[bucket(w.started_at)..=bucket(end)] {
                *b += 1;
            }
        }
    }
    // Nothing is known about the future.
    if now < t1 {
        for b in bucket(now) + 1..n {
            out.working[b] = [0; PROVIDERS.len()];
            out.waiting[b] = 0;
        }
    }
    out
}

/// Tick times and labels for an axis over `t0..t1`, at most about eight.
fn ticks(t0: i64, t1: i64) -> Vec<(i64, String)> {
    use chrono::TimeZone as _;
    const STEPS: [i64; 13] = [
        MIN,
        2 * MIN,
        5 * MIN,
        10 * MIN,
        15 * MIN,
        30 * MIN,
        HOUR,
        2 * HOUR,
        3 * HOUR,
        6 * HOUR,
        12 * HOUR,
        24 * HOUR,
        48 * HOUR,
    ];
    let step = STEPS
        .into_iter()
        .find(|s| (t1 - t0) / s <= 8)
        .unwrap_or(48 * HOUR);
    let off = i64::from(chrono::Local::now().offset().local_minus_utc()) * 1000;
    let mut t = ((t0 + off).div_euclid(step) + 1) * step - off;
    let mut out = Vec::new();
    while t < t1 {
        if let Some(d) = chrono::Local.timestamp_millis_opt(t).single() {
            let fmt = if step >= 24 * HOUR { "%a %-d" } else { "%H:%M" };
            out.push((t, d.format(fmt).to_string()));
        }
        t += step;
    }
    out
}

/// Zoom `(t0, t1)` by `factor` around `at`, kept inside `fit` and no narrower than
/// `MIN_SPAN`; `None` once it covers all of `fit`.
fn zoom((t0, t1): (i64, i64), at: i64, factor: f64, fit: (i64, i64)) -> Option<(i64, i64)> {
    let span = (((t1 - t0) as f64 * factor) as i64).max(MIN_SPAN);
    if span >= fit.1 - fit.0 {
        return None;
    }
    let left = ((at - t0) as f64 / (t1 - t0).max(1) as f64 * span as f64) as i64;
    Some(clamp_window(at - left, span, fit))
}

/// A window of `span` (at most all of `fit`) starting near `t0`, slid to lie inside `fit`.
fn clamp_window(t0: i64, span: i64, fit: (i64, i64)) -> (i64, i64) {
    let span = span.min(fit.1 - fit.0);
    let t0 = t0.clamp(fit.0, fit.1 - span);
    (t0, t0 + span)
}

/// What a bead's size stands for.
fn bead_value(m: Measure, t: &bunshn_protocol::TurnInfo, now: i64) -> f64 {
    match m {
        Measure::Cost => t.usage.as_ref().map_or(0., |u| u.cost_usd),
        Measure::Tokens => t
            .usage
            .as_ref()
            .map_or(0., |u| (u.input_tokens + u.output_tokens) as f64),
        Measure::Time => (t.finished_at.unwrap_or(now) - t.started_at) as f64,
    }
}

impl BunshnApp {
    /// Ask every connected environment for its activity over the period, one request at a time
    /// for each.
    pub(crate) fn overview_fetch(&mut self, cx: &mut Context<Self>) {
        self.overview_send(None, cx);
    }

    fn overview_send(&mut self, only: Option<&HashSet<crate::env::EnvId>>, cx: &mut Context<Self>) {
        let span = self.overview.span;
        let since = span.since(now_ms());
        let asked = |e: &&crate::env::Env| only.is_none_or(|o| o.contains(&e.cfg.id));
        for e in self.envs.iter().filter(|e| e.connected()).filter(asked) {
            let id = e.cfg.id.clone();
            // An answer for another period is of no use: that one does not count.
            if let Some(f) = self.overview.fetching.get_mut(&id)
                && f.span == span
            {
                f.again = true;
                continue;
            }
            let Some(rx) = e.dispatch(Request::Overview { since }) else {
                continue;
            };
            self.overview.fetches += 1;
            let seq = self.overview.fetches;
            let again = false;
            self.overview
                .fetching
                .insert(id.clone(), Fetch { seq, span, again });
            self.overview.fetched_at = Some(cx.background_executor().now());
            cx.spawn(async move |this, cx| {
                let answer = rx.recv().await;
                this.update(cx, |app, cx| {
                    if app.overview.fetching.get(&id).is_none_or(|f| f.seq != seq) {
                        return;
                    }
                    let again = app.overview.fetching.remove(&id).is_some_and(|f| f.again);
                    if let Ok(Ok(Response::Overview(v))) = answer {
                        app.overview.data.insert(id.clone(), v);
                        app.overview.version += 1;
                        cx.notify();
                    }
                    if again {
                        app.overview_queue_for([id], cx);
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    /// Refetch shortly, once, after a burst of live events.
    pub(crate) fn overview_queue(&mut self, cx: &mut Context<Self>) {
        let all: Vec<_> = self.envs.iter().map(|e| e.cfg.id.clone()).collect();
        self.overview_queue_for(all, cx);
    }

    fn overview_queue_for(
        &mut self,
        ids: impl IntoIterator<Item = crate::env::EnvId>,
        cx: &mut Context<Self>,
    ) {
        if self.view != crate::View::Overview {
            return;
        }
        let waiting = !self.overview.queued.is_empty();
        self.overview.queued.extend(ids);
        if waiting || self.overview.queued.is_empty() {
            return;
        }
        let now = cx.background_executor().now();
        let wait = self
            .overview
            .fetched_at
            .map_or_else(Default::default, |at| {
                (at + REFETCH).saturating_duration_since(now)
            })
            .max(std::time::Duration::from_millis(400));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |app, cx| {
                let ids = std::mem::take(&mut app.overview.queued);
                app.overview_send(Some(&ids), cx);
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn open_overview(&mut self, cx: &mut Context<Self>) {
        self.view = crate::View::Overview;
        self.overview_fetch(cx);
        self.limits_look(cx);
        self.observe_load(cx);
        cx.notify();
    }

    /// The lanes, from the cache unless the data or the threads changed.
    fn overview_model(&mut self) -> Rc<Model> {
        let key = (
            self.overview.version,
            self.threads.len(),
            self.threads.iter().map(|t| t.updated_at).max().unwrap_or(0),
            self.projects.len(),
        );
        if let Some(m) = &self.overview.model
            && m.key == key
        {
            return m.clone();
        }
        let m = Rc::new(self.build_model(key));
        self.overview.model = Some(m.clone());
        m
    }

    /// Bands and lanes: threads with activity plus their ancestors, by project, each tree
    /// depth first in order of its first activity.
    fn build_model(&self, key: (u64, usize, i64, usize)) -> Model {
        let acts: HashMap<&ThreadId, &ThreadActivity> = self
            .overview
            .data
            .values()
            .flatten()
            .map(|a| (&a.thread_id, a))
            .collect();
        let by_id: HashMap<&ThreadId, &Thread> = self.threads.iter().map(|t| (&t.id, t)).collect();
        let mut shown: HashSet<&ThreadId> = HashSet::new();
        for id in acts.keys() {
            let mut cur = by_id.get(*id).copied();
            while let Some(t) = cur {
                if !shown.insert(&t.id) {
                    break;
                }
                cur = t.parent_id.as_ref().and_then(|p| by_id.get(p).copied());
            }
        }
        let first_of = |t: &Thread| {
            acts.get(&t.id)
                .and_then(|a| a.turns.first().map(|x| x.started_at))
                .unwrap_or(t.created_at)
        };
        let mut groups: Vec<(String, Vec<&Thread>)> = Vec::new();
        let orch: Vec<&Thread> = self
            .threads
            .iter()
            .filter(|t| shown.contains(&t.id) && t.projectless())
            .collect();
        if !orch.is_empty() {
            groups.push(("Orchestrator".into(), orch));
        }
        for p in &self.projects {
            if self.joined.lead(&p.id) != &p.id {
                continue;
            }
            let members = self.joined.members(&p.id);
            let ts: Vec<&Thread> = self
                .threads
                .iter()
                .filter(|t| shown.contains(&t.id) && members.contains(&t.project_id))
                .collect();
            if !ts.is_empty() {
                groups.push((p.name.clone(), ts));
            }
        }
        let mut rows = Vec::new();
        let mut lanes = Vec::new();
        let mut y = 0.;
        for (name, ts) in groups {
            rows.push(Row::Band(name));
            y += BAND;
            let ids: HashSet<&ThreadId> = ts.iter().map(|t| &t.id).collect();
            let mut roots: Vec<&Thread> = ts
                .iter()
                .copied()
                .filter(|t| t.parent_id.as_ref().is_none_or(|p| !ids.contains(p)))
                .collect();
            roots.sort_by_key(|t| first_of(t));
            let mut stack: Vec<(&Thread, usize)> =
                roots.into_iter().rev().map(|t| (t, 0)).collect();
            while let Some((t, depth)) = stack.pop() {
                let act = acts.get(&t.id).map(|a| (*a).clone());
                let h = if act.is_some() { ROW } else { SLIM };
                rows.push(Row::Lane(lanes.len()));
                lanes.push(Lane {
                    id: t.id.clone(),
                    title: t.title.clone(),
                    host: self.host_of(&t.project_id).map(|(name, _)| name.to_owned()),
                    provider: t.provider,
                    depth,
                    status: t.status,
                    settled: t.settled_at.is_some(),
                    pr: t.pr.as_ref().and_then(|p| p.number),
                    worktree: matches!(t.workspace, Workspace::Worktree { .. }),
                    parent: t.parent_id.clone(),
                    origin: t.origin,
                    created_at: t.created_at,
                    act,
                    mid: y + h / 2.,
                    h,
                });
                y += h;
                let mut kids: Vec<&Thread> = ts
                    .iter()
                    .copied()
                    .filter(|c| c.parent_id.as_ref() == Some(&t.id))
                    .collect();
                kids.sort_by_key(|c| std::cmp::Reverse(c.created_at));
                stack.extend(kids.into_iter().map(|c| (c, depth + 1)));
            }
        }
        let first = lanes
            .iter()
            .filter_map(|l| l.act.as_ref())
            .flat_map(|a| {
                a.turns
                    .iter()
                    .map(|t| t.started_at)
                    .chain(a.waits.iter().map(|w| w.started_at))
            })
            .min();
        Model {
            key,
            rows,
            lanes,
            height: y + 8.,
            first,
        }
    }

    pub(crate) fn render_overview(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.observe.thread.is_some() {
            return self.render_observe(window, cx);
        }
        let pal = palette(cx);
        let now = now_ms();
        let model = self.overview_model();
        self.overview.tall = window.viewport_size().height.as_f32();
        let since = self.overview.span.since(now);
        let first = model.first.unwrap_or(now - HOUR).max(since);
        let width = (now - first).max(30 * MIN);
        // Room after "now" for the tail labels.
        let fit = (first - width / 50, now + width / 7);
        let (t0, t1) = self.overview.window.unwrap_or(fit);
        let frac = move |t: i64| ((t - t0) as f32 / (t1 - t0) as f32).clamp(0., 1.);

        let header = self.overview_header(&pal, cx);
        let body: AnyElement = if self.limit_lens_open() {
            self.limit_lens(&pal, cx)
        } else if model.first.is_none() {
            div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_color(pal.muted_fg)
                .text_size(px(crate::theme::text::MD))
                .child(if self.overview.data.is_empty() {
                    "Loading…"
                } else {
                    "Nothing happened in this period. Turns and approvals show up here as they run."
                })
                .into_any_element()
        } else {
            let acts = model.acts();
            let tiles = self.overview_tiles(&pal, &acts, now);
            let strip = self.activity_strip(&pal, &acts, fit, now, cx);
            let lens = match self.overview.lens {
                Lens::Timeline => self.timeline_lens(&pal, &model, (t0, t1), fit, now, cx),
                Lens::Breakdown => self.breakdown_lens(&pal, &model, now, cx),
                Lens::Workload | Lens::Limits => workload_lens(&pal, &acts, frac, t0, t1, now),
            };
            let notes = self.overview_notes(&pal, &model, now, cx);
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(8.))
                                .px_4()
                                .pt_3()
                                .pb_2()
                                .border_b_1()
                                .border_color(pal.border)
                                .child(tiles)
                                .child(strip),
                        )
                        .child(div().flex_1().min_h_0().child(lens))
                        .child(notes),
                )
                .child(self.overview_inspector(&pal, &model, now, cx))
                .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(header)
            .child(body)
            .into_any_element()
    }

    fn overview_header(&self, pal: &Palette, cx: &mut Context<Self>) -> Div {
        let app = cx.entity();
        let lens = self.overview.lens;
        let lenses = ButtonGroup::new("ov-lens")
            .small()
            .child(
                Button::new("ov-timeline")
                    .label("Timeline")
                    .selected(lens == Lens::Timeline),
            )
            .child(
                Button::new("ov-breakdown")
                    .label("Breakdown")
                    .selected(lens == Lens::Breakdown),
            )
            .child(
                Button::new("ov-workload")
                    .label("Workload")
                    .selected(lens == Lens::Workload),
            )
            .child(
                Button::new("ov-limits")
                    .label("Limits")
                    .selected(lens == Lens::Limits),
            )
            .on_click({
                let app = app.clone();
                move |ix, _, cx| {
                    let l = match ix.first() {
                        Some(1) => Lens::Breakdown,
                        Some(2) => Lens::Workload,
                        Some(3) => Lens::Limits,
                        _ => Lens::Timeline,
                    };
                    app.update(cx, |a, cx| {
                        a.overview.lens = l;
                        a.overview.scroll.set_offset(Point::default());
                        a.limits_look(cx);
                        cx.notify();
                    });
                }
            });
        let span = self.overview.span;
        let spans = ButtonGroup::new("ov-span")
            .small()
            .children(
                Span::ALL.map(|s| Button::new(s.label()).label(s.label()).selected(s == span)),
            )
            .on_click({
                let app = app.clone();
                move |ix, _, cx| {
                    let s = Span::ALL[ix.first().copied().unwrap_or(0).min(2)];
                    app.update(cx, |a, cx| {
                        a.overview.span = s;
                        a.overview.window = None;
                        a.overview.scroll.set_offset(Point::default());
                        a.overview.data.clear();
                        a.overview.version += 1;
                        a.overview_fetch(cx);
                        cx.notify();
                    });
                }
            });
        let measure = self.overview.measure;
        let measures = ButtonGroup::new("ov-measure")
            .small()
            .child(
                Button::new("ov-cost")
                    .label("Cost")
                    .selected(measure == Measure::Cost),
            )
            .child(
                Button::new("ov-tokens")
                    .label("Tokens")
                    .selected(measure == Measure::Tokens),
            )
            .child(
                Button::new("ov-time")
                    .label("Time")
                    .selected(measure == Measure::Time),
            )
            .on_click(move |ix, _, cx| {
                let m = match ix.first() {
                    Some(1) => Measure::Tokens,
                    Some(2) => Measure::Time,
                    _ => Measure::Cost,
                };
                app.update(cx, |a, cx| {
                    a.overview.measure = m;
                    cx.notify();
                });
            });
        let period = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .when(self.overview.window.is_some(), |d| {
                d.child(
                    Button::new("ov-fit")
                        .icon(icon("maximize-2"))
                        .label("Fit")
                        .small()
                        .ghost()
                        .tooltip("Show the whole period (double-click the strip)")
                        .on_click(cx.listener(|app, _, _, cx| {
                            app.overview.window = None;
                            cx.notify();
                        })),
                )
            })
            .child(spans)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(crate::theme::text::XS))
                    .text_color(pal.muted_fg)
                    .child("Size by")
                    .child(measures),
            );
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .h(px(crate::theme::layout::TOPBAR))
            .pl_4()
            .pr(px(8. + crate::chrome::reserved_right()))
            .border_b_1()
            .border_color(pal.border)
            .when(!self.sidebar_shown, |d| {
                d.pl_2().child(self.render_sidebar_toggle(cx))
            })
            .child(
                crate::chrome::drag_region(div())
                    .flex()
                    .h_full()
                    .items_center()
                    .gap_2()
                    .text_size(px(crate::theme::text::LG))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(
                        icon("activity")
                            .with_size(Size::Size(px(crate::theme::glyph::MD)))
                            .text_color(pal.muted_fg),
                    )
                    .child("Observability"),
            )
            .child(lenses)
            .child(crate::chrome::drag_region(div().flex_1().h_full()))
            // The limits have their own times.
            .when(lens != Lens::Limits, |d| d.child(period))
    }

    fn overview_tiles(&self, pal: &Palette, acts: &[(Provider, &ThreadActivity)], now: i64) -> Div {
        let total = acts.iter().fold(Sums::default(), |mut s, (_, a)| {
            let x = sums(a, now);
            s.turns += x.turns;
            s.tokens += x.tokens;
            s.cost += x.cost;
            s.wait += x.wait;
            s.files += x.files;
            s
        });
        let count = |st: ThreadStatus| self.threads.iter().filter(|t| t.status == st).count();
        let waiting = count(ThreadStatus::NeedsYou);
        // A tile shows only when it has something to say.
        let working = count(ThreadStatus::Working);
        div()
            .flex()
            .gap(px(8.))
            .when(working > 0, |d| {
                d.child(tile(pal, "working", working.to_string(), None))
            })
            .when(waiting > 0, |d| {
                d.child(tile(
                    pal,
                    "need you",
                    waiting.to_string(),
                    Some(pal.error_fg),
                ))
            })
            .when(total.wait > 0, |d| {
                d.child(tile(pal, "blocked on you", span_text(total.wait), None))
            })
            .child(tile(pal, "spent", money(total.cost), None))
            .child(tile(pal, "tokens", crate::tokens(total.tokens), None))
            .child(tile(pal, "turns", total.turns.to_string(), None))
            .when(total.files > 0, |d| {
                d.child(tile(pal, "files", total.files.to_string(), None))
            })
    }

    /// The whole period's workload in small, with the zoomed window marked; drag across it
    /// to zoom, double-click to fit.
    fn activity_strip(
        &self,
        pal: &Palette,
        acts: &[(Provider, &ThreadActivity)],
        fit: (i64, i64),
        now: i64,
        cx: &mut Context<Self>,
    ) -> Div {
        let span = (fit.1 - fit.0) as f32;
        let f = |t: i64| ((t - fit.0) as f32 / span).clamp(0., 1.);
        let mark = match (self.overview.drag, self.overview.window) {
            (Some(Drag::Brush(a, b)), _) => Some((a.min(b), a.max(b))),
            (_, Some((a, b))) => Some((f(a), f(b))),
            _ => None,
        };
        let at = self.overview.strip_at.clone();
        let at2 = at.clone();
        let local = move |x: Pixels| {
            at2.get().map_or(0., |b: Bounds<Pixels>| {
                ((x - b.origin.x) / b.size.width).clamp(0., 1.)
            })
        };
        let local2 = local.clone();
        let local3 = local.clone();
        let chart = div()
            .id("ov-strip")
            .relative()
            .flex_1()
            .h(px(44.))
            .cursor(CursorStyle::Crosshair)
            .child(workload_chart(
                pal,
                load(acts, fit.0, fit.1, now, 180),
                44.,
                false,
            ))
            .child(
                canvas(move |b, _, _| at.set(Some(b)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .when_some(mark, |d, (a, b)| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(relative(a))
                        .w(relative((b - a).max(0.002)))
                        .bg(pal.primary.opacity(0.15))
                        .border_x_1()
                        .border_color(pal.primary),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |app, ev: &MouseDownEvent, _, cx| {
                    if ev.click_count >= 2 {
                        app.overview.window = None;
                        app.overview.drag = None;
                    } else {
                        let x = local(ev.position.x);
                        app.overview.drag = Some(Drag::Brush(x, x));
                    }
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |app, ev: &MouseMoveEvent, _, cx| {
                if let Some(Drag::Brush(a, _)) = app.overview.drag {
                    if ev.pressed_button != Some(MouseButton::Left) {
                        app.overview.drag = None;
                    } else {
                        app.overview.drag = Some(Drag::Brush(a, local2(ev.position.x)));
                    }
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |app, ev: &MouseUpEvent, _, cx| {
                    if let Some(Drag::Brush(a, _)) = app.overview.drag.take() {
                        let b = local3(ev.position.x);
                        let (lo, hi) = (a.min(b), a.max(b));
                        if hi - lo > 0.01 {
                            let t = |v: f32| fit.0 + ((fit.1 - fit.0) as f32 * v) as i64;
                            let span = (t(hi) - t(lo)).max(MIN_SPAN);
                            app.overview.window = Some(clamp_window(t(lo), span, fit));
                        }
                        cx.notify();
                    }
                }),
            );
        div()
            .flex()
            .items_center()
            .child(div().w(px(LABELS - 16.)).flex_none())
            .child(chart.tooltip(crate::panel::tip(
                "Agents working above the line, waiting on you below. Drag to zoom.".into(),
            )))
    }

    fn timeline_lens(
        &self,
        pal: &Palette,
        model: &Rc<Model>,
        (t0, t1): (i64, i64),
        fit: (i64, i64),
        now: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = *pal;
        let frac = move |t: i64| ((t - t0) as f32 / (t1 - t0) as f32).clamp(0., 1.);
        let selected = self.selected.clone();
        // Tail labels would sit over the lanes once zoomed.
        let fitted = self.overview.window.is_none();
        let measure = self.overview.measure;
        let grid = ticks(t0, t1);
        let max_value = model
            .lanes
            .iter()
            .filter_map(|l| l.act.as_ref())
            .flat_map(|a| a.turns.iter().map(|t| bead_value(measure, t, now)))
            .reduce(f64::max)
            .unwrap_or(1.)
            .max(1e-9);
        let now_x = frac(now);

        // Names on the left, only those in view, between spacers; the lane column is painted
        // below.
        let scroll = &self.overview.scroll;
        let at = -scroll.offset().y.as_f32();
        // The lanes pull the offset back when they grow or the rows get fewer, but only after
        // this: start no lower than the end can be with lanes as high as the window.
        let top = at.min((model.height - self.overview.tall).max(0.));
        let heights = model.rows.iter().map(|row| match row {
            Row::Band(_) => BAND,
            Row::Lane(i) => model.lanes[*i].h,
        });
        let (rows, before, after) = visible_rows(heights, top - ROW, at + self.overview.tall);
        #[cfg(test)]
        self.overview.rows_built.set((rows.len(), before));
        let labels = model.rows[rows].iter().map(|row| match row {
            Row::Band(name) => div()
                .flex()
                .items_end()
                .h(px(BAND))
                .px_3()
                .pb(px(4.))
                .text_size(px(crate::theme::text::XS))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.muted_fg)
                .child(name.to_uppercase())
                .into_any_element(),
            Row::Lane(i) => {
                let l = &model.lanes[*i];
                lane_row(
                    &pal,
                    *i,
                    l,
                    selected.as_ref() == Some(&l.id),
                    fitted,
                    now,
                    cx,
                )
            }
        });

        let beads = self.overview.beads.clone();
        let at = self.overview.lanes_at.clone();
        let hover = self.overview.hover;
        let m = model.clone();
        let grid_paint = grid.clone();
        let painter = canvas(
            {
                let beads = beads.clone();
                let m = m.clone();
                move |b: Bounds<Pixels>, _: &mut Window, _: &mut App| {
                    at.set(Some(b));
                    let x = |t: i64| b.origin.x + b.size.width * frac(t);
                    let mut out = Vec::new();
                    for (li, l) in m.lanes.iter().enumerate() {
                        let Some(a) = &l.act else {
                            continue;
                        };
                        let y = b.origin.y + px(l.mid);
                        let mut cur: Option<(Bead, f64)> = None;
                        for (ti, t) in a.turns.iter().enumerate() {
                            if t.started_at > t1 || t.finished_at.unwrap_or(now) < t0 {
                                continue;
                            }
                            let tx = x(t.started_at);
                            let v = bead_value(measure, t, now);
                            match &mut cur {
                                Some((bd, sum)) if tx - bd.x < px(MERGE) => {
                                    bd.last = ti;
                                    *sum += v;
                                }
                                _ => {
                                    if let Some(done) = cur.take() {
                                        out.push(size_bead(done, max_value));
                                    }
                                    cur = Some((
                                        Bead {
                                            lane: li,
                                            first: ti,
                                            last: ti,
                                            x: tx,
                                            y,
                                            r: 0.,
                                        },
                                        v,
                                    ));
                                }
                            }
                        }
                        if let Some(done) = cur {
                            out.push(size_bead(done, max_value));
                        }
                    }
                    *beads.borrow_mut() = out;
                }
            },
            move |b, _, window, _| {
                let x = |t: i64| b.origin.x + b.size.width * frac(t);
                let y = |v: f32| b.origin.y + px(v);
                let visible = window.content_mask().bounds;
                let top = (visible.origin.y - b.origin.y).as_f32();
                let bottom = top + visible.size.height.as_f32();
                let shown = |mid: f32| !off_screen(mid, mid, top, bottom);
                let bar = |window: &mut Window, f0: i64, f1: i64, mid: f32, h: f32, c: Hsla| {
                    let (a, z) = (x(f0), x(f1));
                    let w = (z - a).max(px(h.min(3.)));
                    let r = Bounds::new(point(a, y(mid) - px(h / 2.)), size(w, px(h)));
                    window.paint_quad(fill(r, c).corner_radii(px(h / 2.)));
                };
                for (gt, _) in &grid_paint {
                    let r = Bounds::new(point(x(*gt), b.origin.y), size(px(1.), b.size.height));
                    window.paint_quad(fill(r, pal.border.opacity(0.6)));
                }
                // Spawn and fork curves, then report curves back to the parent.
                let mids: HashMap<&ThreadId, f32> =
                    m.lanes.iter().map(|l| (&l.id, l.mid)).collect();
                for l in &m.lanes {
                    let (Some(p), Some(origin)) = (&l.parent, l.origin) else {
                        continue;
                    };
                    let Some(py) = mids.get(p) else {
                        continue;
                    };
                    if off_screen(*py, l.mid, top, bottom) {
                        continue;
                    }
                    let c = tone(&pal, l.provider);
                    let xc = x(l.created_at);
                    let mut path = PathBuilder::stroke(px(1.6));
                    if matches!(origin, ThreadOrigin::Fork | ThreadOrigin::Side) {
                        path = path.dash_array(&[px(5.), px(3.)]);
                    }
                    path.move_to(point(xc - px(14.), y(*py)));
                    path.cubic_bezier_to(
                        point(xc, y(l.mid)),
                        point(xc - px(4.), y(*py)),
                        point(xc - px(10.), y(l.mid)),
                    );
                    if let Ok(p) = path.build() {
                        window.paint_path(p, c.opacity(0.85));
                    }
                    let report = (origin == ThreadOrigin::Spawn)
                        .then(|| {
                            l.act
                                .as_ref()
                                .and_then(|a| a.turns.iter().rev().find_map(|t| t.finished_at))
                        })
                        .flatten();
                    if let Some(r) = report {
                        let xr = x(r);
                        let mut path = PathBuilder::stroke(px(1.3)).dash_array(&[px(2.), px(3.)]);
                        path.move_to(point(xr, y(l.mid)));
                        path.cubic_bezier_to(
                            point(xr + px(14.), y(*py)),
                            point(xr + px(10.), y(l.mid)),
                            point(xr + px(4.), y(*py)),
                        );
                        if let Ok(p) = path.build() {
                            window.paint_path(p, c.opacity(0.8));
                        }
                        let ring =
                            Bounds::new(point(xr + px(10.), y(*py) - px(4.)), size(px(8.), px(8.)));
                        window.paint_quad(quad(
                            ring,
                            px(4.),
                            pal.background,
                            px(1.6),
                            c,
                            BorderStyle::Solid,
                        ));
                    }
                }
                for l in &m.lanes {
                    let Some(a) = &l.act else {
                        continue;
                    };
                    if !shown(l.mid) {
                        continue;
                    }
                    let dim = if l.settled { 0.5 } else { 1. };
                    let c = tone(&pal, l.provider).opacity(dim);
                    let start = a.turns.first().map_or(l.created_at, |t| t.started_at).min(
                        if l.parent.is_some() {
                            l.created_at
                        } else {
                            i64::MAX
                        },
                    );
                    let end = if l.status != ThreadStatus::Idle {
                        now
                    } else {
                        a.turns
                            .iter()
                            .map(|t| t.finished_at.unwrap_or(now))
                            .chain(a.waits.iter().map(|w| w.ended_at.unwrap_or(now)))
                            .max()
                            .unwrap_or(now)
                    };
                    bar(window, start, end, l.mid, 1.5, c.opacity(0.45 * dim));
                    for w in &a.waits {
                        bar(
                            window,
                            w.started_at,
                            w.ended_at.unwrap_or(now),
                            l.mid,
                            6.,
                            pal.error.opacity(dim),
                        );
                    }
                    for t in &a.turns {
                        let col = if t.ok == Some(false) {
                            pal.error.opacity(dim)
                        } else {
                            c
                        };
                        bar(
                            window,
                            t.started_at,
                            t.finished_at.unwrap_or(now),
                            l.mid,
                            6.,
                            col,
                        );
                    }
                }
                let nx = Bounds::new(point(x(now), b.origin.y), size(px(1.5), b.size.height));
                window.paint_quad(fill(nx, pal.primary));
                for (i, bd) in beads.borrow().iter().enumerate() {
                    let l = &m.lanes[bd.lane];
                    if !shown(l.mid) {
                        continue;
                    }
                    let c = tone(&pal, l.provider).opacity(if l.settled { 0.5 } else { 1. });
                    let r = px(bd.r);
                    let many = bd.last > bd.first;
                    if many {
                        // A merged bead gets a halo.
                        let halo = Bounds::new(
                            point(bd.x - r - px(3.), bd.y - r - px(3.)),
                            size(r * 2. + px(6.), r * 2. + px(6.)),
                        );
                        window.paint_quad(quad(
                            halo,
                            r + px(3.),
                            transparent_black(),
                            px(1.5),
                            c.opacity(0.6),
                            BorderStyle::Solid,
                        ));
                    }
                    let edge = if hover == Some(i) {
                        pal.foreground
                    } else {
                        pal.background
                    };
                    let rect = Bounds::new(point(bd.x - r, bd.y - r), size(r * 2., r * 2.));
                    window.paint_quad(quad(rect, r, c, px(2.), edge, BorderStyle::Solid));
                }
            },
        )
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(LABELS))
        .right_0();

        // Hover card for the bead under the pointer.
        let card = hover
            .and_then(|i| self.overview.beads.borrow().get(i).cloned())
            .zip(self.overview.lanes_at.get())
            .and_then(|(bd, b)| {
                let l = model.lanes.get(bd.lane)?;
                let a = l.act.as_ref()?;
                // The beads are of the last drawing; the turns may be newer.
                let turns = a.turns.get(bd.first..=bd.last)?;
                Some(bead_card(&pal, l, a, turns, &bd, b, now))
            });

        let axis = div()
            .flex()
            .flex_none()
            .h(px(22.))
            .border_b_1()
            .border_color(pal.border)
            .child(div().w(px(LABELS)).flex_none())
            .child(
                div()
                    .relative()
                    .flex_1()
                    .h_full()
                    .text_size(px(crate::theme::text::XS))
                    .text_color(pal.muted_fg)
                    .children(grid.iter().map(|(t, label)| {
                        div()
                            .absolute()
                            .top(px(4.))
                            .left(relative(frac(*t)))
                            .ml(px(-18.))
                            .w(px(36.))
                            .flex()
                            .justify_center()
                            .child(label.clone())
                    }))
                    .when(now >= t0 && now <= t1, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(3.))
                                .left(relative(now_x))
                                .ml(px(-17.))
                                .px(px(5.))
                                .rounded_full()
                                .bg(pal.primary)
                                .text_color(pal.primary_fg)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("now"),
                        )
                    }),
            );

        let beads_hit = self.overview.beads.clone();
        let at = self.overview.lanes_at.clone();
        let hit = move |p: Point<Pixels>| -> Option<usize> {
            beads_hit.borrow().iter().position(|b| {
                (b.x - p.x).abs() <= px(b.r + 3.) && (b.y - p.y).abs() <= px(b.r + 3.)
            })
        };
        let hit2 = hit.clone();
        let at2 = at.clone();
        let content = div()
            .relative()
            .h(px(model.height))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(div().flex_none().h(px(before)))
                    .children(labels)
                    .child(div().flex_none().h(px(after))),
            )
            .child(painter)
            .children(card)
            .on_mouse_move(cx.listener(move |app, ev: &MouseMoveEvent, _, cx| {
                if let Some(Drag::Pan(x0, a, z)) = app.overview.drag {
                    if ev.pressed_button != Some(MouseButton::Left) {
                        app.overview.drag = None;
                        return;
                    }
                    let w = at.get().map_or(1., |b| b.size.width.as_f32()).max(1.);
                    let dt = ((ev.position.x.as_f32() - x0) / w * (z - a) as f32) as i64;
                    app.overview.panned = true;
                    app.overview.window = Some(clamp_window(a - dt, z - a, fit));
                    cx.notify();
                    return;
                }
                let h = hit(ev.position);
                if h != app.overview.hover {
                    app.overview.hover = h;
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |app, ev: &MouseDownEvent, window, cx| {
                    app.overview.panned = false;
                    if let Some(i) = hit2(ev.position) {
                        app.overview_bead_click(i, window, cx);
                        cx.stop_propagation();
                    } else if at2.get().is_some_and(|b| ev.position.x >= b.origin.x)
                        && app.overview.window.is_some()
                    {
                        let (a, z) = app.overview.window.unwrap_or((t0, t1));
                        app.overview.drag = Some(Drag::Pan(ev.position.x.as_f32(), a, z));
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|app, _, _, cx| {
                    if app.overview.drag.take().is_some() {
                        cx.notify();
                    }
                }),
            );
        let at3 = self.overview.lanes_at.clone();
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(axis)
            .child(
                div()
                    .id("ov-lanes")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.overview.scroll)
                    .on_scroll(cx.listener(move |app, ev: &ScrollEvent, _, cx| {
                        let d = ev.delta.pixel_delta(px(20.));
                        let b = at3.get();
                        let w = b.map_or(1., |b| b.size.width.as_f32()).max(1.);
                        let cur = app.overview.window.unwrap_or(fit);
                        if ev.modifiers.control || ev.modifiers.platform {
                            // Zoom about the time under the pointer.
                            let fx = b.map_or(0.5, |b| {
                                ((ev.position.x - b.origin.x).as_f32() / w).clamp(0., 1.)
                            });
                            let at = cur.0 + ((cur.1 - cur.0) as f32 * fx) as i64;
                            let factor = 1.0015f64.powf(-d.y.as_f32() as f64);
                            app.overview.window = zoom(cur, at, factor, fit);
                            cx.stop_propagation();
                            cx.notify();
                        } else if (ev.modifiers.shift || d.x.abs() > d.y.abs())
                            && app.overview.window.is_some()
                        {
                            let dx = if ev.modifiers.shift { d.y } else { d.x };
                            let dt = (dx.as_f32() / w * (cur.1 - cur.0) as f32) as i64;
                            app.overview.window =
                                Some(clamp_window(cur.0 - dt, cur.1 - cur.0, fit));
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .child(content),
            )
            .into_any_element()
    }

    /// One turn opens in its thread with its diff; a merged bead zooms in on its turns.
    fn overview_bead_click(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bd) = self.overview.beads.borrow().get(i).cloned() else {
            return;
        };
        let Some(model) = self.overview.model.clone() else {
            return;
        };
        let Some(l) = model.lanes.get(bd.lane) else {
            return;
        };
        let Some(a) = &l.act else {
            return;
        };
        let now = now_ms();
        let Some(turns) = a.turns.get(bd.first..=bd.last) else {
            return;
        };
        if let [first, .., last] = turns {
            let from = first.started_at;
            let to = last.finished_at.unwrap_or(now);
            let pad = ((to - from) / 6).max(MIN);
            let since = self.overview.span.since(now);
            let fit = (since.min(from - pad), now + HOUR);
            let span = (to - from + 2 * pad).max(MIN_SPAN);
            self.overview.window = Some(clamp_window(from - pad, span, fit));
            self.overview.hover = None;
            cx.notify();
            return;
        }
        let (id, turn_id): (ThreadId, TurnId) = (l.id.clone(), turns[0].turn_id.clone());
        self.overview.hover = None;
        self.select(id.clone(), window, cx);
        self.observe_pick(id, turn_id, cx);
    }

    fn breakdown_lens(
        &self,
        pal: &Palette,
        model: &Model,
        now: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let measure = self.overview.measure;
        let value = |a: Option<&ThreadActivity>| {
            a.map_or(0., |a| {
                let s = sums(a, now);
                match measure {
                    Measure::Cost => s.cost,
                    Measure::Tokens => s.tokens as f64,
                    Measure::Time => s.work as f64,
                }
            })
        };
        let fmt = move |v: f64| match measure {
            Measure::Cost => money(v),
            Measure::Tokens => crate::tokens(v as u64),
            Measure::Time => span_text(v as i64),
        };
        // A tree per band, from the depth-first lanes.
        struct Node {
            id: Option<ThreadId>,
            label: String,
            provider: Option<Provider>,
            own: f64,
            total: f64,
            kids: Vec<Node>,
        }
        /// Push `n` at `level` (the band is level 0): close what is at that level or deeper.
        fn push(stack: &mut Vec<Node>, level: usize, n: Node) {
            while stack.len() > level {
                let done = stack.pop().expect("a node");
                stack.last_mut().expect("a parent").kids.push(done);
            }
            stack.push(n);
        }
        fn close(mut stack: Vec<Node>) -> Node {
            while stack.len() > 1 {
                let done = stack.pop().expect("a node");
                stack.last_mut().expect("a parent").kids.push(done);
            }
            stack.pop().expect("a root")
        }
        fn total(n: &mut Node) -> f64 {
            n.total = n.own + n.kids.iter_mut().map(total).sum::<f64>();
            n.kids.retain(|k| k.total > 0.);
            n.kids.sort_by(|a, b| {
                b.total
                    .partial_cmp(&a.total)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            n.total
        }
        let mut bands: Vec<Node> = Vec::new();
        let mut stack: Vec<Node> = Vec::new();
        for row in &model.rows {
            match row {
                Row::Band(name) => {
                    if !stack.is_empty() {
                        bands.push(close(std::mem::take(&mut stack)));
                    }
                    stack.push(Node {
                        id: None,
                        label: name.clone(),
                        provider: None,
                        own: 0.,
                        total: 0.,
                        kids: Vec::new(),
                    });
                }
                Row::Lane(i) => {
                    let l = &model.lanes[*i];
                    push(
                        &mut stack,
                        l.depth + 1,
                        Node {
                            id: Some(l.id.clone()),
                            label: l.title.clone(),
                            provider: Some(l.provider),
                            own: value(l.act.as_ref()),
                            total: 0.,
                            kids: Vec::new(),
                        },
                    );
                }
            }
        }
        if !stack.is_empty() {
            bands.push(close(stack));
        }
        let mut root = Node {
            id: None,
            label: String::new(),
            provider: None,
            own: 0.,
            total: 0.,
            kids: bands,
        };
        let sum = total(&mut root);
        if sum <= 0. {
            return div()
                .p_4()
                .text_color(pal.muted_fg)
                .text_size(px(crate::theme::text::MD))
                .child("Nothing to size by here: no harness reported this. Try Tokens or Time.")
                .into_any_element();
        }
        let selected = self.selected.clone();
        fn cell(
            pal: &Palette,
            n: &Node,
            depth: usize,
            sum: f64,
            fmt: &dyn Fn(f64) -> String,
            selected: &Option<ThreadId>,
            cx: &mut Context<BunshnApp>,
        ) -> AnyElement {
            let c = n.provider.map_or(pal.muted_fg, |p| tone(pal, p));
            let on = n.id.is_some() && n.id == *selected;
            let label = div()
                .id(SharedString::from(format!(
                    "bd-{}-{}",
                    depth,
                    n.id.as_ref().map_or(n.label.as_str(), |i| i.0.as_str())
                )))
                .flex_none()
                .w(px(if depth == 0 { 150. } else { 190. }))
                .h_full()
                .p(px(1.))
                .child(
                    div()
                        .size_full()
                        .overflow_hidden()
                        .rounded(px(5.))
                        .px(px(8.))
                        .py(px(5.))
                        .bg(c.opacity(if on { 0.45 } else { 0.18 }))
                        .when(on, |d| d.border_1().border_color(c))
                        .text_size(px(crate::theme::text::SM))
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(n.label.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(crate::theme::text::XS))
                                .text_color(pal.muted_fg)
                                .child(format!("{} · {:.0}%", fmt(n.total), n.total / sum * 100.)),
                        ),
                )
                .tooltip(crate::panel::tip(format!("{}\n{}", n.label, fmt(n.total))))
                .when_some(n.id.clone(), |d, id| {
                    d.cursor_pointer().on_click(
                        cx.listener(move |app, _, window, cx| app.select(id.clone(), window, cx)),
                    )
                });
            let mut kids = div().flex().flex_col().flex_1().min_w_0().h_full();
            for k in &n.kids {
                kids = kids.child(
                    div()
                        .flex()
                        .w_full()
                        .h(relative((k.total / n.total) as f32))
                        .child(cell(pal, k, depth + 1, sum, fmt, selected, cx)),
                );
            }
            div()
                .flex()
                .size_full()
                .child(label)
                .when(!n.kids.is_empty(), |d| d.child(kids))
                .into_any_element()
        }
        let mut col = div().flex().flex_col().size_full();
        for b in &root.kids {
            col = col.child(
                div()
                    .flex()
                    .w_full()
                    .h(relative((b.total / sum) as f32))
                    .child(cell(pal, b, 0, sum, &fmt, &selected, cx)),
            );
        }
        div().size_full().p_3().child(col).into_any_element()
    }

    /// Things worth a look, each leading to its thread.
    fn overview_notes(
        &self,
        pal: &Palette,
        model: &Model,
        now: i64,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut notes: Vec<(String, ThreadId)> = Vec::new();
        let lanes: Vec<(&Lane, Sums)> = model
            .lanes
            .iter()
            .filter_map(|l| l.act.as_ref().map(|a| (l, sums(a, now))))
            .collect();
        for (l, _) in &lanes {
            if l.status == ThreadStatus::NeedsYou
                && let Some(w) = l
                    .act
                    .as_ref()
                    .and_then(|a| a.waits.iter().find(|w| w.ended_at.is_none()))
            {
                notes.push((
                    format!(
                        "{} has waited {} for you",
                        l.title,
                        span_text(now - w.started_at)
                    ),
                    l.id.clone(),
                ));
            }
        }
        let total: f64 = lanes.iter().map(|(_, s)| s.cost).sum();
        if let Some((l, s)) = lanes.iter().max_by(|a, b| {
            a.1.cost
                .partial_cmp(&b.1.cost)
                .unwrap_or(std::cmp::Ordering::Equal)
        }) && s.cost > 0.
            && lanes.len() > 1
        {
            notes.push((
                format!(
                    "{} cost the most: {} ({:.0}%)",
                    l.title,
                    money(s.cost),
                    s.cost / total.max(1e-9) * 100.
                ),
                l.id.clone(),
            ));
        }
        if let Some((l, s)) = lanes.iter().max_by_key(|(_, s)| s.wait)
            && s.wait >= 5 * MIN
        {
            notes.push((
                format!(
                    "{} spent {} blocked on approvals",
                    l.title,
                    span_text(s.wait)
                ),
                l.id.clone(),
            ));
        }
        for (l, _) in &lanes {
            if l.worktree && l.pr.is_none() && l.settled {
                notes.push((
                    format!("{} is settled with an unmerged worktree", l.title),
                    l.id.clone(),
                ));
            }
        }
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .h(px(40.))
            .px_4()
            .border_t_1()
            .border_color(pal.border)
            .when(notes.is_empty(), |d| {
                d.child(
                    div()
                        .text_size(px(crate::theme::text::SM))
                        .text_color(pal.muted_fg)
                        .child("Nothing needs a look."),
                )
            })
            .child(
                div()
                    .id("ov-notes")
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.))
                    .overflow_x_scroll()
                    .children(notes.into_iter().enumerate().map(|(i, (text, id))| {
                        div()
                            .id(("ov-note", i))
                            .flex_none()
                            .px(px(10.))
                            .py(px(3.))
                            .rounded_full()
                            .border_1()
                            .border_color(pal.border)
                            .bg(pal.card)
                            .text_size(px(crate::theme::text::SM))
                            .cursor_pointer()
                            .hover(|s| s.bg(pal.accent))
                            .child(text)
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.select(id.clone(), window, cx)
                            }))
                    })),
            )
    }

    /// The summary of the turn picked on the lanes, above the thread's own numbers.
    fn picked_turn(
        &self,
        pal: &Palette,
        t: &Thread,
        model: &Model,
        now: i64,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let pick = self.observe.pick.as_ref().filter(|p| p.thread == t.id)?;
        let act = model.lane(&t.id)?.act.as_ref()?;
        let i = act.turns.iter().position(|x| x.turn_id == pick.turn)?;
        let turn = &act.turns[i];
        let ms = turn.finished_at.unwrap_or(now) - turn.started_at;
        let cost = turn.usage.as_ref().map(|u| money(u.cost_usd));
        let (id, turn_id) = (t.id.clone(), turn.turn_id.clone());
        let checkpoint = turn.has_checkpoint;
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .pb(px(12.))
                .border_b_1()
                .border_color(pal.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                // Of the period on show: the lanes begin no earlier.
                                .child("Turn"),
                        )
                        .child(
                            Button::new("ov-pick-close")
                                .ghost()
                                .xsmall()
                                .icon(icon("x"))
                                .on_click(cx.listener(|app, _, _, cx| {
                                    app.observe.pick = None;
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(tile(pal, "Time", span_text(ms), None))
                        .children(cost.map(|c| tile(pal, "Cost", c, None))),
                )
                .children(self.observe_picked(pal, turn.started_at))
                .when(checkpoint, |d| {
                    d.child(
                        div().flex().child(
                            Button::new("ov-changes").small().label("Changes").on_click(
                                cx.listener(move |app, _, window, cx| {
                                    app.open_thread(id.clone(), window, cx);
                                    app.open_diff_turn(Some(turn_id.clone()), window, cx);
                                }),
                            ),
                        ),
                    )
                }),
        )
    }

    /// The chat at the message that began this turn.
    fn turn_in_chat(
        &mut self,
        thread: ThreadId,
        turn: Option<TurnId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(turn) = turn else {
            return self.open_thread(thread, window, cx);
        };
        if !self.observe_able(&thread) {
            return self.open_thread(thread, window, cx);
        }
        let ask = Request::GetFigures {
            thread_id: thread.clone(),
            subs: false,
            turn: None,
        };
        self.request_in(ask, window, cx, move |app, reply, window, cx| {
            let Some(Ok(Response::Figures(f))) = reply else {
                return app.open_thread(thread, window, cx);
            };
            let found = f.turns.iter().find(|t| t.turn_id == turn);
            app.show_in_chat(thread, found.and_then(|t| t.message), None, window, cx);
        });
    }

    fn overview_inspector(
        &self,
        pal: &Palette,
        model: &Model,
        now: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shell = div()
            .id("ov-inspector")
            .flex_none()
            .w(px(INSPECTOR))
            .h_full()
            .overflow_y_scroll()
            .border_l_1()
            .border_color(pal.border)
            .bg(pal.sidebar);
        let Some(t) = self.selected_thread() else {
            return shell
                .p_4()
                .text_color(pal.muted_fg)
                .text_size(px(crate::theme::text::MD))
                .child("No thread selected")
                .into_any_element();
        };
        let act = model.lane(&t.id).and_then(|l| l.act.as_ref());
        let s = act.map(|a| sums(a, now)).unwrap_or_default();
        let mut crumbs = Vec::new();
        let mut cur = t.parent_id.as_ref();
        while let Some(id) = cur {
            let Some(p) = self.threads.iter().find(|x| &x.id == id) else {
                break;
            };
            crumbs.push(p.title.clone());
            cur = p.parent_id.as_ref();
        }
        // A project's default thread carries the project's name: do not say it twice.
        if let Some(p) = self.project(self.joined.lead(&t.project_id))
            && p.name != t.title
        {
            crumbs.push(p.name.clone());
        }
        crumbs.reverse();
        crumbs.dedup();
        // A deep trail keeps its ends: the project and the nearest parent.
        if crumbs.len() > 2 {
            crumbs.splice(1..crumbs.len() - 1, ["…".to_string()]);
        }
        let name = || {
            div()
                .min_w_0()
                .max_w_full()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(t.title.clone())
        };
        let c = tone(pal, t.provider);
        let tag = |text: String, col: Option<Hsla>| {
            div()
                .px(px(7.))
                .py(px(2.))
                .rounded(px(5.))
                .bg(pal.accent)
                .text_size(px(crate::theme::text::XS))
                .text_color(col.unwrap_or(pal.muted_fg))
                .child(text)
        };
        let status = match (t.status, t.settled_at) {
            (ThreadStatus::Working, _) => Some(("Working", pal.primary)),
            (ThreadStatus::NeedsYou, _) => Some(("Needs you", pal.error_fg)),
            (_, Some(_)) => Some(("Settled", pal.success)),
            // Idle is the normal state: no tag.
            _ => None,
        };
        let mut tags = vec![tag(
            format!(
                "{}{}",
                crate::providers::label(t.provider),
                t.model
                    .as_ref()
                    .map(|m| format!(" · {m}"))
                    .unwrap_or_default()
            ),
            None,
        )];
        tags.extend(status.map(|(text, colour)| tag(text.into(), Some(colour))));
        if let Workspace::Worktree { branch, .. } = &t.workspace {
            tags.push(tag(format!("worktree {branch}"), None));
        }
        if let Some(pr) = &t.pr {
            tags.push(tag(
                pr.number.map_or("PR".into(), |n| format!("PR #{n}")),
                None,
            ));
        }
        if let Some(o) = t.origin {
            tags.push(tag(
                match o {
                    ThreadOrigin::Fork => "fork",
                    ThreadOrigin::Spawn => "spawned",
                    ThreadOrigin::Agent => "started by an agent",
                    ThreadOrigin::Side => "side chat",
                }
                .into(),
                None,
            ));
        }
        let wall = act
            .and_then(|a| {
                let start = a.turns.first()?.started_at;
                let end = a.turns.iter().map(|t| t.finished_at.unwrap_or(now)).max()?;
                Some(end - start)
            })
            .unwrap_or(0);
        let stat = |v: String, l: &str, col: Option<Hsla>| {
            div()
                .flex()
                .flex_col()
                .p(px(8.))
                .rounded(px(7.))
                .border_1()
                .border_color(pal.border)
                .bg(pal.background)
                .child(
                    div()
                        .text_size(px(crate::theme::text::LG))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(col.unwrap_or(pal.foreground))
                        .child(v),
                )
                .child(
                    div()
                        .text_size(px(crate::theme::text::XS))
                        .text_color(pal.muted_fg)
                        .child(l.to_owned()),
                )
        };
        let grid = div()
            .grid()
            .grid_cols(3)
            .gap(px(6.))
            .child(stat(s.turns.to_string(), "turns", None))
            .when(wall >= 1000, |d| {
                d.child(stat(span_text(wall), "wall time", None))
            })
            .when(s.wait >= 1000, |d| {
                d.child(stat(
                    span_text(s.wait),
                    "waiting on you",
                    Some(pal.error_fg),
                ))
            })
            .child(stat(crate::tokens(s.tokens), "tokens", None))
            .when(s.cost >= 0.005, |d| {
                d.child(stat(money(s.cost), "cost", None))
            })
            .when(s.files > 0, |d| {
                d.child(stat(s.files.to_string(), "files", None))
            });

        let context = act
            .and_then(|a| a.turns.iter().rev().find_map(|t| t.usage.as_ref()))
            .and_then(|u| Some((u.context_used?, u.context_window?)))
            .map(|(used, win)| {
                section(
                    pal,
                    &format!("Context · {} / {}", crate::tokens(used), crate::tokens(win)),
                    div()
                        .h(px(6.))
                        .w_full()
                        .rounded_full()
                        .bg(pal.border)
                        .child(
                            div()
                                .h_full()
                                .w(relative((used as f32 / win.max(1) as f32).min(1.)))
                                .rounded_full()
                                .bg(c),
                        ),
                )
            });
        let turns = act.map(|a| {
            let longest = a
                .turns
                .iter()
                .map(|t| t.finished_at.unwrap_or(now) - t.started_at)
                .max()
                .unwrap_or(1)
                .max(1);
            section(
                pal,
                "Turns",
                div().flex().flex_col().gap(px(5.)).children(
                    a.turns.iter().enumerate().rev().take(12).map(|(i, turn)| {
                        let d = turn.finished_at.unwrap_or(now) - turn.started_at;
                        let waited = waited_in(a, turn, now);
                        let wf = (waited as f32 / d.max(1) as f32).min(1.);
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .text_size(px(crate::theme::text::SM))
                            .child(
                                div()
                                    .w(px(20.))
                                    .flex_none()
                                    .text_color(pal.muted_fg)
                                    .child((i + 1).to_string()),
                            )
                            .child(
                                div().flex_1().h(px(6.)).child(
                                    div()
                                        .flex()
                                        .h_full()
                                        .w(relative(d as f32 / longest as f32))
                                        .min_w(px(3.))
                                        .rounded_full()
                                        .overflow_hidden()
                                        .bg(if turn.ok == Some(false) { pal.error } else { c })
                                        .child(div().h_full().w(relative(wf)).bg(pal.error)),
                                ),
                            )
                            .child(
                                div()
                                    .w(px(52.))
                                    .flex_none()
                                    .text_color(pal.muted_fg)
                                    .child(span_text(d)),
                            )
                            .child(div().w(px(44.)).flex_none().text_color(pal.muted_fg).child(
                                turn.usage.as_ref().map_or(String::new(), |u| {
                                    crate::tokens(u.input_tokens + u.output_tokens)
                                }),
                            ))
                    }),
                ),
            )
        });
        let picked = self.picked_turn(pal, t, model, now, cx);
        let id = t.id.clone();
        let settled = t.settled_at.is_some();
        let can_settle = t.status == ThreadStatus::Idle;
        let actions = div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .child(
                Button::new("ov-open")
                    .label("Open the thread")
                    .primary()
                    .small()
                    .on_click(cx.listener({
                        let id = id.clone();
                        move |app, _, window, cx| app.observe_thread(id.clone(), None, window, cx)
                    })),
            )
            .child(
                Button::new("ov-chat")
                    .label("In the chat")
                    .small()
                    .on_click(cx.listener({
                        let id = id.clone();
                        move |app, _, window, cx| {
                            let turn = app.observe.pick.as_ref().filter(|p| p.thread == id);
                            let turn = turn.map(|p| p.turn.clone());
                            app.turn_in_chat(id.clone(), turn, window, cx)
                        }
                    })),
            )
            .when(can_settle, |d| {
                d.child(
                    Button::new("ov-settle")
                        .label(if settled { "Reopen" } else { "Settle" })
                        .small()
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.settle(id.clone(), !settled, window, cx)
                        })),
                )
            });
        // With a turn picked the buttons stand under it, where they are seen.
        let (picked, actions) = match picked {
            Some(picked) => (Some(picked.child(actions)), None),
            None => (None, Some(actions)),
        };
        shell
            .flex()
            .flex_col()
            .gap(px(14.))
            .p_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    // Where the thread sits (project, parent threads), then its name.
                    // A long trail pushes the name onto the next line.
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_x(px(8.))
                            .text_size(px(crate::theme::text::XL))
                            .child(
                                div()
                                    .max_w_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        icon(crate::providers::glyph(t.provider))
                                            .with_size(Size::Size(px(crate::theme::glyph::MD)))
                                            .text_color(c),
                                    )
                                    .child(if crumbs.is_empty() {
                                        name()
                                    } else {
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(pal.muted_fg)
                                            .child(format!("{} ›", crumbs.join(" › ")))
                                    }),
                            )
                            .when(!crumbs.is_empty(), |d| d.child(name())),
                    )
                    .child(div().flex().flex_wrap().gap(px(5.)).children(tags)),
            )
            .children(picked)
            .child(grid)
            .children(context)
            .children(turns)
            .children(actions)
            .into_any_element()
    }
}

/// Approval time inside a turn.
fn waited_in(a: &ThreadActivity, turn: &bunshn_protocol::TurnInfo, now: i64) -> i64 {
    a.waits
        .iter()
        .filter(|w| {
            w.started_at >= turn.started_at && turn.finished_at.is_none_or(|f| w.started_at <= f)
        })
        .map(|w| w.ended_at.unwrap_or(now) - w.started_at)
        .sum()
}

fn size_bead((mut b, v): (Bead, f64), max: f64) -> Bead {
    b.r = (3.5 + 5.5 * (v / max).sqrt() as f32).min(10.);
    b
}

/// The card shown over a hovered bead, which stands for `turns`.
fn bead_card(
    pal: &Palette,
    l: &Lane,
    a: &ThreadActivity,
    turns: &[bunshn_protocol::TurnInfo],
    bd: &Bead,
    at: Bounds<Pixels>,
    now: i64,
) -> AnyElement {
    let first = &turns[0];
    let end = turns
        .iter()
        .map(|t| t.finished_at.unwrap_or(now))
        .max()
        .unwrap_or(now);
    let tokens: u64 = turns
        .iter()
        .filter_map(|t| t.usage.as_ref())
        .map(|u| u.input_tokens + u.output_tokens)
        .sum();
    let cost: f64 = turns
        .iter()
        .filter_map(|t| t.usage.as_ref())
        .map(|u| u.cost_usd)
        .sum();
    let files: u32 = turns.iter().map(|t| t.files_changed).sum();
    let waited: i64 = turns.iter().map(|t| waited_in(a, t, now)).sum();
    let clock = crate::timeline::clock_time(first.started_at, chrono::Local::now());
    let title = if turns.len() == 1 {
        format!(
            "Turn {} · {clock} · {}",
            bd.first + 1,
            span_text(end - first.started_at)
        )
    } else {
        format!(
            "Turns {}–{} · from {clock} · {}",
            bd.first + 1,
            bd.last + 1,
            span_text(end - first.started_at)
        )
    };
    let line = |t: String, c: Hsla| {
        div()
            .text_size(px(crate::theme::text::SM))
            .text_color(c)
            .child(t)
    };
    let x = bd.x - at.origin.x + px(LABELS);
    let y = bd.y - at.origin.y;
    // Flip to the left near the right edge.
    let left = if (bd.x - at.origin.x) > at.size.width - px(260.) {
        x - px(266.)
    } else {
        x + px(14.)
    };
    div()
        .absolute()
        .left(left)
        .top(y + px(12.))
        .w(px(252.))
        .p(px(10.))
        .rounded(px(8.))
        .bg(pal.popover)
        .border_1()
        .border_color(pal.border)
        .shadow_md()
        .flex()
        .flex_col()
        .gap(px(3.))
        .child(
            div()
                .text_size(px(crate::theme::text::SM))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(line(l.title.clone(), pal.muted_fg))
        .child(line(
            format!(
                "{} tokens · {} · {files} files",
                crate::tokens(tokens),
                money(cost)
            ),
            pal.muted_fg,
        ))
        .when(waited > 0, |d| {
            d.child(line(
                format!("Waited {} on you", span_text(waited)),
                pal.error_fg,
            ))
        })
        .when(first.finished_at.is_none(), |d| {
            d.child(line("Running".into(), pal.primary))
        })
        .child(line(
            if turns.len() == 1 {
                if first.has_checkpoint {
                    "Click to open the thread at this turn's diff"
                } else {
                    "Click to open the thread"
                }
            } else {
                "Click to zoom in"
            }
            .into(),
            pal.muted_fg,
        ))
        .into_any_element()
}

/// One thread's name on the left of its lane; the lane itself is painted.
fn lane_row(
    pal: &Palette,
    ix: usize,
    l: &Lane,
    selected: bool,
    tails: bool,
    now: i64,
    cx: &mut Context<BunshnApp>,
) -> AnyElement {
    let c = tone(pal, l.provider);
    let slim = l.act.is_none();
    let dot = match l.status {
        ThreadStatus::Working => Some(pal.primary),
        ThreadStatus::NeedsYou => Some(pal.error_fg),
        ThreadStatus::Idle => None,
    };
    // What follows the lane's end: live state, else its PR.
    let tail = match l.status {
        ThreadStatus::NeedsYou => Some((
            format!(
                "needs you{}",
                l.act
                    .as_ref()
                    .and_then(|a| a.waits.iter().find(|w| w.ended_at.is_none()))
                    .map(|w| format!(" · {}", span_text(now - w.started_at)))
                    .unwrap_or_default()
            ),
            pal.error_fg,
        )),
        ThreadStatus::Working => Some(("working".to_owned(), c)),
        ThreadStatus::Idle => l.pr.map(|n| (format!("PR #{n}"), pal.muted_fg)),
    };
    let id = l.id.clone();
    div()
        .id(("ov-lane", ix))
        .flex()
        .items_center()
        .h(px(l.h))
        .cursor_pointer()
        .when(selected, |d| d.bg(pal.accent.opacity(0.5)))
        .hover(|s| s.bg(pal.accent.opacity(0.3)))
        .when(l.settled && !selected, |d| d.opacity(0.55))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .flex_none()
                .w(px(LABELS))
                .h_full()
                .pl(px(14. + 14. * l.depth.min(3) as f32))
                .pr_2()
                .text_size(px(if slim {
                    crate::theme::text::SM
                } else {
                    crate::theme::text::MD
                }))
                .when(slim, |d| d.text_color(pal.muted_fg))
                .child(
                    icon(crate::providers::glyph(l.provider))
                        .with_size(Size::Size(px(if slim {
                            crate::theme::glyph::SM
                        } else {
                            crate::theme::glyph::MD
                        })))
                        .text_color(if slim { pal.muted_fg } else { c }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .when(l.depth == 0 && !slim, |d| d.font_weight(FontWeight::MEDIUM))
                        .child(l.title.clone()),
                )
                .children(l.host.as_deref().map(|h| crate::sidebar::tag(pal, h)))
                .when_some(dot, |d, col| {
                    d.child(div().flex_none().size(px(7.)).rounded_full().bg(col))
                }),
        )
        .child(
            div()
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .justify_end()
                .pr_2()
                .when_some(tail.filter(|_| tails), |d, (label, col)| {
                    d.child(
                        div()
                            .text_size(px(crate::theme::text::XS))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(col)
                            .child(label),
                    )
                }),
        )
        .on_click(cx.listener(move |app, _, window, cx| {
            if !app.overview.panned {
                app.select(id.clone(), window, cx)
            }
        }))
        .into_any_element()
}

fn workload_lens(
    pal: &Palette,
    acts: &[(Provider, &ThreadActivity)],
    frac: impl Fn(i64) -> f32 + Copy + 'static,
    t0: i64,
    t1: i64,
    now: i64,
) -> AnyElement {
    let l = load(acts, t0, t1, now, 240);
    let peak = l
        .working
        .iter()
        .map(|b| b.iter().sum::<u16>())
        .max()
        .unwrap_or(0);
    let peak_wait = l.waiting.iter().copied().max().unwrap_or(0);
    let legend = div()
        .flex()
        .flex_wrap()
        .gap(px(14.))
        .text_size(px(crate::theme::text::XS))
        .text_color(pal.muted_fg)
        .children(
            PROVIDERS
                .map(|p| (crate::providers::label(p), tone(pal, p)))
                .into_iter()
                .chain([("Waiting on you", pal.error)])
                .map(|(name, c)| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .child(div().size(px(9.)).rounded(px(2.)).bg(c))
                        .child(name)
                }),
        )
        .child(div().flex_1())
        .child(format!(
            "Peak {peak} working at once · peak {peak_wait} waiting on you"
        ));
    let grid = ticks(t0, t1);
    div()
        .flex()
        .flex_col()
        .size_full()
        .gap_3()
        .p_4()
        .child(legend)
        .child(
            div()
                .relative()
                .flex_1()
                .min_h(px(160.))
                .child(workload_chart(pal, l, 0., true))
                .children(grid.iter().map(|(t, label)| {
                    div()
                        .absolute()
                        .bottom(px(-18.))
                        .left(relative(frac(*t)))
                        .ml(px(-18.))
                        .w(px(36.))
                        .flex()
                        .justify_center()
                        .text_size(px(crate::theme::text::XS))
                        .text_color(pal.muted_fg)
                        .child(label.clone())
                })),
        )
        .child(div().h(px(14.)))
        .into_any_element()
}

/// Agents working (stacked by harness, above the line) and threads waiting on you (below),
/// over time, as filled areas. `height` 0 fills the parent.
fn workload_chart(pal: &Palette, l: Load, height: f32, big: bool) -> AnyElement {
    let colours = PROVIDERS.map(|p| tone(pal, p));
    let (error, border) = (pal.error, pal.border);
    let top = l
        .working
        .iter()
        .map(|b| b.iter().sum::<u16>())
        .max()
        .unwrap_or(0)
        .max(if big { 4 } else { 2 }) as f32;
    let bottom = l.waiting.iter().copied().max().unwrap_or(0).max(1) as f32;
    canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            let n = l.waiting.len().max(1);
            let w = b.size.width / n as f32;
            let h = b.size.height.as_f32();
            let base = h * if big { 0.72 } else { 0.7 };
            let up = base / top;
            let down = (h - base) / bottom;
            let line = Bounds::new(
                point(b.origin.x, b.origin.y + px(base)),
                size(b.size.width, px(1.)),
            );
            window.paint_quad(fill(line, border));
            // One closed step outline per band, so the areas read as solid.
            let area = |window: &mut Window,
                        lo: &dyn Fn(usize) -> f32,
                        hi: &dyn Fn(usize) -> f32,
                        c: Hsla| {
                let mut p = PathBuilder::fill();
                p.move_to(point(b.origin.x, b.origin.y + px(lo(0))));
                for i in 0..n {
                    let x0 = b.origin.x + w * i as f32;
                    p.line_to(point(x0, b.origin.y + px(hi(i))));
                    p.line_to(point(x0 + w, b.origin.y + px(hi(i))));
                }
                for i in (0..n).rev() {
                    let x0 = b.origin.x + w * i as f32;
                    p.line_to(point(x0 + w, b.origin.y + px(lo(i))));
                    p.line_to(point(x0, b.origin.y + px(lo(i))));
                }
                p.close();
                if let Ok(path) = p.build() {
                    window.paint_path(path, c);
                }
            };
            let below =
                |i: usize, k: usize| -> f32 { l.working[i][..k].iter().map(|c| *c as f32).sum() };
            for (k, c) in colours.iter().enumerate() {
                if l.working.iter().all(|s| s[k] == 0) {
                    continue;
                }
                area(
                    window,
                    &|i| base - up * below(i, k),
                    &|i| base - up * below(i, k + 1),
                    c.opacity(0.8),
                );
            }
            if l.waiting.iter().any(|v| *v > 0) {
                area(
                    window,
                    &|_| base + 1.,
                    &|i| base + 1. + down * l.waiting[i] as f32,
                    error.opacity(0.8),
                );
            }
        },
    )
    .when(height > 0., |c| c.w_full().h(px(height)))
    .when(height <= 0., |c| c.size_full())
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bunshn_protocol::{TurnId, TurnInfo, Wait};

    pub(super) fn turn(start: i64, end: Option<i64>) -> TurnInfo {
        TurnInfo {
            turn_id: TurnId("t".into()),
            thread_id: ThreadId("a".into()),
            started_at: start,
            finished_at: end,
            ok: end.map(|_| true),
            has_checkpoint: false,
            reverted: false,
            files_changed: 0,
            additions: 0,
            deletions: 0,
            usage: None,
        }
    }

    #[core::prelude::v1::test]
    fn load_counts_overlaps_and_stops_at_now() {
        let a = ThreadActivity {
            thread_id: ThreadId("a".into()),
            turns: vec![turn(0, Some(50)), turn(60, None)],
            waits: vec![Wait {
                started_at: 20,
                ended_at: Some(40),
            }],
        };
        let b = ThreadActivity {
            thread_id: ThreadId("b".into()),
            turns: vec![turn(10, Some(30))],
            waits: vec![],
        };
        let acts = [(Provider::ClaudeCode, &a), (Provider::Codex, &b)];
        let l = load(&acts, 0, 100, 80, 10);
        assert_eq!(l.working[1], [1, 1, 0, 0, 0]);
        assert_eq!(l.working[4], [1, 0, 0, 0, 0]);
        assert_eq!(l.waiting[2], 1);
        assert_eq!(l.waiting[5], 0);
        // A running turn runs to now and no further.
        assert_eq!(l.working[8], [1, 0, 0, 0, 0]);
        assert_eq!(l.working[9], [0, 0, 0, 0, 0]);
        // Zoomed in, turns outside the window do not pile up at its edges.
        let z = load(&acts, 0, 25, 80, 5);
        assert_eq!(z.working[4], [1, 1, 0, 0, 0]);
        assert_eq!(z.working[0], [1, 0, 0, 0, 0]);
        // The server's clock can be ahead of this one.
        let ahead = ThreadActivity {
            thread_id: ThreadId("a".into()),
            turns: vec![turn(90, None), turn(95, Some(99))],
            waits: vec![Wait {
                started_at: 92,
                ended_at: None,
            }],
        };
        let l = load(&[(Provider::ClaudeCode, &ahead)], 0, 100, 60, 10);
        assert!(l.working.iter().all(|b| *b == [0; PROVIDERS.len()]));
    }

    #[core::prelude::v1::test]
    fn only_the_rows_and_curves_in_view_are_drawn() {
        let rows = |top, bottom| visible_rows([28., 34., 22., 34.].into_iter(), top, bottom);
        assert_eq!(rows(0., 500.), (0..4, 0., 0.));
        assert_eq!(rows(30., 70.), (1..3, 28., 34.));
        assert_eq!(rows(0., 28.), (0..1, 0., 90.));
        assert_eq!(rows(500., 600.), (4..4, 118., 0.));
        // A curve is left out only with both ends off the same side.
        assert!(off_screen(10., 40., 200., 400.));
        assert!(off_screen(500., 900., 200., 400.));
        assert!(!off_screen(10., 900., 200., 400.));
        assert!(!off_screen(10., 300., 200., 400.));
    }

    /// The Workload chart holds one band for each of `PROVIDERS` (a fifth harness once crashed
    /// it; the large-week test draws them all). A new harness does not compile here until it
    /// has its place there.
    #[core::prelude::v1::test]
    fn every_harness_has_its_band() {
        for (i, p) in PROVIDERS.into_iter().enumerate() {
            let at = match p {
                Provider::ClaudeCode => 0,
                Provider::Codex => 1,
                Provider::OpenCode => 2,
                Provider::Grok => 3,
                Provider::Antigravity => 4,
            };
            assert_eq!(at, i);
        }
    }

    #[core::prelude::v1::test]
    fn ticks_stay_inside_and_few() {
        let t = ticks(0, 6 * HOUR);
        assert!(!t.is_empty() && t.len() <= 8);
        assert!(t.iter().all(|(x, _)| (0..6 * HOUR).contains(x)));
        assert!(ticks(0, 10 * MIN).len() >= 2);
    }

    #[core::prelude::v1::test]
    fn zoom_stays_inside_and_fits_back() {
        let fit = (0, 100 * MIN);
        // Zooming in on the middle keeps the middle under the pointer.
        let w = zoom(fit, 50 * MIN, 0.5, fit).unwrap();
        assert_eq!(w, (25 * MIN, 75 * MIN));
        // Never narrower than the minimum, never outside the period.
        let w = zoom(w, 99 * MIN, 0.0001, fit).unwrap();
        assert_eq!(w.1 - w.0, MIN_SPAN);
        assert!(w.1 <= fit.1);
        // Zooming out past the period fits it again.
        assert_eq!(zoom((10 * MIN, 20 * MIN), 15 * MIN, 50., fit), None);
        assert_eq!(clamp_window(-5 * MIN, 10 * MIN, fit), (0, 10 * MIN));
        // A window kept from a longer period than the one shown now.
        assert_eq!(clamp_window(10 * MIN, 180 * MIN, fit), fit);
    }
}

#[cfg(test)]
mod drawn_tests {
    use super::{Lens, MIN, Span, now_ms};
    use bunshn_protocol::{
        Provider, Request, Response, ThreadActivity, ThreadId, ThreadOrigin, Wait,
    };

    fn draws(cx: &mut gpui_kit::TestAppContext, provider: Provider) {
        let (app, cx) = crate::drawn::app(cx);
        app.update(cx, |app, cx| {
            app.projects = vec![crate::drawn::project("p", "t1")];
            let mut t = crate::drawn::working(1);
            t.provider = provider;
            app.threads = vec![t].into();
            let now = now_ms();
            let act = ThreadActivity {
                thread_id: ThreadId("t1".into()),
                turns: vec![super::tests::turn(now - 10 * MIN, None)],
                waits: vec![],
            };
            app.overview
                .data
                .insert(app.envs[0].cfg.id.clone(), vec![act]);
            app.overview.version += 1;
            app.view = crate::View::Overview;
            cx.notify();
        });
        cx.run_until_parked();
    }

    /// A full, busy week: 500 threads of every harness, 10,000 turns, spawned and forked
    /// children, and waits.
    fn large_week(app: &mut crate::BunshnApp) {
        let now = now_ms();
        let week = 7 * 24 * 60 * MIN;
        app.projects = (0..5)
            .map(|p| crate::drawn::project(&format!("p{p}"), "t1"))
            .collect();
        let mut acts = Vec::new();
        app.threads = (0..500i64)
            .map(|n| {
                let mut t = crate::drawn::working(n);
                t.project_id = app.projects[(n / 100) as usize].id.clone();
                t.provider = super::PROVIDERS[n as usize % super::PROVIDERS.len()];
                t.status = bunshn_protocol::ThreadStatus::Idle;
                t.created_at = now - week + n * (week / 520);
                if n % 5 != 0 {
                    t.parent_id = Some(ThreadId(format!("t{}", n - n % 5)));
                    t.origin = Some(if n % 5 == 4 {
                        ThreadOrigin::Fork
                    } else {
                        ThreadOrigin::Spawn
                    });
                }
                let turns = (0..20)
                    .map(|i| {
                        let at = t.created_at + i * 15 * MIN;
                        super::tests::turn(at, Some(at + 5 * MIN))
                    })
                    .collect();
                acts.push(ThreadActivity {
                    thread_id: t.id.clone(),
                    turns,
                    waits: vec![Wait {
                        started_at: t.created_at + MIN,
                        ended_at: Some(t.created_at + 3 * MIN),
                    }],
                });
                t
            })
            .collect::<Vec<_>>()
            .into();
        app.overview.data.insert(app.envs[0].cfg.id.clone(), acts);
        app.overview.version += 1;
        app.overview.span = Span::Week;
        app.view = crate::View::Overview;
    }

    #[gpui_kit::test]
    fn a_large_week_draws_in_every_lens(cx: &mut gpui_kit::TestAppContext) {
        let (app, cx) = crate::drawn::app(cx);
        app.update(cx, |app, cx| {
            large_week(app);
            cx.notify();
        });
        cx.run_until_parked();
        for (name, lens) in [
            ("timeline", Lens::Timeline),
            ("breakdown", Lens::Breakdown),
            ("workload", Lens::Workload),
        ] {
            let mut took: Vec<_> = (0..11)
                .map(|_| {
                    let from = std::time::Instant::now();
                    app.update(cx, |app, cx| {
                        app.overview.lens = lens;
                        cx.notify();
                    });
                    cx.run_until_parked();
                    from.elapsed()
                })
                .collect();
            took.sort();
            eprintln!("{name}: median draw {:?}", took[took.len() / 2]);
        }
        // The name rows built follow the window's height, not the 500 threads, wherever the
        // lanes are scrolled to.
        for down in [0., 8_000., 1_000_000.] {
            app.update(cx, |app, cx| {
                app.overview.lens = Lens::Timeline;
                app.overview
                    .scroll
                    .set_offset(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(-down)));
                cx.notify();
            });
            cx.run_until_parked();
            let tall = cx.update(|window, _| window.viewport_size().height.as_f32());
            let (built, _) = app.read_with(cx, |app, _| app.overview.rows_built.get());
            assert!(built > 0, "nothing built at {down}");
            assert!(
                built as f32 <= 2. * tall / super::SLIM + 3.,
                "{built} rows in {tall}"
            );
        }
        // Scrolled to the end, a higher window pulls the lanes down: the names follow.
        for height in [400., 1_200.] {
            cx.simulate_resize(gpui_kit::size(gpui_kit::px(1_400.), gpui_kit::px(height)));
            cx.run_until_parked();
            app.update(cx, |app, cx| {
                app.overview
                    .scroll
                    .set_offset(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(-1_000_000.)));
                cx.notify();
            });
            cx.run_until_parked();
            // Drawn again, from where the lanes clamped the offset to.
            app.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(1_400.), gpui_kit::px(2_000.)));
        cx.run_until_parked();
        let (above, shows) = app.read_with(cx, |app, _| {
            let o = &app.overview;
            (o.rows_built.get().1, -o.scroll.offset().y.as_f32())
        });
        assert!(above <= shows, "names from {above}, lanes from {shows}");
    }

    #[gpui_kit::test]
    fn a_burst_of_events_gives_one_follow_up_fetch(cx: &mut gpui_kit::TestAppContext) {
        let (app, cx) = crate::drawn::app(cx);
        let (cmds, asked) = async_channel::unbounded::<crate::net::Cmd>();
        app.update(cx, |app, cx| {
            app.envs[0].cmds = cmds;
            app.envs[0].status = crate::net::Status::Connected;
            app.view = crate::View::Overview;
            app.overview_fetch(cx);
        });
        let sent = || {
            std::iter::from_fn(|| asked.try_recv().ok())
                .filter(|c| matches!(c.req, Request::Overview { .. }))
                .collect::<Vec<_>>()
        };
        let pass = |cx: &mut gpui_kit::VisualTestContext, ms| {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(ms));
            cx.run_until_parked();
        };
        let burst = |cx: &mut gpui_kit::VisualTestContext| {
            for _ in 0..5 {
                app.update(cx, |app, cx| app.overview_queue(cx));
                pass(cx, 500);
            }
        };
        let first = sent();
        assert_eq!(first.len(), 1);
        // Nothing more while that one is on its way.
        burst(cx);
        assert_eq!(sent().len(), 0);
        for c in first {
            c.reply
                .try_send(Ok(Response::Overview(Vec::new())))
                .unwrap();
        }
        cx.run_until_parked();
        pass(cx, 400);
        let next = sent();
        assert_eq!(next.len(), 1);
        // An answer that comes at once: the next request still waits its two seconds.
        for c in next {
            c.reply
                .try_send(Ok(Response::Overview(Vec::new())))
                .unwrap();
        }
        app.update(cx, |app, cx| app.overview_queue(cx));
        pass(cx, 1_900);
        assert_eq!(sent().len(), 0);
        pass(cx, 100);
        assert_eq!(sent().len(), 1);
        // Another period does not wait for the request for this one.
        app.update(cx, |app, cx| {
            app.overview.span = Span::Week;
            app.overview_fetch(cx);
        });
        assert_eq!(sent().len(), 1);
    }

    #[gpui_kit::test]
    fn a_slow_environment_is_not_asked_again_for_another(cx: &mut gpui_kit::TestAppContext) {
        let (app, cx) = crate::drawn::app(cx);
        let (here, near) = async_channel::unbounded::<crate::net::Cmd>();
        let (there, far) = async_channel::unbounded::<crate::net::Cmd>();
        app.update(cx, |app, cx| {
            let cfg = crate::env::EnvConfig {
                id: "far".into(),
                ..crate::env::EnvConfig::local()
            };
            let env = crate::start_env(cfg, &app.data_dir, &app.net_tx, cx);
            app.envs.push(env);
            for (e, cmds) in app.envs.iter_mut().zip([here, there]) {
                (e.cmds, e.status) = (cmds, crate::net::Status::Connected);
            }
            app.view = crate::View::Overview;
            app.overview_fetch(cx);
            // Something happens while both are on their way.
            app.overview_fetch(cx);
        });
        let answer = |c: crate::net::Cmd| {
            c.reply
                .try_send(Ok(Response::Overview(Vec::new())))
                .unwrap();
        };
        let pass = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(3));
            cx.run_until_parked();
        };
        let (first, slow) = (near.try_recv().unwrap(), far.try_recv().unwrap());
        answer(first);
        pass(cx);
        // Only the one that answered is asked again.
        answer(near.try_recv().unwrap());
        assert!(far.try_recv().is_err());
        answer(slow);
        pass(cx);
        answer(far.try_recv().unwrap());
        pass(cx);
        assert!(near.try_recv().is_err() && far.try_recv().is_err());
    }

    #[gpui_kit::test]
    fn overview_draws_with_claude(cx: &mut gpui_kit::TestAppContext) {
        draws(cx, Provider::ClaudeCode);
    }

    #[gpui_kit::test]
    fn overview_draws_with_antigravity(cx: &mut gpui_kit::TestAppContext) {
        draws(cx, Provider::Antigravity);
    }
}
