//! A thread that a usage limit stopped: the card in place of its error, the mark on its sidebar
//! row, and the switch that goes on after every reset. The server does the going on
//! (`resume.rs` there).

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    time::Duration,
};

use bunshn_client::limits::{self, Model, Ring};
use bunshn_protocol::{Effort, LimitStop, Provider, Request, RunsWith, ThreadId};
use gpui_kit::component::{
    Disableable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenuItem},
    switch::Switch,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    BunshnApp,
    env::{Env, EnvId},
    limits::when,
    modelpick::PickTarget,
    providers,
    sidebar::icon,
    theme::{Palette, glyph, palette, text},
};

/// The server goes on this long after a reset.
const AFTER: i64 = 60_000;
/// After so many tries in a row that got nowhere the server asks again.
const TRIES: u32 = 3;

#[derive(Default)]
pub struct Stops {
    by: HashMap<ThreadId, LimitStop>,
    /// The thread whose card had the other harnesses asked how much room they have.
    asked: RefCell<Option<ThreadId>>,
    /// A redraw is due for the minutes on the card.
    ticking: Cell<bool>,
    /// What the card's picker has picked.
    pick: Option<GoPick>,
    /// Told to go on, and the stop has not changed since.
    going: HashSet<ThreadId>,
    /// Why the server would not.
    failed: Vec<(ThreadId, String)>,
}

pub(crate) struct GoPick {
    pub thread: ThreadId,
    pub runs: RunsWith,
}

impl Stops {
    pub fn retain(&mut self, live: impl Fn(&ThreadId) -> bool) {
        self.by.retain(|id, _| live(id));
    }
}

fn now() -> i64 {
    chrono::Local::now().timestamp_millis()
}

/// When the thread goes on by itself.
pub(crate) fn goes_on(s: &LimitStop) -> Option<i64> {
    if s.held { s.resets_at } else { s.resume_at }
}

/// "5-hour limit, goes on at 16:40".
pub(crate) fn in_a_line(s: &LimitStop) -> String {
    let limit = match s.name.as_str() {
        "" => "Usage limit".to_owned(),
        name => format!("{name} limit"),
    };
    match (goes_on(s), s.resets_at) {
        (Some(t), _) => format!("{limit}, goes on {}", at(t)),
        (None, Some(t)) => format!("{limit}, resets {}", at(t)),
        (None, None) => limit,
    }
}

/// "at 16:40", "on Wed 21:00".
pub(crate) fn at(ms: i64) -> String {
    let when = when(ms, chrono::Local::now());
    let today = when.chars().next().is_some_and(|c| c.is_ascii_digit()) && when.contains(':');
    format!("{} {when}", if today { "at" } else { "on" })
}

