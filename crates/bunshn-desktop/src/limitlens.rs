//! Limits, the fourth lens of the Overview: the plan limits of every account on every connected
//! machine. The one that is selected shows how it filled up (`Request::LimitHistory`), when it
//! will be full at this pace, and the threads that ran since it began.
//!
//! Harnesses are asked by the rules of `limits.rs`: when the lens opens, if a reading is five
//! minutes old, and never while the window is not in front.

use bunshn_client::limits::{self, Level, Model, Reading};
use bunshn_protocol::{LimitState, LimitWindow, Provider, Request, Response, ThreadActivity};
use gpui_kit::component::{
    Disableable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    BunshnApp,
    env::{Env, EnvId},
    limits::{bar, colour, now, plan, unknown_mark, when},
    overview::{INSPECTOR, Lens, PROVIDERS, Span, money},
    providers,
    sidebar::icon,
    theme::{Palette, glyph, text},
};

const HOUR: i64 = 3_600_000;
/// The server keeps readings no longer.
const KEPT: i64 = 8 * 24 * HOUR;
/// Threads listed for a limit; the rest is a number.
const THREADS: usize = 12;

/// The harness, and the hash of its account, or the machine when the harness names no account.
type Key = (Provider, String);

/// What the right side is asked for: the account, its limit, the reading, the machines and the
/// version of the Overview's data.
type Want = (Key, String, i64, Vec<EnvId>, u64);

#[derive(Default)]
pub(crate) struct LimitLens {
    pick: Option<(Key, String)>,
    /// The machines and harnesses last asked for.
    seen: Vec<(EnvId, Provider)>,
    asked: Option<Want>,
    /// Of the limit that is selected, on this machine's clock.
    points: Vec<(i64, u32)>,
    acts: Vec<ThreadActivity>,
}

/// An account, once however many machines are signed in to it.
struct Account<'a> {
    key: Key,
    /// The machine with the newest reading.
    env: &'a Env,
    reading: Option<&'a Reading>,
    /// All of them; those that are offline only when no other is there.
    on: Vec<&'a Env>,
}

fn accounts(envs: &[Env], now: i64) -> Vec<Account<'_>> {
    let mut out: Vec<Account> = Vec::new();
    for p in PROVIDERS {
        for env in envs.iter().filter(|e| e.has(p) == Some(true)) {
            let reading = env.reading(p);
            let hash = reading.and_then(|r| r.limits.account.clone());
            let key = (p, hash.unwrap_or_else(|| format!("on {}", env.cfg.id)));
            let one = Account {
                key,
                env,
                reading,
                on: vec![env],
            };
            let rank = |a: &Account| {
                let age = a.reading.and_then(|r| r.age(now)).unwrap_or(i64::MAX);
                (!a.env.connected(), age)
            };
            let Some(a) = out.iter_mut().find(|a| a.key == one.key) else {
                out.push(one);
                continue;
            };
            a.on.push(env);
            if rank(&one) < rank(a) {
                (a.env, a.reading) = (one.env, one.reading);
            }
        }
    }
    for a in out.iter_mut().filter(|a| a.env.connected()) {
        a.on.retain(|e| e.connected());
    }
    out
}

impl<'a> Account<'a> {
    /// Its limits, or why there are none to show; `Err(None)`: there is nothing to use up.
    fn windows(&self, now: i64) -> Result<&'a [LimitWindow], Option<String>> {
        if !self.env.connected() {
            return Err(Some("This machine is offline.".into()));
        }
        let Some(r) = self.reading else {
            return Err(Some("Not read yet.".into()));
        };
        match &r.limits.state {
            LimitState::None => Err(None),
            LimitState::Unknown(why) if why.is_empty() => Err(Some("Not read yet.".into())),
            LimitState::Unknown(why) => Err(Some(why.clone())),
            LimitState::Known(w) if w.is_empty() => Err(Some("It named no limit.".into())),
            LimitState::Known(_) => match r.windows(now) {
                [] => Err(Some("The last reading is too old.".into())),
                w => Ok(w),
            },
        }
    }
}

/// The curve in pieces: where nothing was read for longer than `gap` there is no line.
fn pieces(points: &[(i64, u32)], gap: i64) -> Vec<&[(i64, u32)]> {
    points.chunk_by(|a, b| b.0 - a.0 <= gap).collect()
}

