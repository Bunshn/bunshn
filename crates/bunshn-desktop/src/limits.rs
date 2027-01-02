//! What is used of the plan, and how full the chat is: the two marks by the message box, their
//! details and the plan's part of the Usage card. What the ring says is `bunshn_client::limits`.
//!
//! The server asks the harness. It is asked for only while the window is in front: when the
//! thread, harness or machine on screen changes, when the picker or the card opens, on typing and
//! on coming back, if the last reading is five minutes old; and after a turn. Left alone, Bunshn
//! starts no process for it: then the ring turns unknown after ten minutes.

use std::{
    cell::Cell,
    time::{Duration, Instant},
};

use bunshn_client::limits::{self, Level, Model, OLD, Reading, Ring};
use bunshn_protocol::{AccountLimits, LimitState, LimitWindow, Provider, Request, Response};
use gpui_kit::component::{
    Disableable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    hover_card::HoverCard,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::msgbox::Seat;
use crate::{
    BunshnApp,
    composer::CView,
    env::EnvId,
    providers,
    settings::PanelTab,
    sidebar::icon,
    theme::{Palette, glyph, palette, text},
};

/// Shortly before a reading is too old, so that a harness that runs can give a new one in time.
const SOON: i64 = OLD - 60_000;

/// The harness on screen: its machine, whether that can be asked, and the thread (none for a
/// draft).
type Seen = (EnvId, Provider, bool, Option<bunshn_protocol::ThreadId>);

#[derive(Default)]
pub struct Limits {
    pub asking: Vec<(EnvId, Provider)>,
    seen: Option<Seen>,
    /// Wakes when the reading on screen gets old or its limit is reset.
    wake: Option<Task<()>>,
    /// The window is in front.
    pub front: bool,
    /// The card to bring into view, for a moment: the cards above it are still being filled.
    reveal: Cell<Option<(&'static str, Instant)>>,
    /// Of the chat's panel.
    pub scroll: ScrollHandle,
}

pub(crate) fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub(crate) fn colour(l: Level, pal: &Palette) -> Hsla {
    match l {
        Level::Calm => pal.primary,
        Level::High => pal.warning_fg,
        Level::Critical => pal.error_fg,
    }
}

/// `16:40` today, `Wed 21:00` within a week, else `30 Dec`.
pub fn when(ms: i64, now: chrono::DateTime<chrono::Local>) -> String {
    use chrono::TimeZone as _;
    let Some(t) = chrono::Local.timestamp_millis_opt(ms).single() else {
        return String::new();
    };
    let days = (t.date_naive() - now.date_naive()).num_days();
    let form = match days {
        0 => "%H:%M",
        1..=6 => "%a %H:%M",
        _ => "%-d %b",
    };
    t.format(form).to_string()
}

fn ago(ms: i64) -> String {
    match ms / 60_000 {
        0 => "just now".to_owned(),
        m @ 1..60 => format!("{m} min ago"),
        m => format!("{} h ago", m / 60),
    }
}

/// The harness's name for the plan, "Max".
pub(crate) fn plan(limits: &AccountLimits) -> Option<String> {
    let mut c = limits.plan.as_deref()?.chars();
    let first = c.next().map(char::to_uppercase).into_iter().flatten();
    Some(first.chain(c).collect())
}

/// "Max plan", or the harness when it does not name one.
fn plan_name(limits: Option<&AccountLimits>, p: Provider) -> String {
    match limits.and_then(plan) {
        Some(plan) => format!("{plan} plan"),
        None => providers::label(p).to_owned(),
    }
}

/// A dashed ring with a question mark.
pub(crate) fn unknown_mark(pal: &Palette) -> Div {
    let dashed = ring(glyph::MD, None, pal.muted_fg, pal.muted_fg);
    div()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(glyph::MD))
        .text_size(px(text::XS * 0.8))
        .text_color(pal.muted_fg)
        .child(div().absolute().inset_0().child(dashed))
        .child("?")
}

/// A ring of `size` with `part` of it (0 to 1) in `on`; `None`: a dashed one.
fn ring(size: f32, part: Option<f32>, on: Hsla, off: Hsla) -> impl IntoElement {
    let stroke = if part.is_some() { size / 5. } else { 1.2 };
    canvas(
        |_, _, _| (),
        move |b, _, window, _| {
            let r = px((size - stroke) / 2.);
            let mid = b.center();
            let at = |turn: f32| {
                let a = turn * std::f32::consts::TAU;
                point(mid.x + r * a.sin(), mid.y - r * a.cos())
            };
            let mut arc = |to: f32, colour: Hsla, dash: bool| {
                let mut path = PathBuilder::stroke(px(stroke));
                if dash {
                    path = path.dash_array(&[px(2.2), px(2.)]);
                }
                path.move_to(at(0.));
                // In halves: one arc cannot end where it began.
                if to > 0.5 {
                    path.arc_to(point(r, r), px(0.), false, true, at(0.5));
                }
                path.arc_to(point(r, r), px(0.), false, true, at(to));
                if let Ok(path) = path.build() {
                    window.paint_path(path, colour);
                }
            };
            arc(1., off, part.is_none());
            if let Some(part) = part.filter(|p| *p > 0.) {
                arc(part.min(1.), on, false);
            }
        },
    )
    .flex_none()
    .size(px(size))
}

/// A bar with the part used and a tick at the part of the window that is over.
pub(crate) fn bar(h: f32, used: Option<(f32, Hsla)>, over: Option<f32>, pal: &Palette) -> Div {
    div()
        .relative()
        .h(px(h))
        .w_full()
        .rounded_full()
        .bg(pal.input)
        .children(used.map(|(part, colour)| {
            div()
                .h_full()
                .w(relative(part.clamp(0., 1.)))
                .rounded_full()
                .bg(colour)
        }))
        .children(over.map(|at| {
            div()
                .absolute()
                .top(px(-3.))
                .left(relative(at))
                .ml(px(-1.))
                .w(px(2.))
                .h(px(h + 6.))
                .bg(pal.foreground)
        }))
}

impl Limits {
    pub fn new(front: bool) -> Self {
        Self {
            front,
            ..Self::default()
        }
    }
}

impl BunshnApp {
    /// The harness and model of the thread or draft on screen, for its limits.
    fn limits_model(&self, view: &CView, seat: &Seat) -> (Option<String>, Option<String>) {
        if view.model.is_some() {
            return (view.model.clone(), Some(self.model_display(view, seat)));
        }
        let env = self.env_of_project(&view.project_id);
        let known = env.defaults.iter().find(|(p, ..)| *p == view.provider);
        known
            .and_then(|(_, m, _)| m.as_ref())
            .map_or((None, None), |m| (Some(m.id.clone()), Some(m.name.clone())))
    }

    fn with_ring<R>(
        &self,
        view: &CView,
        seat: &Seat,
        f: impl FnOnce(Option<&Reading>, Ring, Model) -> R,
    ) -> R {
        let env = self.env_of_project(&view.project_id);
        let reading = env.reading(view.provider);
        let (id, name) = self.limits_model(view, seat);
        let model = Model {
            id: id.as_deref(),
            name: name.as_deref(),
        };
        let ring = limits::ring(reading, view.provider, model, env.connected(), now());
        f(reading, ring, model)
    }

    /// From a render: ask, when what is on screen changed.
    pub(crate) fn limits_seen(&self, view: &CView, cx: &mut Context<Self>) {
        let env = self.env_of_project(&view.project_id);
        let can = env.connected() && env.has(view.provider) == Some(true);
        let thread = (!view.draft).then(|| self.selected.clone()).flatten();
        let seen = (env.cfg.id.clone(), view.provider, can, thread);
        if self.limits.seen.as_ref() == Some(&seen) {
            return;
        }
        let this = cx.entity();
        cx.defer(move |cx| {
            this.update(cx, |app, cx| {
                app.limits.seen = Some(seen);
                app.limits_look(cx);
            })
        });
    }

    /// The accounts whose limits are on screen and can be asked for.
    pub(crate) fn limits_shown(&self) -> Vec<(EnvId, Provider)> {
        if !self.limit_lens_open() {
            let seen = self.limits.seen.clone().filter(|s| s.2);
            return seen.map(|(env, p, ..)| (env, p)).into_iter().collect();
        }
        let envs = self.envs.iter().filter(|e| e.connected());
        envs.flat_map(|e| {
            let all = crate::overview::PROVIDERS.into_iter();
            all.filter(|p| e.has(*p) == Some(true))
                .map(|p| (e.cfg.id.clone(), p))
        })
        .collect()
    }

    /// Ask for the limits on screen if the last reading is no longer new.
    pub(crate) fn limits_look(&mut self, cx: &mut Context<Self>) {
        for (env, provider) in self.limits_shown() {
            self.limits_ask(&env, provider, false, true, cx);
        }
        self.limits_wake(cx);
    }

    /// `again`: the user wants it, however new the last one is. `start`: a harness that does not
    /// run may be started for it.
    pub(crate) fn limits_ask(
        &mut self,
        env_id: &str,
        provider: Provider,
        again: bool,
        start: bool,
        cx: &mut Context<Self>,
    ) {
        let key = (env_id.to_owned(), provider);
        let Some(env) = self.env(env_id) else { return };
        let old = env.reading(provider).is_none_or(|r| r.stale(now()));
        if !self.limits.front
            || self.limits.asking.contains(&key)
            || !(old || again)
            || env.has(provider) != Some(true)
        {
            return;
        }
        let Some(rx) = env.dispatch(Request::PlanLimits {
            provider,
            again,
            start,
        }) else {
            return;
        };
        self.limits.asking.push(key.clone());
        cx.spawn(async move |this, cx| {
            let reply = rx.recv().await;
            this.update(cx, |app, cx| {
                app.limits.asking.retain(|k| *k != key);
                if let Ok(Ok(Response::PlanLimits(l))) = reply {
                    app.limits_got(&key.0, l, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn limits_got(&mut self, env_id: &str, l: AccountLimits, cx: &mut Context<Self>) {
        let Some(env) = self.env_mut(env_id) else {
            return;
        };
        env.limits.retain(|r| r.limits.provider != l.provider);
        env.limits.push(Reading::new(l, now()));
        self.limits_wake(cx);
        cx.notify();
    }

    /// How long until `r` shows something old: it gets old itself, or one of its limits is reset.
    fn limits_next(r: &Reading) -> Option<i64> {
        let (LimitState::Known(windows), Some(age)) = (&r.limits.state, r.age(now())) else {
            return None;
        };
        let resets = windows.iter().filter_map(|w| w.resets_at);
        // A little later, for the harness to know of the reset too.
        let resets = resets.map(|at| r.local(at) - now() + 5_000);
        [SOON - age, OLD - age]
            .into_iter()
            .chain(resets)
            .filter(|left| *left > 0 && *left <= OLD + 60_000)
            .min()
    }

    /// Wait for the next moment at which something old would be on screen.
    fn limits_wake(&mut self, cx: &mut Context<Self>) {
        self.limits.wake = None;
        let shown = self.limits_shown();
        let readings = shown.iter().filter_map(|(e, p)| self.env(e)?.reading(*p));
        let Some(left) = readings.filter_map(Self::limits_next).min() else {
            return;
        };
        self.limits.wake = Some(cx.spawn(async move |this, cx| {
            let timer = cx.background_executor();
            timer.timer(Duration::from_millis(left as u64 + 50)).await;
            this.update(cx, |app, cx| {
                for (env, p) in app.limits_shown() {
                    // Only a reset is worth starting a harness for.
                    let r = app.env(&env).and_then(|e| e.reading(p));
                    let reset = r.is_some_and(|r| r.reset_since(now()));
                    app.limits_ask(&env, p, false, reset, cx);
                }
                cx.notify();
                app.limits_wake(cx);
            })
            .ok();
        }));
    }

    /// The window came to the front or left it.
    pub(crate) fn limits_front(&mut self, front: bool, cx: &mut Context<Self>) {
        self.limits.front = front;
        if front {
            self.limits_look(cx);
            // Back from signing in, perhaps.
            self.ready_look(true, cx);
            let open = self.unsent.to.clone();
            if let Some((env, p)) = open.and_then(|to| self.signed_out_of(&to)) {
                self.limits_ask(&env, p, true, true, cx);
            }
        }
    }

    /// Open the chat's panel with the card `key` unfolded and in sight.
    pub(crate) fn open_card(
        &mut self,
        key: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.unfold_widget(key, cx);
        // The Usage card is folded unless the user opened it, the others are the other way round.
        let flipped = &mut self.settings.cards_flipped;
        match (key == "usage", flipped.iter().position(|k| k == key)) {
            (true, None) => flipped.push(key.to_owned()),
            (false, Some(i)) => drop(flipped.remove(i)),
            _ => {}
        }
        self.limits.reveal.set(Some((key, Instant::now())));
        self.set_panel_tab(PanelTab::Side, window, cx);
        self.limits_look(cx);
    }

    /// Inside the card `key`: scrolls it into view when it was just asked for.
    pub(crate) fn card_reveal(&self, key: &'static str) -> Option<impl IntoElement + use<>> {
        let (_, asked) = self.limits.reveal.get().filter(|(k, _)| *k == key)?;
        if asked.elapsed() > Duration::from_millis(600) {
            self.limits.reveal.set(None);
            return None;
        }
        let scroll = self.limits.scroll.clone();
        let mark = canvas(
            move |b, window, cx| {
                window.defer(cx, move |window, _| {
                    let mut to = scroll.offset();
                    let down = b.top() - scroll.bounds().top() - px(12.);
                    let y = (to.y - down).min(px(0.)).max(-scroll.max_offset().y);
                    if (y - to.y).abs() > px(1.) {
                        to.y = y;
                        scroll.set_offset(to);
                        window.refresh();
                    }
                })
            },
            |_, _, _, _| {},
        );
        Some(mark.absolute().inset_0())
    }

    /// The width that the marks take: ring, name and context bar.
    pub(crate) fn marks_width(&self, view: &CView, seat: &Seat) -> [f32; 3] {
        let name = self.with_ring(view, seat, |_, ring, _| match ring {
            Ring::Limit(w) => limits::label(w).chars().count() as f32 * 7. + 6.,
            Ring::NoLimit => 56.,
            Ring::Unknown(_) => 0.,
        });
        let bar = if self.context_share(seat).is_some() {
            24.
        } else {
            0.
        };
        [30., name, bar]
    }

    fn context_share(&self, seat: &Seat) -> Option<(u64, u64)> {
        self.context_use(&self.seat_thread(seat)?.id)
    }

    /// The context bar and the limit ring, left of the microphone.
    pub(crate) fn render_marks(
        &self,
        view: &CView,
        seat: &Seat,
        name: bool,
        context: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        // What is asked for is what the main box shows; a panel's box asks when it is used.
        let main = *seat == Seat::Main;
        if main {
            self.limits_seen(view, cx);
        }
        let pal = palette(cx);
        let spot = |id: &'static str| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(5.))
                .h(px(26.))
                .px(px(6.))
                .rounded(px(6.))
                .text_size(px(text::SM))
        };
        let context = self
            .context_share(seat)
            .filter(|_| context)
            .map(|(used, all)| {
                let part = (used as f32 / all as f32).clamp(0., 1.);
                let fill = match part {
                    p if p > 0.85 => pal.error_fg,
                    p if p > 0.6 => pal.warning_fg,
                    _ => pal.muted_fg,
                };
                let tip = format!("Context: {} of {}", crate::tokens(used), crate::tokens(all));
                spot("context-mark")
                    .cursor_pointer()
                    .hover(|s| s.bg(pal.accent.opacity(0.5)))
                    .tooltip(crate::panel::tip(tip))
                    .on_click(cx.listener(move |app, _, window, cx| {
                        // The chat's panel is the open thread's.
                        if main {
                            app.open_card("context", window, cx)
                        }
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .justify_end()
                            .w(px(7.))
                            .h(px(glyph::MD))
                            .rounded(px(2.))
                            .overflow_hidden()
                            .bg(pal.input)
                            .child(div().w_full().h(relative(part)).bg(fill)),
                    )
            });
        let (mark, label, tone) = self.with_ring(view, seat, |_, says, _| match says {
            Ring::Limit(w) => {
                let level = limits::level(w);
                let on = colour(level, &pal);
                let part = if w.full { 1. } else { w.used as f32 / 1000. };
                let mark = ring(glyph::MD, Some(part), on, pal.input).into_any_element();
                let tone = if level == Level::Calm {
                    pal.muted_fg
                } else {
                    on
                };
                (mark, Some(limits::label(w)), tone)
            }
            Ring::NoLimit => {
                let mark = icon("infinity").with_size(Size::Size(px(glyph::MD)));
                (
                    mark.into_any_element(),
                    Some("No limit".into()),
                    pal.muted_fg,
                )
            }
            Ring::Unknown(_) => (unknown_mark(&pal).into_any_element(), None, pal.muted_fg),
        });
        let bold = tone != pal.muted_fg;
        let ring = spot("limit-ring")
            .text_color(tone)
            .when(bold, |d| d.font_weight(FontWeight::SEMIBOLD))
            .hover(|s| s.bg(pal.accent.opacity(0.5)))
            // A new thread has no panel yet.
            .when(main && !view.draft, |d| {
                d.cursor_pointer()
                    .on_click(cx.listener(|app, _, window, cx| app.open_card("usage", window, cx)))
            })
            .child(mark)
            .children(label.filter(|_| name));
        let app = cx.entity();
        let of = seat.clone();
        div().flex().items_center().children(context).child(
            HoverCard::new("limit-details")
                .anchor(Anchor::BottomRight)
                .open_delay(Duration::from_millis(300))
                .w(px(300.))
                .p(px(0.))
                .trigger(ring)
                .content(move |_, _, cx| {
                    app.update(cx, |app, cx| match app.cview_of(&of) {
                        Some(view) => app.render_limits(&view, &of, false, cx),
                        None => div().into_any_element(),
                    })
                }),
        )
    }

    /// Every limit of the plan: `card` in the Usage card, else what pointing at the ring shows.
    pub(crate) fn render_limits(
        &self,
        view: &CView,
        seat: &Seat,
        card: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let clock = chrono::Local::now();
        let at = now();
        let key = (
            self.env_of_project(&view.project_id).cfg.id.clone(),
            view.provider,
        );
        let asking = self.limits.asking.contains(&key);
        self.with_ring(view, seat, |reading, says, model| {
            let limits = reading.map(|r| &r.limits);
            let age = reading.and_then(|r| r.age(at));
            let head = div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    icon(providers::glyph(view.provider))
                        .with_size(Size::Size(px(glyph::MD)))
                        .text_color(pal.muted_fg),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .child(plan_name(limits, view.provider)),
                )
                .children(age.map(|a| {
                    div()
                        .text_size(px(text::SM))
                        .text_color(pal.muted_fg)
                        .child(format!("checked {}", ago(a)))
                }));
            let sub = |s: String| {
                div()
                    .text_size(px(text::SM))
                    .text_color(pal.muted_fg)
                    .child(s)
            };
            let body = div().flex().flex_col().gap(px(10.)).child(head);
            let windows = match (&says, reading) {
                (Ring::NoLimit, _) => &[],
                // Offline, or on another plan: nothing that was read before is shown.
                (Ring::Unknown(_), _) if !self.env_of_project(&view.project_id).connected() => &[],
                (_, Some(r)) => r.windows(at),
                (_, None) => &[],
            };
            let mut notes: Vec<AnyElement> = Vec::new();
            let mut rows: Vec<AnyElement> = Vec::new();
            let mut skipped: Vec<&str> = Vec::new();
            for w in windows {
                let r = reading.expect("it has windows");
                let gone = r.passed(w, at);
                let counts = limits::counts(w, model);
                rows.push(self.plan_row(r, w, counts, gone, card, clock, &pal));
                if let Some(full) = w.full_at.filter(|_| counts && !gone) {
                    let t = when(r.local(full), clock);
                    let s = format!("{} is full at about {t} at this pace.", w.long);
                    notes.push(div().text_size(px(text::SM)).child(s).into_any_element());
                }
                if !counts {
                    let only = w.long.split_once(", ").map_or(w.long.as_str(), |(_, m)| m);
                    if !skipped.contains(&only) {
                        skipped.push(only);
                        let s = format!("{only} does not count for this thread.");
                        notes.push(sub(s).into_any_element());
                    }
                }
            }
            let mut body = body.children(rows);
            match &says {
                Ring::NoLimit => {
                    body = body.child(sub("An API key or your own provider: no plan limit.".into()))
                }
                Ring::Unknown(why) => {
                    let (env, provider) = key.clone();
                    let again = Button::new(if card { "limits-again" } else { "ring-again" })
                        .label(if asking { "Asking…" } else { "Try again" })
                        .outline()
                        .xsmall()
                        .disabled(asking || !self.env_of_project(&view.project_id).connected())
                        .on_click(cx.listener(move |app, _, _, cx| {
                            app.limits_ask(&env, provider, true, true, cx)
                        }));
                    body = body
                        .child(sub(why.clone()))
                        .child(div().flex().child(again));
                }
                Ring::Limit(_) => {}
            }
            let line = |d: Div| d.border_t_1().border_color(pal.border);
            let notes =
                (!notes.is_empty()).then(|| div().flex().flex_col().gap(px(4.)).children(notes));
            if card {
                let all = Button::new("limits-all")
                    .link()
                    .small()
                    .label("All accounts")
                    .on_click(cx.listener(|app, _, _, cx| app.open_limit_lens(cx)));
                return body
                    .children(notes)
                    .child(div().flex().child(all))
                    .into_any_element();
            }
            div()
                .flex()
                .flex_col()
                .text_size(px(text::MD))
                .child(body.p_3())
                .children(notes.map(|n| line(n.px_3().py_2())))
                .into_any_element()
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn plan_row(
        &self,
        r: &Reading,
        w: &LimitWindow,
        counts: bool,
        gone: bool,
        card: bool,
        clock: chrono::DateTime<chrono::Local>,
        pal: &Palette,
    ) -> AnyElement {
        let level = limits::level(w);
        // Reset since it was read: the number is history.
        let percent = if gone { "?".into() } else { limits::percent(w) };
        let part = if w.full { 1. } else { w.used as f32 / 1000. };
        let fill = if counts || card {
            colour(level, pal)
        } else {
            pal.muted_fg
        };
        let over = r.elapsed(w, now()).filter(|_| !gone);
        let used = (!gone).then_some((part, fill));
        let resets = match w.resets_at {
            Some(_) if gone => "reset".to_owned(),
            Some(at) => when(r.local(at), clock),
            None => String::new(),
        };
        let number = div()
            .flex_none()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(match level {
                _ if gone || !counts => pal.muted_fg,
                Level::Calm => pal.foreground,
                _ => fill,
            })
            .child(percent);
        let name = div()
            .min_w_0()
            .truncate()
            .when(!counts, |d| d.text_color(pal.muted_fg))
            .child(w.long.clone());
        let time = div()
            .flex_none()
            .text_size(px(text::SM))
            .text_color(pal.muted_fg);
        if card {
            let resets = match resets.as_str() {
                "" | "reset" => resets,
                at => format!("resets {at}"),
            };
            return div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(8.))
                        .child(name)
                        .child(number)
                        .child(div().flex_1())
                        .child(time.child(resets)),
                )
                .child(bar(6., used, over, pal))
                .into_any_element();
        }
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(name.flex_none().w(px(84.)))
            .child(div().flex_1().child(bar(4., used, over, pal)))
            .child(number.w(px(36.)).text_right())
            .child(time.w(px(60.)).text_right().child(resets))
            .into_any_element()
    }

    /// What the folded Usage card says of the plan.
    pub(crate) fn plan_summary(&self, view: &CView) -> Option<String> {
        self.with_ring(view, &Seat::Main, |_, ring, _| match ring {
            Ring::Limit(w) => Some(format!("{} {}", w.short, limits::percent(w))),
            _ => None,
        })
    }

    /// "full until 17:05", for a harness without room.
    pub(crate) fn full_until(&self, env: &crate::env::Env, p: Provider) -> Option<String> {
        let r = env.reading(p).filter(|_| env.connected())?;
        Some(match r.full_until(now())? {
            Some(at) => format!("full until {}", when(at, chrono::Local::now())),
            None => "full".to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AccountLimits, BunshnApp, LimitState, LimitWindow, OLD, PanelTab, Provider, Request,
        Response, Ring, limits, now, plan_name, when,
    };
    use crate::{drawn, net::Cmd};
    use bunshn_protocol::HarnessInfo;
    use gpui_kit::{TestAppContext, VisualTestContext, px};

    fn known(used: u32, read_at: i64) -> AccountLimits {
        let w = LimitWindow {
            short: "5h".into(),
            long: "5-hour".into(),
            used,
            full: false,
            resets_at: Some(now() + 3_600_000),
            minutes: Some(300),
            models: Vec::new(),
            full_at: None,
        };
        AccountLimits {
            provider: Provider::ClaudeCode,
            plan: Some("max".into()),
            state: LimitState::Known(vec![w]),
            read_at,
            now: now(),
            account: None,
        }
    }

    #[gpui_kit::test]
    fn limits_are_asked_for_only_when_somebody_looks(cx: &mut TestAppContext) {
        let (app, cx) = drawn::app(cx);
        cx.simulate_resize(gpui_kit::size(px(1200.), px(800.)));
        let (net, sent) = async_channel::unbounded::<Cmd>();
        let asked = || -> Vec<(bool, bool, Cmd)> {
            std::iter::from_fn(|| sent.try_recv().ok())
                .filter_map(|c| match c.req {
                    Request::PlanLimits { again, start, .. } => Some((again, start, c)),
                    _ => None,
                })
                .collect()
        };
        app.update(cx, |app, cx| {
            app.limits.front = false;
            app.envs[0].cmds = net;
            app.envs[0].status = crate::net::Status::Connected;
            app.envs[0].harnesses = Some(vec![HarnessInfo {
                provider: Provider::ClaudeCode,
                path: "claude".into(),
                version: Some("1".into()),
            }]);
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, drawn::project("p", "t1"));
            app.threads = vec![drawn::working(1)].into();
            app.selected = Some(app.threads[0].id.clone());
            cx.notify();
        });
        let draw = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
        };
        draw(cx);
        assert!(asked().is_empty(), "never in the background");

        app.update(cx, |app, cx| app.limits_front(true, cx));
        draw(cx);
        draw(cx);
        let mut one = asked();
        assert_eq!(one.len(), 1, "once, however often it is drawn");
        let (again, start, cmd) = one.remove(0);
        assert!(!again && start);
        let says = |app: &BunshnApp| {
            let view = app.cview().unwrap();
            app.with_ring(&view, &crate::msgbox::Seat::Main, |_, r, _| match r {
                Ring::Limit(w) => limits::label(w),
                other => format!("{other:?}"),
            })
        };
        assert!(
            app.read_with(cx, |app, _| says(app))
                .contains("Not read yet")
        );
        let reply = Response::PlanLimits(known(820, now()));
        cmd.reply.try_send(Ok(reply)).unwrap();
        cx.run_until_parked();
        draw(cx);
        assert_eq!(app.read_with(cx, |app, _| says(app)), "5h 82%");
        // Somebody types: this reading is still new.
        app.update(cx, |app, cx| app.limits_look(cx));
        assert!(asked().is_empty());

        // Six minutes old: a turn's end asks what runs already, a look may start one.
        app.update(cx, |app, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.limits_got(&env, known(300, now() - 6 * 60_000), cx);
            app.limits_ask(&env, Provider::ClaudeCode, false, false, cx);
            app.limits_look(cx);
        });
        let one = asked();
        assert_eq!(one.len(), 1, "not twice at once");
        assert!(!one[0].1);

        // Too old to show, and no answer: no number.
        app.update(cx, |app, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.limits_got(&env, known(300, now() - OLD), cx);
        });
        assert!(app.read_with(cx, |app, _| says(app)).contains("too old"));
    }

    #[gpui_kit::test]
    fn a_click_on_the_ring_opens_its_card(cx: &mut TestAppContext) {
        let (app, cx) = drawn::app(cx);
        app.update_in(cx, |app, window, cx| {
            app.threads = vec![drawn::working(1)].into();
            app.selected = Some(app.threads[0].id.clone());
            app.settings.cards_flipped = vec!["context".into()];
            app.open_card("usage", window, cx);
            app.open_card("context", window, cx);
            app.open_card("usage", window, cx);
            assert_eq!(app.settings.cards_flipped, ["usage"], "both unfolded");
            assert!(app.in_sight(PanelTab::Side));
        });
    }

    #[test]
    fn times_and_plans() {
        use chrono::TimeZone as _;
        let at = |d, h| {
            chrono::Local
                .with_ymd_and_hms(2026, 12, d, h, 5, 0)
                .unwrap()
        };
        let says = |d, h| when(at(d, h).timestamp_millis(), at(26, 12));
        assert_eq!(says(26, 17), "17:05");
        assert_eq!(says(30, 21), "Wed 21:05");
        assert_eq!(
            when(at(30, 21).timestamp_millis(), at(1, 1)),
            "30 Dec",
            "a weekday would be the wrong week"
        );
        let l = known(1, 1);
        assert_eq!(plan_name(Some(&l), Provider::ClaudeCode), "Max plan");
        assert_eq!(plan_name(None, Provider::Codex), "Codex");
    }
}