/// "47 minutes", "3 hours", "4 days".
fn span(ms: i64) -> String {
    let minutes = (ms.max(0) + 59_999) / 60_000;
    let (n, unit) = match minutes {
        0..=99 => (minutes.max(1), "minute"),
        100..=2879 => ((minutes + 30) / 60, "hour"),
        _ => ((minutes + 720) / 1440, "day"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

fn title(s: &LimitStop) -> String {
    match s.name.as_str() {
        "" => "Usage limit reached".to_owned(),
        name => format!("{name} limit reached"),
    }
}

/// The card's title and the line below it, for a thread of `harness`.
fn words(s: &LimitStop, harness: &str, now: i64) -> (String, String) {
    let reset = match s.resets_at {
        Some(t) if t > now => format!("It resets {}, in {}.", at(t), span(t - now)),
        Some(t) => format!("It was to reset {}.", at(t)),
        None => format!("{harness} did not say when it resets."),
    };
    if s.held {
        return (title(s), format!("{reset} {harness} goes on by itself."));
    }
    match s.resume_at {
        Some(t) => (
            format!("Goes on {}", at(t)),
            format!("{}. {reset}", title(s)),
        ),
        None if s.tries >= TRIES => (
            title(s),
            format!("Went on {} times in vain. {reset}", s.tries),
        ),
        None => (title(s), reset),
    }
}

impl BunshnApp {
    /// What a machine says of all its threads, which are `of`.
    pub(crate) fn put_stops(&mut self, of: &HashSet<ThreadId>, new: Vec<LimitStop>) {
        self.stops.by.retain(|id, _| !of.contains(id));
        // What was on its way went with the connection.
        self.stops.going.retain(|id| !of.contains(id));
        let new = new.into_iter().map(|s| (s.thread_id.clone(), s));
        self.stops.by.extend(new);
    }

    /// Gives back the stop there was before.
    pub(crate) fn stop_changed(
        &mut self,
        id: ThreadId,
        stop: Option<LimitStop>,
    ) -> Option<LimitStop> {
        self.stops.going.remove(&id);
        if stop.is_none() {
            self.stops.failed.retain(|(x, _)| *x != id);
        }
        match stop {
            Some(s) => self.stops.by.insert(id, s),
            None => self.stops.by.remove(&id),
        }
    }

    pub(crate) fn stop_of(&self, id: &ThreadId) -> Option<&LimitStop> {
        self.stops.by.get(id)
    }

    /// The limit that stops the thread on screen.
    pub(crate) fn stop_on_screen(&self) -> Option<&LimitStop> {
        let id = self.selected.as_ref().filter(|_| self.draft.is_none())?;
        self.stops.by.get(id)
    }

    /// In place of the age on the thread's row: when it goes on, or that the user has to say so.
    pub(crate) fn stop_mark(&self, id: &ThreadId, pal: &Palette) -> Option<AnyElement> {
        let s = self.stops.by.get(id)?;
        let (glyph_name, label, tone) = match goes_on(s) {
            Some(t) => ("clock", when(t, chrono::Local::now()), pal.muted_fg),
            None => ("hourglass", "limit".to_owned(), pal.warning_fg),
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(px(text::XS))
                .text_color(tone)
                .child(icon(glyph_name).with_size(Size::Size(px(glyph::SM))))
                .child(label)
                .into_any_element(),
        )
    }

    /// The switch "Always go on after a reset" of the machine `env`.
    pub(crate) fn always_switch(
        &self,
        id: impl Into<ElementId>,
        env: EnvId,
        cx: &mut Context<Self>,
    ) -> Switch {
        let e = self.env(&env);
        Switch::new(id)
            .checked(e.is_some_and(|e| e.auto_resume))
            .disabled(!e.is_some_and(|e| e.connected()))
            .on_click(cx.listener(move |app, on: &bool, _, cx| {
                app.set_always(&env, *on);
                cx.notify();
            }))
    }

    fn set_always(&mut self, env: &EnvId, on: bool) {
        if let Some(e) = self.env_mut(env) {
            e.dispatch(Request::SetAutoResume { on });
            // The server says so to everybody; until then the switch does not jump back.
            e.auto_resume = on;
        }
    }

    /// For Settings: the switch of each machine, with the machine's name when there are several.
    pub(crate) fn always_switches(&self, cx: &mut Context<Self>) -> Vec<(String, Switch)> {
        let several = self.envs.len() > 1;
        let one = |e: &Env| {
            let title = match several {
                true => format!("Always go on after a reset on {}", e.cfg.name),
                false => "Always go on after a reset".to_owned(),
            };
            let id = SharedString::from(format!("always-go-on-{}", e.cfg.id));
            (title, self.always_switch(id, e.cfg.id.clone(), cx))
        };
        self.envs.iter().map(one).collect()
    }

    /// Once for each card: how much room the other harnesses have, and a redraw each minute, for
    /// "in 47 minutes", while it is on screen.
    fn stop_seen(&self, id: &ThreadId, env: &EnvId, others: &[Provider], cx: &mut Context<Self>) {
        if self.stops.asked.borrow().as_ref() != Some(id) {
            *self.stops.asked.borrow_mut() = Some(id.clone());
            let (this, env, others) = (cx.entity(), env.clone(), others.to_vec());
            cx.defer(move |cx| {
                this.update(cx, |app, cx| {
                    for p in others {
                        app.limits_ask(&env, p, false, true, cx);
                    }
                })
            });
        }
        if !self.stops.ticking.replace(true) {
            cx.spawn(async move |this, cx| {
                let timer = cx.background_executor();
                timer.timer(Duration::from_secs(60)).await;
                this.update(cx, |app, cx| {
                    app.stops.ticking.set(false);
                    if app.stop_on_screen().is_some() {
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    pub(crate) fn render_stop(&self, s: &LimitStop, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let Some(t) = self.selected_thread() else {
            return div().into_any_element();
        };
        let env = self.env_of_project(&t.project_id);
        let (env_id, live) = (env.cfg.id.clone(), env.connected());
        let others: Vec<Provider> = providers::HARNESSES
            .iter()
            .filter(|h| h.provider != t.provider && self.settings.harness_enabled(h.key))
            .map(|h| h.provider)
            .filter(|p| env.has(*p) == Some(true))
            .collect();
        self.stop_seen(&s.thread_id, &env_id, &others, cx);

        let now = now();
        let (title, line) = words(s, providers::label(t.provider), now);
        let id = &s.thread_id;
        let going = self.stops.going.contains(id);
        let button = |key: &'static str, label: String, req: Request| {
            let goes = matches!(req, Request::GoOn { .. });
            let id = id.clone();
            Button::new(key)
                .label(label)
                .disabled(!live || (goes && going))
                .on_click(cx.listener(move |app, _, _, cx| match goes {
                    true => app.go_on(id.clone(), req.clone(), cx),
                    false => app.fire(req.clone(), cx),
                }))
        };
        let go_on = Request::GoOn {
            thread_id: id.clone(),
            provider: None,
        };
        let mut acts: Vec<AnyElement> = Vec::new();
        if s.held {
            let stop = Request::Interrupt {
                thread_id: id.clone(),
            };
            acts.push(button("stop-held", "Stop".into(), stop).into_any_element());
        } else if s.resume_at.is_some() {
            acts.push(button("go-on-now", "Go on now".into(), go_on).into_any_element());
            let cancel = Request::CancelResume {
                thread_id: id.clone(),
            };
            let cancel = button("cancel-resume", "Cancel".into(), cancel).ghost();
            acts.push(cancel.into_any_element());
        } else {
            let first = match s.resets_at.map(|t| t + AFTER).filter(|t| *t > now) {
                Some(t) => {
                    let plan = Request::ResumeAtReset {
                        thread_id: id.clone(),
                    };
                    button("go-on-later", format!("Go on {}", at(t)), plan).icon(icon("clock"))
                }
                None => button("go-on-now", "Go on now".into(), go_on),
            };
            acts.push(first.primary().into_any_element());
            // An older server is told only which harness.
            if env.runs.get().is_some() {
                acts.push(self.go_on_with(live && !going, cx));
            } else if !others.is_empty() {
                acts.push(self.other_harness(id, &env_id, others, live && !going, cx));
            }
        }
        let planned = s.resume_at.is_some();
        div()
            .debug_selector(|| "stop-card".into())
            .flex()
            .items_start()
            .gap(px(12.))
            .p(px(14.))
            .rounded(px(10.))
            .border_1()
            .border_color(pal.border)
            .bg(pal.card)
            .child(
                icon(if planned { "clock" } else { "hourglass" })
                    .with_size(Size::Size(px(glyph::MD)))
                    .mt(px(2.))
                    .text_color(if planned {
                        pal.muted_fg
                    } else {
                        pal.warning_fg
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_x(px(12.))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(text::MD))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            // What the harness does by itself no switch of ours changes.
                            .when(!s.held, |d| {
                                d.child(
                                    div()
                                        .flex()
                                        .flex_none()
                                        .items_center()
                                        .gap(px(8.))
                                        .text_size(px(text::SM))
                                        .text_color(pal.muted_fg)
                                        .child("Always go on after a reset")
                                        .child(self.always_switch("always-go-on", env_id, cx)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(text::SM))
                            .text_color(pal.muted_fg)
                            .child(line),
                    )
                    .children(self.go_error().map(|why| {
                        div()
                            .debug_selector(|| "stop-error".into())
                            .text_size(px(text::SM))
                            .text_color(pal.error_fg)
                            .child(why.to_owned())
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(8.))
                            .mt(px(8.))
                            .children(acts),
                    ),
            )
            .into_any_element()
    }

    /// The one picker for harness, model, effort and extra mode, with "Go on" below.
    fn go_on_with(&self, live: bool, cx: &mut Context<Self>) -> AnyElement {
        let trigger = Button::new("go-on-with")
            .icon(icon("bot"))
            .label("Switch harness or model")
            .dropdown_caret(true)
            .disabled(!live);
        let pick = self.pick_popover(
            PickTarget::GoOn,
            &crate::msgbox::Seat::Main,
            trigger,
            260.,
            Anchor::BottomLeft,
            cx,
        );
        div()
            .debug_selector(|| "go-on-pick".into())
            .child(pick)
            .into_any_element()
    }

    /// The thread goes on with another harness, which gets the conversation.
    fn other_harness(
        &self,
        id: &ThreadId,
        env: &EnvId,
        others: Vec<Provider>,
        live: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (app, id, env) = (cx.entity(), id.clone(), env.clone());
        Button::new("other-harness")
            .icon(icon("bot"))
            .label("Use another harness")
            .dropdown_caret(true)
            .disabled(!live)
            .dropdown_menu(move |menu, _, cx| {
                others.iter().fold(menu, |m, p| {
                    let (room, full) = app.read(cx).room(&env, *p);
                    let (app, id, p) = (app.clone(), id.clone(), *p);
                    let item = PopupMenuItem::element(move |_, cx| {
                        let pal = palette(cx);
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .w(px(230.))
                            .when(full, |d| d.text_color(pal.muted_fg))
                            .child(icon(providers::glyph(p)).with_size(Size::Size(px(glyph::MD))))
                            .child(div().flex_1().child(providers::label(p)))
                            .child(
                                div()
                                    .text_size(px(text::SM))
                                    .text_color(pal.muted_fg)
                                    .child(room.clone()),
                            )
                    });
                    m.item(item.on_click(move |_, _, cx| {
                        app.update(cx, |app, cx| {
                            app.last_provider = p;
                            let req = Request::GoOn {
                                thread_id: id.clone(),
                                provider: Some(p),
                            };
                            app.go_on(id.clone(), req, cx);
                        });
                    }))
                })
            })
            .into_any_element()
    }

    /// "93% left", "full until 17:05", "API key" or "unknown", and whether it is full.
    pub(crate) fn room(&self, env: &str, p: Provider) -> (String, bool) {
        let unknown = || ("unknown".to_owned(), false);
        let Some(env) = self.env(env) else {
            return unknown();
        };
        if let Some(full) = self.full_until(env, p) {
            return (full, true);
        }
        let any = Model {
            id: None,
            name: None,
        };
        match limits::ring(env.reading(p), p, any, env.connected(), now()) {
            Ring::Limit(w) => (
                format!("{}% left", 100 - (w.used.min(1000) + 5) / 10),
                false,
            ),
            Ring::NoLimit => ("API key".to_owned(), false),
            Ring::Unknown(_) => unknown(),
        }
    }
}

impl BunshnApp {
    /// Open the card's picker, as its button does.
    #[cfg(test)]
    pub(crate) fn open_go_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_pick(PickTarget::GoOn, window, cx);
        cx.notify();
    }

    /// What is picked for the stopped thread on screen.
    pub(crate) fn go_pick(&self) -> Option<&GoPick> {
        let pick = self.stops.pick.as_ref();
        pick.filter(|g| {
            self.stop_on_screen()
                .is_some_and(|s| s.thread_id == g.thread)
        })
    }

    /// The picker opens with what the thread runs with now. Only a server that announced
    /// `RunDefaults` can be told a pick.
    pub(crate) fn start_go_pick(&mut self, cx: &mut Context<Self>) {
        self.stops.pick = None;
        if self.stop_on_screen().is_none() {
            return;
        }
        let Some(t) = self.selected_thread() else {
            return;
        };
        let env = self.env_of_project(&t.project_id);
        if env.runs.get().is_none() {
            return;
        }
        let env_id = env.cfg.id.clone();
        let (thread, own) = (t.id.clone(), t.provider);
        let runs = RunsWith {
            provider: own,
            model: t.model.clone(),
            effort: t.effort,
            extra: self.thread_extra(t),
        };
        self.stops.pick = Some(GoPick { thread, runs });
        // For the room beside its own harness too.
        self.limits_ask(&env_id, own, false, true, cx);
        for (_, p) in self.enabled_providers(None) {
            self.limits_ask(&env_id, p, false, true, cx);
        }
    }

    /// Another harness starts from your defaults for it; the thread's own keeps what it has.
    pub(crate) fn pick_go(
        &mut self,
        provider: Provider,
        model: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(picked) = self.go_pick().map(|g| g.runs.clone()) else {
            return;
        };
        let own = self.selected_thread().filter(|t| t.provider == provider);
        let runs = match own {
            _ if picked.provider == provider => picked,
            Some(t) => RunsWith {
                provider,
                model: None,
                effort: t.effort,
                extra: self.thread_extra(t),
            },
            None => self.user_runs(provider),
        };
        if let Some(g) = &mut self.stops.pick {
            g.runs = RunsWith { model, ..runs };
        }
        cx.notify();
    }

    pub(crate) fn set_go_effort(&mut self, effort: Option<Effort>, cx: &mut Context<Self>) {
        if let Some(g) = &mut self.stops.pick {
            g.runs.effort = effort;
        }
        cx.notify();
    }

    pub(crate) fn set_go_extra(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(g) = &mut self.stops.pick {
            g.runs.extra = on;
        }
        cx.notify();
    }

    pub(crate) fn go_on_picked(&mut self, cx: &mut Context<Self>) {
        let Some(g) = self.go_pick() else { return };
        let (thread_id, runs) = (g.thread.clone(), g.runs.clone());
        self.pick.open = None;
        self.last_provider = runs.provider;
        let req = Request::GoOnWith {
            thread_id: thread_id.clone(),
            provider: runs.provider,
            model: runs.model,
            effort: runs.effort,
            extra: runs.extra,
        };
        self.go_on(thread_id, req, cx);
    }

    /// Whether the thread on screen is already on its way.
    pub(crate) fn going_on(&self) -> bool {
        let stop = self.stop_on_screen();
        stop.is_some_and(|s| self.stops.going.contains(&s.thread_id))
    }

    /// Why the thread on screen did not go on.
    pub(crate) fn go_error(&self) -> Option<&str> {
        let id = &self.stop_on_screen()?.thread_id;
        let failed = self.stops.failed.iter().find(|(x, _)| x == id);
        failed.map(|(_, why)| why.as_str())
    }

    /// Send what makes a stopped thread go on, once until it is answered and the stop changes.
    fn go_on(&mut self, id: ThreadId, req: Request, cx: &mut Context<Self>) {
        if self.stops.going.contains(&id) {
            return;
        }
        let Some(rx) = self.dispatch(req) else {
            return;
        };
        self.stops.going.insert(id.clone());
        self.stops.failed.retain(|(x, _)| *x != id);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let reply = rx.recv().await.ok();
            this.update(cx, |app, cx| {
                match reply {
                    // The card goes, or says something new.
                    Some(Ok(_)) => return,
                    Some(Err(why)) if app.stops.by.contains_key(&id) => {
                        app.stops.failed.push((id.clone(), why));
                    }
                    other => app.on_reply(other, cx),
                }
                app.stops.going.remove(&id);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{
        Effort, EphemeralEvent, Event, HarnessInfo, LimitStop, Provider, Request, Response,
        ThreadId, ThreadStatus,
    };
    use gpui_kit::{Context, Entity, TestAppContext, VisualTestContext};

    use super::{AFTER, TRIES, now, span, words};
    use crate::{BunshnApp, drawn, env::EnvConfig, net::NetEvent, net::Status};

    fn stop() -> LimitStop {
        LimitStop {
            thread_id: ThreadId("t1".into()),
            name: "5-hour".into(),
            resets_at: Some(now() + 47 * 60_000),
            resume_at: None,
            held: false,
            tries: 0,
        }
    }

    #[test]
    fn the_card_says_what_happens_next() {
        let now = 1_000_000_000_000;
        let mut s = LimitStop {
            resets_at: Some(now + 47 * 60_000),
            ..stop()
        };
        let say = |s: &LimitStop| words(s, "Codex", now);
        let (title, line) = say(&s);
        assert_eq!(title, "5-hour limit reached");
        assert!(line.ends_with(", in 47 minutes."), "{line}");
        s.resume_at = s.resets_at.map(|t| t + AFTER);
        let (title, line) = say(&s);
        assert!(title.starts_with("Goes on "), "{title}");
        assert!(line.starts_with("5-hour limit reached. It resets "));
        // The harness waits by itself, whatever else is known.
        (s.resume_at, s.held) = (None, true);
        assert!(say(&s).1.ends_with("Codex goes on by itself."));
        (s.held, s.tries) = (false, TRIES);
        assert!(say(&s).1.starts_with("Went on 3 times in vain."));
        // Nothing is made up.
        (s.tries, s.resets_at, s.name) = (0, None, String::new());
        let unknown = "Codex did not say when it resets.";
        assert_eq!(say(&s), ("Usage limit reached".into(), unknown.into()));
        s.resets_at = Some(now - 1);
        assert!(say(&s).1.starts_with("It was to reset "));
    }

    #[test]
    fn a_wait_is_said_in_one_unit() {
        let said = [1, 60, 99, 100, 1440, 2880, 10_000].map(|m| span(m * 60_000));
        let want = [
            "1 minute",
            "60 minutes",
            "99 minutes",
            "2 hours",
            "24 hours",
            "2 days",
            "7 days",
        ];
        assert_eq!(said, want);
    }

    #[gpui_kit::test]
    fn each_machine_has_a_switch_of_its_own(cx: &mut TestAppContext) {
        let (app, cx) = drawn::app(cx);
        let titles = |app: &BunshnApp, cx: &mut Context<BunshnApp>| {
            let all = app.always_switches(cx).into_iter();
            all.map(|(title, _)| title).collect::<Vec<_>>()
        };
        let (net, sent) = async_channel::unbounded();
        let (other, theirs) = async_channel::unbounded();
        app.update(cx, |app, cx| {
            assert_eq!(titles(app, cx), ["Always go on after a reset"]);
            let mut cfg = EnvConfig::local();
            (cfg.id, cfg.name) = ("far".into(), "Laptop".into());
            let mut far = crate::start_env(cfg, &app.data_dir, &app.net_tx, cx);
            far.cmds = other;
            app.envs.push(far);
            app.envs[0].cmds = net;
            let both = [
                "Always go on after a reset on This computer",
                "Always go on after a reset on Laptop",
            ];
            assert_eq!(titles(app, cx), both);
            app.set_always(&"far".into(), true);
            assert_eq!([0, 1].map(|i| app.envs[i].auto_resume), [false, true]);
        });
        let to_far = theirs.try_recv().unwrap().req;
        assert!(matches!(to_far, Request::SetAutoResume { on: true }));
        assert!(sent.try_recv().is_err());
    }

    #[gpui_kit::test]
    fn the_card_stands_in_for_the_error(cx: &mut TestAppContext) {
        let (app, cx) = drawn::app(cx);
        let mut hear = |event: Event| {
            app.update_in(cx, |app, window, cx| {
                let env = app.envs[0].cfg.id.clone();
                if app.threads.is_empty() {
                    app.put_project(env.clone(), drawn::project("p", "t1"));
                    app.threads = vec![drawn::working(1)];
                    app.threads[0].status = bunshn_protocol::ThreadStatus::Idle;
                    app.selected = Some(app.threads[0].id.clone());
                }
                app.apply(env, NetEvent::Event(event), window, cx);
                cx.notify();
            });
            cx.run_until_parked();
            let on = app.read_with(cx, |app, _| app.envs[0].auto_resume);
            (cx.debug_bounds("stop-card").is_some(), on)
        };
        let changed = |stop| Event::LimitStopChanged {
            thread_id: ThreadId("t1".into()),
            stop,
        };
        // There is no error on record, as after a start of the app.
        assert_eq!(hear(changed(Some(stop()))), (true, false));
        assert_eq!(hear(Event::AutoResumeChanged { on: true }), (true, true));
        assert_eq!(hear(changed(None)), (false, true));
    }

    type Sent = async_channel::Receiver<crate::net::Cmd>;

    /// Thread "t1" on Claude Code, stopped by a limit; Codex is installed too.
    fn stopped(cx: &mut TestAppContext) -> (Entity<BunshnApp>, &mut VisualTestContext, Sent) {
        let (app, cx) = drawn::app(cx);
        let (cmds, sent) = async_channel::unbounded();
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            let installed = |provider| HarnessInfo {
                provider,
                path: String::new(),
                version: Some("1".into()),
            };
            app.envs[0].cmds = cmds;
            app.envs[0].status = Status::Connected;
            app.envs[0].harnesses = Some(vec![
                installed(Provider::ClaudeCode),
                installed(Provider::Codex),
            ]);
            app.put_project(env.clone(), drawn::project("p", "t1"));
            app.threads = vec![drawn::working(1)];
            app.threads[0].status = ThreadStatus::Idle;
            app.selected = Some(app.threads[0].id.clone());
            let event = Event::LimitStopChanged {
                thread_id: ThreadId("t1".into()),
                stop: Some(stop()),
            };
            app.apply(env, NetEvent::Event(event), window, cx);
            cx.notify();
        });
        cx.run_until_parked();
        (app, cx, sent)
    }

    fn announce(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) {
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            let event = EphemeralEvent::RunDefaults(Default::default());
            app.apply(env, NetEvent::Ephemeral(event), window, cx);
            cx.notify();
        });
        cx.run_until_parked();
    }

    /// The requests that make the thread go on, answered with `answer`.
    fn goes(
        sent: &Sent,
        cx: &mut VisualTestContext,
        answer: Option<Result<Response, String>>,
    ) -> Vec<Request> {
        cx.run_until_parked();
        let mut all = Vec::new();
        while let Ok(cmd) = sent.try_recv() {
            if matches!(cmd.req, Request::GoOn { .. } | Request::GoOnWith { .. }) {
                match &answer {
                    Some(a) => drop(cmd.reply.try_send(a.clone())),
                    None => std::mem::forget(cmd.reply),
                }
                all.push(cmd.req);
            } else {
                std::mem::forget(cmd.reply);
            }
        }
        cx.run_until_parked();
        all
    }

    fn open(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) {
        app.update_in(cx, |app, window, cx| app.open_go_on(window, cx));
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn what_is_picked_on_the_card_goes_on_with_go_on(cx: &mut TestAppContext) {
        let (app, cx, sent) = stopped(cx);
        announce(&app, cx);
        open(&app, cx);
        app.update(cx, |app, cx| {
            app.pick_go(Provider::Codex, Some("gpt".into()), cx);
            app.set_go_effort(Some(Effort::High), cx);
            app.set_go_extra(true, cx);
        });
        assert!(goes(&sent, cx, None).is_empty(), "a pick sends nothing");
        app.update(cx, |app, cx| {
            app.go_on_picked(cx);
            app.go_on_picked(cx);
        });
        let want = Request::GoOnWith {
            thread_id: ThreadId("t1".into()),
            provider: Provider::Codex,
            model: Some("gpt".into()),
            effort: Some(Effort::High),
            extra: true,
        };
        assert_eq!(goes(&sent, cx, Some(Ok(Response::Ok))), [want]);
        // Until the stop changes, nothing goes again.
        app.update(cx, |app, cx| app.go_on_picked(cx));
        assert!(goes(&sent, cx, None).is_empty());
    }

    #[gpui_kit::test]
    fn the_same_harness_can_go_on_with_another_model(cx: &mut TestAppContext) {
        let (app, cx, sent) = stopped(cx);
        announce(&app, cx);
        app.update(cx, |app, _| app.threads[0].effort = Some(Effort::Low));
        open(&app, cx);
        app.update(cx, |app, cx| {
            app.pick_go(Provider::ClaudeCode, Some("sonnet".into()), cx);
            app.go_on_picked(cx);
        });
        let got = goes(&sent, cx, None);
        let [Request::GoOnWith { model, effort, .. }] = &got[..] else {
            panic!("{got:?}");
        };
        assert_eq!(
            (model.as_deref(), *effort),
            (Some("sonnet"), Some(Effort::Low))
        );
    }

    #[gpui_kit::test]
    fn a_refusal_keeps_the_card_and_says_why(cx: &mut TestAppContext) {
        let (app, cx, sent) = stopped(cx);
        announce(&app, cx);
        open(&app, cx);
        app.update(cx, |app, cx| app.go_on_picked(cx));
        assert_eq!(goes(&sent, cx, Some(Err("no such model".into()))).len(), 1);
        app.update(cx, |app, _| {
            assert_eq!(app.go_error(), Some("no such model"))
        });
        assert!(cx.debug_bounds("stop-card").is_some());
        assert!(cx.debug_bounds("stop-error").is_some());
        open(&app, cx);
        app.update(cx, |app, cx| app.go_on_picked(cx));
        assert_eq!(goes(&sent, cx, None).len(), 1, "it can be tried again");
    }

    #[gpui_kit::test]
    fn only_a_server_that_announced_gets_the_picker(cx: &mut TestAppContext) {
        let (app, cx, sent) = stopped(cx);
        assert!(cx.debug_bounds("go-on-pick").is_none());
        app.update(cx, |app, cx| app.go_on_picked(cx));
        assert!(goes(&sent, cx, None).is_empty());
        announce(&app, cx);
        assert!(cx.debug_bounds("go-on-pick").is_some());
    }
}