/// When the window of `w` began, on this machine's clock.
fn began(r: &Reading, w: &LimitWindow) -> Option<i64> {
    let length = i64::from(w.minutes?) * 60_000;
    Some(r.local(w.resets_at?) - length)
}

impl BunshnApp {
    pub(crate) fn limit_lens_open(&self) -> bool {
        self.view == crate::View::Overview && self.overview.lens == Lens::Limits
    }

    /// "All accounts" in the Usage card.
    pub(crate) fn open_limit_lens(&mut self, cx: &mut Context<Self>) {
        self.overview.lens = Lens::Limits;
        self.open_overview(cx);
    }

    pub(crate) fn limit_lens(&self, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let at = now();
        let all = accounts(&self.envs, at);
        let picked = self.overview.limits.pick.as_ref();
        let limits = || {
            all.iter().flat_map(|a| {
                a.windows(at)
                    .unwrap_or_default()
                    .iter()
                    .map(move |w| (a, w))
            })
        };
        let shown = limits()
            .find(|(a, w)| picked.is_some_and(|(k, n)| *k == a.key && *n == w.short))
            .or_else(|| limits().next());
        self.limit_lens_seen(shown, cx);
        let rows = all.iter().map(|a| {
            let pick = shown.filter(|(s, _)| s.key == a.key).map(|(_, w)| w);
            self.account_rows(a, pick, pal, cx)
        });
        let list = div()
            .id("limit-lens")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px(px(10.))
            .py(px(16.))
            .flex()
            .flex_col()
            .gap(px(20.))
            .text_size(px(text::MD))
            .children(rows)
            .when(all.is_empty(), |d| {
                let mut on = self.envs.iter().filter(|e| e.connected());
                let why = match on.next() {
                    None => "Not connected",
                    Some(e) if e.harnesses.is_none() => "Loading…",
                    Some(_) => "No harness found",
                };
                d.text_color(pal.muted_fg).child(why)
            });
        let side = shown.map(|(a, w)| self.limit_details(a, w, pal, cx));
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .child(list)
            .children(side)
            .into_any_element()
    }

    /// From a render: ask for what the lens needs, when that changed.
    fn limit_lens_seen(&self, shown: Option<(&Account, &LimitWindow)>, cx: &mut Context<Self>) {
        let seen = self.limits_shown();
        let want = shown.and_then(|(a, w)| {
            let on = a.on.iter().map(|e| e.cfg.id.clone()).collect();
            let read = a.reading?.limits.read_at;
            Some((
                a.key.clone(),
                w.short.clone(),
                read,
                on,
                self.overview.version,
            ))
        });
        let lens = &self.overview.limits;
        if lens.seen == seen && lens.asked == want {
            return;
        }
        let this = cx.entity();
        cx.defer(move |cx| {
            this.update(cx, |app, cx| {
                if app.overview.limits.seen != seen {
                    app.overview.limits.seen = seen;
                    app.limits_look(cx);
                }
                if app.overview.limits.asked != want {
                    app.limit_history(want, cx);
                }
            })
        });
    }

    /// The readings of the limit that is selected, and what ran since it began, from every
    /// machine that is signed in to its account.
    fn limit_history(&mut self, want: Option<Want>, cx: &mut Context<Self>) {
        let lens = &mut self.overview.limits;
        let of = |w: &Option<Want>| w.as_ref().map(|w| (w.0.clone(), w.1.clone()));
        if of(&lens.asked) != of(&want) {
            lens.points.clear();
            lens.acts.clear();
        }
        lens.asked = want.clone();
        let Some(((provider, _), name, _, on, _)) = want.clone() else {
            return;
        };
        let mut asked = Vec::new();
        for id in on {
            let Some(env) = self.env(&id) else { continue };
            let Some(r) = env.reading(provider).cloned() else {
                continue;
            };
            let LimitState::Known(windows) = &r.limits.state else {
                continue;
            };
            let Some(w) = windows.iter().find(|w| w.short == name) else {
                continue;
            };
            // Both on the server's clock.
            let length = w.minutes.map(|m| i64::from(m) * 60_000);
            let since = w.resets_at.zip(length).map(|(at, length)| at - length);
            let history = env.dispatch(Request::LimitHistory {
                provider,
                name: name.clone(),
                resets_at: w.resets_at,
            });
            let since = since.unwrap_or(r.limits.now - KEPT);
            let ran = env.dispatch(Request::Overview { since });
            asked.push((r, history, ran));
        }
        cx.spawn(async move |this, cx| {
            let (mut points, mut acts) = (Vec::new(), Vec::new());
            for (r, history, ran) in asked {
                if let Some(rx) = history
                    && let Ok(Ok(Response::LimitHistory(v))) = rx.recv().await
                {
                    points.extend(v.iter().map(|p| (r.local(p.at), p.used)));
                }
                if let Some(rx) = ran
                    && let Ok(Ok(Response::Overview(v))) = rx.recv().await
                {
                    acts.extend(v);
                }
            }
            points.sort_unstable();
            this.update(cx, |app, cx| {
                let lens = &mut app.overview.limits;
                if lens.asked == want {
                    (lens.points, lens.acts) = (points, acts);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn account_rows(
        &self,
        a: &Account,
        pick: Option<&LimitWindow>,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let at = now();
        let (p, env) = (a.key.0, a.env.cfg.id.clone());
        let windows = a.windows(at);
        let note = match (&windows, a.reading.and_then(|r| plan(&r.limits))) {
            (Err(None), _) => Some("API key or own provider, no plan limit".to_owned()),
            (_, plan) => plan,
        };
        let names = || {
            let names: Vec<_> = a.on.iter().map(|e| e.cfg.name.as_str()).collect();
            names.join(", ")
        };
        // On a single machine its name says nothing.
        let mut right = (self.envs.len() > 1).then(names);
        if windows == Err(None) {
            let today = self.spent_today(a);
            let today = (today >= 0.005).then(|| format!("{} today", money(today)));
            right = today
                .into_iter()
                .chain(right)
                .reduce(|a, b| format!("{a} · {b}"));
        }
        let head = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(14.))
            .child(icon(providers::glyph(p)).with_size(Size::Size(px(glyph::MD))))
            .child(
                div()
                    .flex_none()
                    .text_size(px(text::LG))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(providers::label(p)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(pal.muted_fg)
                    .children(note),
            )
            .children(right.map(|s| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(text::SM))
                    .text_color(pal.muted_fg)
                    .child(s)
            }));
        let out = div().flex().flex_col().gap(px(6.)).child(head);
        match windows {
            Ok(windows) => out.children(windows.iter().map(|w| {
                let picked = pick.is_some_and(|p| p.short == w.short);
                self.limit_row(a, w, picked, pal, cx)
            })),
            Err(None) => out,
            Err(Some(why)) => {
                let asking = self.limits.asking.contains(&(env.clone(), p));
                let read = a.reading.map(|r| r.limits.read_at).filter(|t| *t > 0);
                let tried = read
                    .zip(a.reading)
                    .map(|(t, r)| when(r.local(t), chrono::Local::now()))
                    .map_or(String::new(), |t| format!(" Last tried {t}."));
                let again = Button::new(format!("limits-again-{env}-{p:?}"))
                    .link()
                    .small()
                    .label(if asking { "Asking…" } else { "Try again" })
                    .disabled(asking)
                    .on_click(
                        cx.listener(move |app, _, _, cx| app.limits_ask(&env, p, true, true, cx)),
                    );
                out.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_x(px(8.))
                        .min_h(px(40.))
                        .pl(px(36.))
                        .pr(px(14.))
                        .text_color(pal.muted_fg)
                        .child(unknown_mark(pal))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(100.))
                                .child(format!("{why}{tried}")),
                        )
                        .when(a.env.connected(), |d| d.child(div().ml_auto().child(again))),
                )
            }
        }
    }

    fn limit_row(
        &self,
        a: &Account,
        w: &LimitWindow,
        picked: bool,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let r = a.reading.expect("it has limits");
        let clock = chrono::Local::now();
        let gone = r.passed(w, now());
        let on = colour(limits::level(w), pal);
        let part = if w.full { 1. } else { w.used as f32 / 1000. };
        let percent = if gone { "?".into() } else { limits::percent(w) };
        let resets = w.resets_at.map(|at| match gone {
            true => "reset".to_owned(),
            false => format!("resets {}", when(r.local(at), clock)),
        });
        let waits = self.waiting_for(a, w);
        let below = match (w.full_at.filter(|_| !gone), waits) {
            (_, 1) => Some(("1 thread waits".to_owned(), pal.muted_fg)),
            (_, 2..) => Some((format!("{waits} threads wait"), pal.muted_fg)),
            (Some(at), _) => {
                let s = format!("full at about {}", when(r.local(at), clock));
                Some((s, pal.warning_fg))
            }
            _ => None,
        };
        let pick = (a.key.clone(), w.short.clone());
        div()
            .id(SharedString::from(format!("limit-{:?}-{}", a.key, w.short)))
            .flex()
            // In a narrow window the times go below the bar.
            .flex_wrap()
            .items_center()
            .content_center()
            .gap_x(px(14.))
            .min_h(px(46.))
            .py(px(4.))
            .pl(px(36.))
            .pr(px(14.))
            .rounded(px(7.))
            .cursor_pointer()
            .map(|d| match picked {
                true => d.bg(pal.card),
                false => d.hover(|s| s.bg(pal.accent.opacity(0.4))),
            })
            .on_click(cx.listener(move |app, _, _, cx| {
                app.overview.limits.pick = Some(pick.clone());
                cx.notify();
            }))
            .child(
                div()
                    .flex_none()
                    .w(px(110.))
                    .truncate()
                    .child(w.long.clone()),
            )
            .child(div().flex_1().min_w(px(80.)).child(bar(
                8.,
                (!gone).then_some((part, on)),
                r.elapsed(w, now()).filter(|_| !gone),
                pal,
            )))
            .child(
                div()
                    .flex_none()
                    .w(px(40.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(match limits::level(w) {
                        _ if gone => pal.muted_fg,
                        Level::Calm => pal.foreground,
                        _ => on,
                    })
                    .child(percent),
            )
            .child(
                div()
                    .flex_none()
                    .ml_auto()
                    .w(px(130.))
                    .text_right()
                    .text_size(px(text::SM))
                    .text_color(pal.muted_fg)
                    .children(resets)
                    .children(below.map(|(s, c)| div().text_color(c).child(s))),
            )
            .into_any_element()
    }

    /// Threads that go on by themselves when `w` is reset.
    fn waiting_for(&self, a: &Account, w: &LimitWindow) -> usize {
        let Some(resets) = w.resets_at else { return 0 };
        let waits = |t: &&bunshn_protocol::Thread| {
            let stop = self.stop_of(&t.id);
            let at = stop.filter(|s| crate::limitstop::goes_on(s).is_some());
            // The time of the same reset differs by some seconds.
            let same = at.and_then(|s| s.resets_at);
            let env = &self.env_of_project(&t.project_id).cfg.id;
            t.provider == a.key.0
                && same.is_some_and(|at| (at - resets).abs() < 5 * 60_000)
                && a.on.iter().any(|e| e.cfg.id == *env)
        };
        self.threads.iter().filter(waits).count()
    }

    /// What the threads of an account without a plan cost since midnight.
    fn spent_today(&self, a: &Account) -> f64 {
        let midnight = Span::Today.since(now());
        let acts =
            a.on.iter()
                .filter_map(|e| self.overview.data.get(&e.cfg.id));
        acts.flatten()
            .filter(|act| self.ran_with(act).is_some_and(|t| t.provider == a.key.0))
            .flat_map(|act| &act.turns)
            .filter(|t| t.started_at >= midnight)
            .filter_map(|t| t.usage.as_ref())
            .map(|u| u.cost_usd)
            .sum()
    }

    fn ran_with(&self, act: &ThreadActivity) -> Option<&bunshn_protocol::Thread> {
        self.threads.iter().find(|t| t.id == act.thread_id)
    }

    /// The threads that used the limit since `since`, most first: cost, or tokens (`true`) when
    /// the harness tells no cost.
    fn used_by(
        &self,
        p: Provider,
        w: &LimitWindow,
        since: i64,
    ) -> (bool, Vec<(&bunshn_protocol::Thread, f64)>) {
        let mut out = Vec::new();
        for act in &self.overview.limits.acts {
            let Some(t) = self.ran_with(act).filter(|t| t.provider == p) else {
                continue;
            };
            let env = self.env_of_project(&t.project_id);
            let known = env.defaults.iter().find(|(x, ..)| *x == p);
            let default = known.and_then(|(_, m, _)| m.as_ref());
            let model = match &t.model {
                Some(id) => Model {
                    id: Some(id),
                    name: None,
                },
                None => Model {
                    id: default.map(|m| m.id.as_str()),
                    name: default.map(|m| m.name.as_str()),
                },
            };
            if !limits::counts(w, model) {
                continue;
            }
            let turns = act.turns.iter();
            let turns = turns.filter(|t| t.finished_at.is_none_or(|at| at >= since));
            let (mut cost, mut tokens) = (0., 0);
            for u in turns.filter_map(|t| t.usage.as_ref()) {
                cost += u.cost_usd;
                tokens += u.input_tokens + u.output_tokens;
            }
            out.push((t, cost, tokens as f64));
        }
        let by_tokens = out.iter().all(|(_, cost, _)| *cost == 0.);
        let value = |(t, cost, tokens)| (t, if by_tokens { tokens } else { cost });
        let mut out: Vec<_> = out
            .into_iter()
            .map(value)
            .filter(|(_, v)| *v > 0.)
            .collect();
        out.sort_by(|a, b| b.1.total_cmp(&a.1));
        (by_tokens, out)
    }

    fn limit_details(
        &self,
        a: &Account,
        w: &LimitWindow,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let r = a.reading.expect("it has limits");
        let (at, clock) = (now(), chrono::Local::now());
        let mut points = self.overview.limits.points.clone();
        let start = began(r, w);
        let first = points.first().map_or(at, |p| p.0);
        // Nothing was used when it began.
        points.splice(..0, start.filter(|s| *s < first).map(|s| (s, 0)));
        let t0 = start.unwrap_or(first).min(at - 60_000);
        let t1 = w.resets_at.map_or(at, |t| r.local(t)).max(at);
        let full = w.full_at.map(|t| r.local(t)).filter(|_| !r.passed(w, at));
        let (by_tokens, threads) = self.used_by(a.key.0, w, t0);
        let most = threads.first().map_or(1., |t| t.1);
        let more = threads.len().saturating_sub(THREADS);
        let rows =
            threads.iter().take(THREADS).map(|(t, v)| {
                let id = t.id.clone();
                div()
                    .id(SharedString::from(format!("limit-of-{}", t.id.0)))
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.open_thread(id.clone(), window, cx)
                    }))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(div().flex_1().min_w_0().truncate().child(t.title.clone()))
                            .child(div().flex_none().text_color(pal.muted_fg).child(
                                match by_tokens {
                                    true => crate::tokens(*v as u64),
                                    false => money(*v),
                                },
                            )),
                    )
                    .child(
                        div()
                            .h(px(4.))
                            .min_w(px(4.))
                            .w(relative((*v / most) as f32))
                            .rounded_full()
                            .bg(pal.primary),
                    )
            });
        let since = match by_tokens {
            true => format!("Tokens by thread since {}", when(t0, clock)),
            false => format!("Threads since {}", when(t0, clock)),
        };
        let threads = (!threads.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(since))
                .children(rows)
                .when(more > 0, |d| {
                    d.child(
                        div()
                            .text_color(pal.muted_fg)
                            .child(format!("and {more} more")),
                    )
                })
                .child(
                    div()
                        .pt(px(12.))
                        .border_t_1()
                        .border_color(pal.border)
                        .text_size(px(text::SM))
                        .text_color(pal.muted_fg)
                        .child(format!(
                            "Used outside Bunshn counts too, so these may not add up to {}.",
                            limits::percent(w)
                        )),
                )
        });
        div()
            .id("limit-details")
            .flex_none()
            .w(px(INSPECTOR))
            .h_full()
            .overflow_y_scroll()
            .border_l_1()
            .border_color(pal.border)
            .bg(pal.sidebar)
            .p_4()
            .flex()
            .flex_col()
            .gap(px(20.))
            .text_size(px(text::MD))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(text::XL))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(icon(providers::glyph(a.key.0)).with_size(Size::Size(px(glyph::MD))))
                    .child(div().min_w_0().truncate().child(match w.long.as_str() {
                        s if s.ends_with("-hour") => format!("{s} limit"),
                        s => s.to_owned(),
                    })),
            )
            .child(curve(points, (t0, t1), at, full, pal))
            .children(threads)
            .into_any_element()
    }
}

/// How the limit filled up from `t0` to `now`, and dashed how it goes on until `full`.
fn curve(
    points: Vec<(i64, u32)>,
    (t0, t1): (i64, i64),
    now: i64,
    full: Option<i64>,
    pal: &Palette,
) -> Div {
    const TOP: f32 = 14.;
    const HEIGHT: f32 = 170.;
    let clock = chrono::Local::now();
    let at = move |t: i64| ((t - t0) as f32 / (t1 - t0).max(1) as f32).clamp(0., 1.);
    let part = at(now);
    let (line, grid, mark, ahead) = (pal.primary, pal.border, pal.foreground, pal.warning_fg);
    let chart = canvas(
        |_, _, _| (),
        move |b, _, window, _| {
            let base = HEIGHT - 4.;
            let y = |used: u32| base - (base - TOP) * used.min(1000) as f32 / 1000.;
            let spot = |t: i64, used: u32| b.origin + point(b.size.width * at(t), px(y(used)));
            for used in [0, 500, 1000] {
                let row = Bounds::new(spot(t0, used), size(b.size.width, px(1.)));
                window.paint_quad(fill(row, grid));
            }
            let dot = |window: &mut Window, p: Point<Pixels>, r: f32, c: Hsla| {
                let dot = Bounds::centered_at(p, size(px(2. * r), px(2. * r)));
                window.paint_quad(fill(dot, c).corner_radii(px(r)));
            };
            for piece in pieces(&points, (t1 - t0) / 10) {
                let [(from, _), .., (to, _)] = piece else {
                    dot(window, spot(piece[0].0, piece[0].1), 2., line);
                    continue;
                };
                let mut area = PathBuilder::fill();
                let mut over = PathBuilder::stroke(px(2.));
                area.move_to(spot(*from, 0));
                for (i, (t, used)) in piece.iter().enumerate() {
                    area.line_to(spot(*t, *used));
                    match i {
                        0 => over.move_to(spot(*t, *used)),
                        _ => over.line_to(spot(*t, *used)),
                    }
                }
                area.line_to(spot(*to, 0));
                area.close();
                if let Ok(p) = area.build() {
                    window.paint_path(p, line.opacity(0.2));
                }
                if let Ok(p) = over.build() {
                    window.paint_path(p, line);
                }
            }
            if let (Some(full), Some((t, used))) = (full, points.last()) {
                let mut path = PathBuilder::stroke(px(2.)).dash_array(&[px(4.), px(4.)]);
                path.move_to(spot(*t, *used));
                path.line_to(spot(full, 1000));
                if let Ok(p) = path.build() {
                    window.paint_path(p, ahead);
                }
                dot(window, spot(full, 1000), 4., ahead);
            }
            let tick = Bounds::new(
                spot(now, 1000) - point(px(1.), px(6.)),
                size(px(2.), px(base - TOP + 6.)),
            );
            window.paint_quad(fill(tick, mark));
        },
    )
    .w_full()
    .h(px(HEIGHT));
    let small = || div().text_size(px(text::XS)).text_color(pal.muted_fg);
    let level = |s: &'static str, y: f32| small().absolute().right_0().top(px(y)).child(s);
    let ends = |left: bool, s: String| {
        let d = small().absolute().top_0();
        if left { d.left_0() } else { d.right_0() }.child(s)
    };
    div()
        .child(
            div()
                .relative()
                .child(chart)
                .child(level("100%", -3.))
                .child(level("50%", TOP + (HEIGHT - 4. - TOP) / 2. - 17.)),
        )
        .child(
            div()
                .relative()
                .h(px(18.))
                .when(part > 0.25, |d| d.child(ends(true, when(t0, clock))))
                .when(part < 0.7, |d| d.child(ends(false, when(t1, clock))))
                .child(
                    small()
                        .absolute()
                        .top_0()
                        .left(relative(part))
                        .ml(px(-20.))
                        .w(px(40.))
                        .text_center()
                        .text_color(pal.foreground)
                        .child("now"),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::{
        BunshnApp, HOUR, LimitState, LimitWindow, Provider, Reading, accounts, now, pieces,
    };
    use crate::{
        drawn,
        env::{Env, EnvConfig},
        net::{Cmd, Status},
        overview::Lens,
    };
    use bunshn_protocol::{
        AccountLimits, HarnessInfo, LimitReading, LimitStop, Request, Response, ThreadActivity,
        ThreadId, TurnId, TurnInfo, Usage,
    };
    use gpui_kit::{TestAppContext, VisualTestContext, px};

    fn read(used: u32, ago: i64, account: Option<&str>) -> AccountLimits {
        let window = |short: &str, hours: i64, models: &[&str]| LimitWindow {
            short: short.into(),
            long: short.into(),
            used,
            full: false,
            resets_at: Some(now() + hours / 2 * HOUR),
            minutes: Some(hours as u32 * 60),
            models: models.iter().map(|m| (*m).into()).collect(),
            full_at: None,
        };
        AccountLimits {
            provider: Provider::ClaudeCode,
            plan: Some("max".into()),
            state: LimitState::Known(vec![
                window("5h", 5, &[]),
                window("7d Fable", 168, &["Fable"]),
            ]),
            read_at: now() - ago,
            now: now(),
            account: account.map(str::to_owned),
        }
    }

    fn machine(id: &str, status: Status, l: Option<AccountLimits>) -> Env {
        Env {
            cfg: EnvConfig {
                id: id.into(),
                name: id.into(),
                ..EnvConfig::local()
            },
            status,
            version: None,
            cmds: async_channel::unbounded().0,
            harnesses: Some(vec![HarnessInfo {
                provider: Provider::ClaudeCode,
                path: "claude".into(),
                version: Some("1".into()),
            }]),
            defaults: Vec::new(),
            runs: Default::default(),
            lists: Vec::new(),
            failed: Vec::new(),
            limits: l.map(|l| Reading::new(l, now())).into_iter().collect(),
            auto_resume: false,
            goal_cap: Default::default(),
            suggests: None,
        }
    }

    #[test]
    fn an_account_on_two_machines_is_shown_once() {
        let min = 60_000;
        let off = || Status::Connecting;
        let on = || Status::Connected;
        let says = |envs: &[Env]| -> Vec<String> {
            let of = accounts(envs, now());
            of.iter()
                .map(|a| {
                    let on: Vec<_> = a.on.iter().map(|e| e.cfg.id.as_str()).collect();
                    let said = match a.windows(now()) {
                        Ok(w) => w[0].used.to_string(),
                        Err(why) => why.unwrap_or("no limit".into()),
                    };
                    format!("{}: {said}", on.join("+"))
                })
                .collect()
        };
        let a = || machine("a", on(), Some(read(300, 4 * min, Some("x"))));
        let b = |s| machine("b", s, Some(read(400, min, Some("x"))));
        assert_eq!(says(&[a(), b(on())]), ["a+b: 400"], "the newest reading");
        assert_eq!(says(&[a(), b(off())]), ["a: 300"]);
        let other = machine("c", on(), Some(read(500, min, Some("y"))));
        assert_eq!(says(&[a(), other]), ["a: 300", "c: 500"]);
        // Nobody says that these are the same account.
        let [d, e] = ["d", "e"].map(|id| machine(id, on(), Some(read(1, min, None))));
        assert_eq!(says(&[d, e]), ["d: 1", "e: 1"]);
        // Never an old number.
        let old = machine("f", on(), Some(read(1, 11 * min, None)));
        assert_eq!(
            says(&[b(off()), old, machine("g", on(), None)]),
            [
                "b: This machine is offline.",
                "f: The last reading is too old.",
                "g: Not read yet."
            ]
        );
    }

    #[test]
    fn a_gap_in_the_readings_stays_a_gap() {
        let points = [(0, 0), (5, 10), (9, 20), (30, 50), (50, 60), (52, 61)];
        let ends: Vec<_> = pieces(&points, 10)
            .iter()
            .map(|p| (p[0].0, p[p.len() - 1].0))
            .collect();
        assert_eq!(ends, [(0, 9), (30, 30), (50, 52)]);
        assert!(pieces(&[], 10).is_empty());
    }

    fn ran(thread: &str, hours_ago: i64, cost_usd: f64) -> ThreadActivity {
        let at = now() - hours_ago * HOUR;
        let thread_id = ThreadId(thread.into());
        ThreadActivity {
            thread_id: thread_id.clone(),
            turns: vec![TurnInfo {
                turn_id: TurnId("t".into()),
                thread_id,
                started_at: at,
                finished_at: Some(at),
                ok: Some(true),
                has_checkpoint: false,
                reverted: false,
                files_changed: 0,
                additions: 0,
                deletions: 0,
                usage: Some(Usage {
                    input_tokens: 10,
                    output_tokens: 5,
                    cost_usd,
                    context_used: None,
                    context_window: None,
                }),
            }],
            waits: Vec::new(),
        }
    }

    #[gpui_kit::test]
    fn the_lens_asks_once_and_lists_what_ran(cx: &mut TestAppContext) {
        let (app, cx) = drawn::app(cx);
        cx.simulate_resize(gpui_kit::size(px(1200.), px(800.)));
        let (net, sent) = async_channel::unbounded::<Cmd>();
        let asked = || -> Vec<Cmd> { std::iter::from_fn(|| sent.try_recv().ok()).collect() };
        let draw = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
        };
        app.update(cx, |app, cx| {
            app.limits.front = false;
            app.envs[0].cmds = net;
            app.envs[0].status = Status::Connected;
            app.envs[0].harnesses = machine("a", Status::Connected, None).harnesses;
            app.threads = (1..=3).map(drawn::working).collect::<Vec<_>>().into();
            app.threads[1].model = Some("claude-fable-5".into());
            app.open_limit_lens(cx);
        });
        draw(cx);
        let limits = |c: &Cmd| matches!(c.req, Request::PlanLimits { start: true, .. });
        assert!(!asked().iter().any(limits), "never in the background");
        app.update(cx, |app, cx| app.limits_front(true, cx));
        draw(cx);
        draw(cx);
        let mut one = asked();
        one.retain(limits);
        assert_eq!(one.len(), 1);
        let reply = Response::PlanLimits(read(820, 0, None));
        one.remove(0).reply.try_send(Ok(reply)).unwrap();
        cx.run_until_parked();
        draw(cx);
        draw(cx);
        let answer = |asked: Vec<Cmd>| {
            let mut names = Vec::new();
            for c in asked {
                let reply = match c.req {
                    Request::LimitHistory { name, .. } => {
                        names.push(name);
                        let at = now() - HOUR;
                        Response::LimitHistory(vec![LimitReading { at, used: 300 }])
                    }
                    Request::Overview { .. } => Response::Overview(vec![
                        ran("t1", 1, 2.),
                        ran("t2", 1, 3.),
                        ran("t3", 20, 9.),
                        ran("gone", 1, 9.),
                    ]),
                    other => panic!("{other:?}"),
                };
                c.reply.try_send(Ok(reply)).unwrap();
            }
            names
        };
        assert_eq!(answer(asked()), ["5h"], "the first one is selected");
        cx.run_until_parked();
        let used = |app: &BunshnApp| -> Vec<(String, f64)> {
            let all = accounts(&app.envs, now());
            let pick = app.overview.limits.pick.as_ref().map_or("5h", |p| &p.1);
            let windows = all[0].windows(now()).unwrap();
            let w = windows.iter().find(|w| w.short == pick).unwrap();
            let since = super::began(all[0].reading.unwrap(), w).unwrap();
            let (_, list) = app.used_by(Provider::ClaudeCode, w, since);
            list.iter().map(|(t, v)| (t.id.0.clone(), *v)).collect()
        };
        app.update(cx, |app, _| {
            assert_eq!(app.overview.limits.points.len(), 1);
            let all = accounts(&app.envs, now());
            let w = &all[0].windows(now()).unwrap()[0];
            assert_eq!(app.waiting_for(&all[0], w), 0);
            let stop = |n: i64, resume_at| LimitStop {
                thread_id: ThreadId(format!("t{n}")),
                name: "5-hour".into(),
                resets_at: w.resets_at.map(|at| at + 20_000),
                resume_at,
                held: false,
                tries: 0,
            };
            // The second one waits for the user, not for the reset.
            let stops = vec![stop(1, w.resets_at), stop(2, None)];
            let w = w.clone();
            app.put_stops(&Default::default(), stops);
            let all = accounts(&app.envs, now());
            assert_eq!(app.waiting_for(&all[0], &w), 1);
            assert_eq!(used(app), [("t2".into(), 3.), ("t1".into(), 2.)]);
        });
        draw(cx);
        assert!(
            asked().is_empty(),
            "nothing more is asked while nothing changes"
        );

        // The limit of one model lists the threads with that model.
        app.update(cx, |app, cx| {
            let key = accounts(&app.envs, now())[0].key.clone();
            app.overview.limits.pick = Some((key, "7d Fable".into()));
            cx.notify();
        });
        draw(cx);
        assert_eq!(answer(asked()), ["7d Fable"]);
        cx.run_until_parked();
        app.read_with(cx, |app, _| {
            assert_eq!(used(app), [("t2".into(), 3.)]);
            assert!(app.overview.lens == Lens::Limits);
        });
    }
}
