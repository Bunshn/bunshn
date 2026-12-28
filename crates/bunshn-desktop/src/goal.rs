//! A thread's goal: the strip above the message box, its rounds in the Activity tab, the mark on
//! its sidebar row, and where a new goal stops (Settings). The server runs it (`goal.rs` there).

use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

use bunshn_client::goals::{
    self, Word, at_money, by_money, minutes, money, parse_money, parse_tokens, round_ms, rounds,
    spent, stops_at, time, worked_ms,
};
use bunshn_protocol::{
    CommandInfo, CommandKind, Goal, GoalCap, GoalRound, GoalStatus, MessageTo, Provider, Request,
    Response, Thread, ThreadId, ThreadStatus, Unsent,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _, Size, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    notification::Notification,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::windows::KeepWindow as _;
use crate::{
    BunshnApp, View,
    env::EnvId,
    flow::is_side,
    settings::PanelTab,
    sidebar::{icon, spinner},
    theme::{Palette, glyph, palette, text},
    tokens,
};

/// Rounds listed in the Activity tab.
const MAX_ROUNDS: usize = 30;

#[derive(Default)]
pub struct Goals {
    by: HashMap<ThreadId, Goal>,
    forms: HashMap<ThreadId, Form>,
    /// Goals at their cap that the user leaves there.
    left: HashSet<ThreadId>,
    /// The fields of each machine in Settings.
    defaults: HashMap<EnvId, Defaults>,
}

impl Goals {
    pub fn retain(&mut self, live: impl Fn(&ThreadId) -> bool) {
        self.by.retain(|id, _| live(id));
        self.forms.retain(|id, _| live(id));
        self.left.retain(live);
    }
}

/// The fields in the strip.
struct Form {
    /// None for a goal at its cap: only where it stops is asked.
    text: Option<Entity<TextareaState>>,
    rounds: Entity<InputState>,
    amount: Entity<InputState>,
    /// Whether `amount` is money, not tokens.
    dollars: bool,
    error: Option<String>,
}

/// Where a new goal stops: rounds, money, tokens.
struct Defaults {
    /// What the fields were filled with; `None` when they have to be filled again.
    of: Option<GoalCap>,
    fields: [Entity<InputState>; 3],
}

/// `/goal` as the popup of commands lists it. Bunshn's own, with its caps.
pub(crate) fn command() -> &'static CommandInfo {
    static GOAL: LazyLock<CommandInfo> = LazyLock::new(|| CommandInfo {
        name: "goal".into(),
        description: Some("Work until this is true, also pause, resume and clear".into()),
        kind: CommandKind::Command,
        text: "/goal".into(),
    });
    &GOAL
}

fn now() -> i64 {
    crate::timeline::now_ms()
}

/// `$10`, `10M`: what stands in a field.
fn amount(cap: &GoalCap, dollars: bool) -> String {
    match dollars {
        true => money(cap.cents),
        false => tokens(cap.tokens),
    }
}

/// `cap` with what the fields say.
fn typed_cap(cap: GoalCap, dollars: bool, rounds: &str, amount: &str) -> Result<GoalCap, String> {
    let mut cap = cap;
    cap.rounds = rounds.trim().parse().map_err(|_| "Rounds is a number.")?;
    match dollars {
        true => cap.cents = parse_money(amount).ok_or("Stop at an amount like $20.")?,
        false => cap.tokens = parse_tokens(amount).ok_or("Stop at an amount like 20M.")?,
    }
    Ok(cap)
}

/// What a goal at its cap is offered: twice what stopped it.
fn raised(g: &Goal, p: Provider) -> GoalCap {
    let mut cap = g.cap;
    match (at_money(g, p), by_money(g, p)) {
        (true, true) => cap.cents = cap.cents.saturating_mul(2),
        (true, false) => cap.tokens = cap.tokens.saturating_mul(2),
        _ => {}
    }
    if g.rounds.len() >= cap.rounds as usize {
        cap.rounds = cap.rounds.saturating_mul(2);
    }
    cap
}

/// "Go on to $20", "Go on to 50 rounds".
fn go_on(from: &GoalCap, to: &GoalCap, dollars: bool) -> String {
    match amount(from, dollars) == amount(to, dollars) {
        true => format!("Go on to {}", rounds(to.rounds as usize)),
        false => format!("Go on to {}", amount(to, dollars)),
    }
}

/// "Round 4 of 25", "18m", "$3.42 of $10", after a word where it does not work.
fn line(g: &Goal, p: Provider, asks: bool, now: i64) -> Vec<String> {
    let word = match g.status {
        GoalStatus::Working if asks => Some("Waits for you"),
        GoalStatus::Paused => Some("Paused"),
        GoalStatus::Limited => Some("Waits for the limit"),
        GoalStatus::Stuck => Some("Stuck"),
        GoalStatus::Failed => Some("Failed"),
        // At its cap the figures say it.
        _ => None,
    };
    let mut out: Vec<String> = word.into_iter().map(str::to_owned).collect();
    if !g.rounds.is_empty() {
        out.push(format!("Round {} of {}", g.rounds.len(), g.cap.rounds));
        out.push(minutes(worked_ms(g, now)));
    }
    out.push(match spent(g, p) {
        Some(s) => format!("{} of {}", s.trim_end_matches(" tokens"), stops_at(g, p)),
        None => format!("stops at {}", stops_at(g, p)),
    });
    out
}

/// The chat line of `text`, a message about the goal.
pub(crate) fn render_note(text: &str, pal: &Palette) -> AnyElement {
    let (glyph_name, tone, words) = if text.starts_with("Round ") {
        ("target", pal.warning_fg, pal.muted_fg)
    } else if text.starts_with("Paused") {
        ("circle-pause", pal.warning_fg, pal.foreground)
    } else if text.starts_with("Goal met") {
        ("target", pal.success_fg, pal.foreground)
    } else {
        ("target", pal.muted_fg, pal.foreground)
    };
    div()
        .flex()
        .items_start()
        .gap(px(8.))
        .text_size(px(text::MD))
        .text_color(words)
        .child(
            icon(glyph_name)
                .with_size(Size::Size(px(glyph::MD)))
                .mt(px(3.))
                .flex_none()
                .text_color(tone),
        )
        .child(div().flex_1().min_w_0().child(text.to_owned()))
        .into_any_element()
}

fn field(label: &'static str, input: &Entity<InputState>, w: f32, pal: &Palette) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .text_size(px(text::SM))
        .text_color(pal.muted_fg)
        .child(label)
        .child(div().w(px(w)).child(Input::new(input).small()))
}

impl BunshnApp {
    /// What a machine says of all its threads, which are `of`.
    pub(crate) fn put_goals(&mut self, of: &HashSet<ThreadId>, new: Vec<Goal>) {
        self.goals.by.retain(|id, _| !of.contains(id));
        let new = new.into_iter().map(|g| (g.thread_id.clone(), g));
        self.goals.by.extend(new);
    }

    /// Gives back how it stood before.
    pub(crate) fn goal_changed(&mut self, id: ThreadId, goal: Option<Goal>) -> Option<GoalStatus> {
        let was = self.goals.by.get(&id).map(|g| g.status);
        let now = goal.as_ref().map(|g| g.status);
        if was != now {
            self.goals.left.remove(&id);
            // What was typed about a goal that goes on is still good.
            let same = |s: Option<GoalStatus>| {
                s.is_some_and(|s| s.open()) && s != Some(GoalStatus::Capped)
            };
            if !(same(was) && same(now)) {
                self.goals.forms.remove(&id);
            }
        }
        match goal {
            Some(g) => self.goals.by.insert(id, g),
            None => self.goals.by.remove(&id),
        };
        was
    }

    pub(crate) fn goal_round(&mut self, id: &ThreadId, round: GoalRound, cents: u32, tokens: u64) {
        let Some(g) = self.goals.by.get_mut(id) else {
            return;
        };
        (g.cents, g.tokens) = (cents, tokens);
        match g.rounds.iter_mut().find(|r| r.number == round.number) {
            Some(r) => *r = round,
            None => g.rounds.push(round),
        }
    }

    pub(crate) fn goal_of(&self, id: &ThreadId) -> Option<&Goal> {
        self.goals.by.get(id)
    }

    /// The goal of the thread on screen.
    pub(crate) fn goal_on_screen(&self) -> Option<&Goal> {
        let id = self.selected.as_ref().filter(|_| self.draft.is_none())?;
        self.goals.by.get(id)
    }

    /// A goal works in this thread, so all its rounds are one turn.
    pub(crate) fn goal_works(&self, id: &ThreadId) -> bool {
        let g = self.goals.by.get(id);
        g.is_some_and(|g| g.status == GoalStatus::Working)
    }

    /// It stopped before it was met, and the user has to say how it goes on.
    pub(crate) fn goal_asks(&self, id: &ThreadId) -> bool {
        let asks = |g: &Goal| matches!(g.status, GoalStatus::Capped | GoalStatus::Stuck);
        self.goals.by.get(id).is_some_and(asks) && !self.goals.left.contains(id)
    }

    /// `/goal` is offered here.
    pub(crate) fn can_have_goal(&self) -> bool {
        let its = |p| p != Provider::Antigravity;
        match (&self.draft, self.selected_thread()) {
            (Some(d), _) => its(d.provider),
            (None, t) => t.is_some_and(|t| its(t.provider) && !is_side(t)),
        }
    }

    /// In place of the age on the thread's row: the goal waits at its cap, or is stuck.
    pub(crate) fn goal_mark(&self, id: &ThreadId, pal: &Palette) -> Option<AnyElement> {
        let g = self.goals.by.get(id).filter(|_| self.goal_asks(id))?;
        let p = self.threads.iter().find(|t| &t.id == id)?.provider;
        let label = match g.status {
            GoalStatus::Stuck => "stuck".to_owned(),
            _ if at_money(g, p) => format!("at {}", amount(&g.cap, by_money(g, p))),
            _ => rounds(g.cap.rounds as usize),
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(px(text::XS))
                .text_color(pal.warning_fg)
                .child(icon("target").with_size(Size::Size(px(glyph::SM))))
                .child(label)
                .into_any_element(),
        )
    }

    /// The palette: `/goal ` in the message box, before what is typed there.
    pub(crate) fn begin_goal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.view = View::Chat;
        self.input.update(cx, |i, cx| {
            let typed = i.value().to_string();
            if goals::command(&typed).is_none() {
                i.set_value(format!("/goal {}", typed.trim_start()), window, cx);
            }
            i.focus(window, cx);
        });
        cx.notify();
    }

    /// `/goal …` typed for a thread where nothing runs, or `/goal` alone. False when it goes the
    /// way of every message.
    pub(crate) fn send_goal(
        &mut self,
        u: &Unsent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let MessageTo::Thread(id) = &u.to else {
            return false;
        };
        if !u.files.is_empty() {
            return false;
        }
        match goals::command(&u.text) {
            Some(Word::Show) if self.goals.by.contains_key(id) => {
                self.set_panel_tab(PanelTab::Activity, window, cx);
                true
            }
            Some(Word::Set(_)) => {
                let idle = |t: &Thread| &t.id == id && t.status == ThreadStatus::Idle;
                let idle = self.threads.iter().any(idle);
                if idle {
                    self.start_goal(u.clone(), false, window, cx);
                }
                idle
            }
            _ => false,
        }
    }

    fn start_goal(&mut self, u: Unsent, anyway: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (MessageTo::Thread(id), Some(Word::Set(goal))) = (&u.to, goals::command(&u.text))
        else {
            return;
        };
        let req = Request::SetGoal {
            thread_id: id.clone(),
            text: goal.to_owned(),
            cap: None,
            anyway,
        };
        self.request_in(req, window, cx, move |app, reply, window, cx| match reply {
            Some(Ok(Response::GoalWouldEnd(what))) => app.goal_would_end(u, what, window, cx),
            Some(Ok(_)) => {}
            other => {
                app.on_reply(other, cx);
                app.restore(u, window, cx);
            }
        });
    }

    /// Claude has to start again for the goal's cap, which ends what it runs in the background.
    fn goal_would_end(
        &mut self,
        u: Unsent,
        what: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // It stays in its box until the user agrees.
        self.restore(u.clone(), window, cx);
        let app = cx.entity();
        // Enter was pressed in the box, and they may go on writing there.
        if window.has_active_dialog(cx) {
            struct Waits;
            let text = "It would end what runs in the background. Close the dialog that is open \
                        and send the goal again to decide.";
            let note = Notification::warning(text)
                .title("The goal has not started")
                .id::<Waits>()
                .autohide(false);
            return window.push_notification(note, cx);
        }
        self.open_beside(window, cx, move |window, cx| {
            window.open_alert_dialog(cx, move |alert, _, _| {
                let (app, u) = (app.clone(), u.clone());
                alert
                    .title("Start the goal and end what runs in the background?")
                    .description(what.join("\n"))
                    .confirm()
                    .ok_text("Start")
                    .cancel_text("Cancel")
                    .on_ok(move |_, window, cx| {
                        app.update(cx, |app, cx| app.goal_agreed(u.clone(), window, cx));
                        true
                    })
            })
        });
    }

    fn goal_agreed(&mut self, u: Unsent, window: &mut Window, cx: &mut Context<Self>) {
        // What was written after it meanwhile stays.
        let now = self.typed(&u.to, cx);
        let rest = now.text.strip_prefix(&u.text).unwrap_or(&now.text);
        let text = rest.trim_start().to_owned();
        self.put_typed(Unsent { text, ..now }, window, cx);
        self.start_goal(u, true, window, cx);
    }

    /// Make the fields that are about to be drawn.
    pub(crate) fn goal_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, p)) = self.selected_thread().map(|t| (t.id.clone(), t.provider)) else {
            return;
        };
        if self.goals.forms.contains_key(&id) || !self.goal_asks(&id) {
            return;
        }
        let capped = |g: &&Goal| g.status == GoalStatus::Capped;
        if let Some(g) = self.goals.by.get(&id).filter(capped) {
            let form = self.goal_form(None, raised(g, p), by_money(g, p), window, cx);
            self.goals.forms.insert(id, form);
        }
    }

    fn goal_form(
        &self,
        text: Option<String>,
        cap: GoalCap,
        dollars: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Form {
        let input = |value: String, window: &mut Window, cx: &mut Context<Self>| {
            let input = cx.new(|cx| InputState::new(window, cx).default_value(value));
            cx.subscribe(&input, |app, _, ev: &InputEvent, cx| match ev {
                InputEvent::PressEnter { .. } => app.submit_goal(cx),
                // The button says how far it goes.
                InputEvent::Change => cx.notify(),
                _ => {}
            })
            .detach();
            input
        };
        Form {
            text: text.map(|t| {
                cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(1, 6)
                        .default_value(t)
                })
            }),
            rounds: input(cap.rounds.to_string(), window, cx),
            amount: input(amount(&cap, dollars), window, cx),
            dollars,
            error: None,
        }
    }

    fn edit_goal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, p)) = self.selected_thread().map(|t| (t.id.clone(), t.provider)) else {
            return;
        };
        let Some(g) = self.goals.by.get(&id) else {
            return;
        };
        let form = self.goal_form(Some(g.text.clone()), g.cap, by_money(g, p), window, cx);
        if let Some(text) = &form.text {
            text.update(cx, |i, cx| i.focus(window, cx));
        }
        self.goals.forms.insert(id, form);
        cx.notify();
    }

    /// What the fields in the strip ask for.
    fn goal_request(&self, id: &ThreadId, cx: &App) -> Result<Request, String> {
        let (Some(g), Some(f)) = (self.goals.by.get(id), self.goals.forms.get(id)) else {
            return Err(String::new());
        };
        let typed = |i: &Entity<InputState>| i.read(cx).value().to_string();
        let cap = Some(typed_cap(
            g.cap,
            f.dollars,
            &typed(&f.rounds),
            &typed(&f.amount),
        )?);
        let thread_id = id.clone();
        Ok(match &f.text {
            None => Request::ResumeGoal { thread_id, cap },
            Some(text) => Request::SetGoal {
                thread_id,
                text: text.read(cx).value().to_string(),
                cap,
                anyway: true,
            },
        })
    }

    fn submit_goal(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone().filter(|_| self.connected()) else {
            return;
        };
        let req = match self.goal_request(&id, cx) {
            Ok(req) => req,
            Err(e) => return self.goal_error(&id, e, cx),
        };
        self.request(req, cx, move |app, reply, cx| match reply {
            Some(Ok(_)) => {
                app.goals.forms.remove(&id);
                cx.notify();
            }
            Some(Err(e)) => app.goal_error(&id, e.to_string(), cx),
            None => app.on_reply(None, cx),
        });
    }

    fn goal_error(&mut self, id: &ThreadId, e: String, cx: &mut Context<Self>) {
        if let Some(f) = self.goals.forms.get_mut(id) {
            f.error = Some(e);
        }
        cx.notify();
    }

    /// The x of the strip. A turn that may be writing files is not cut off without a question.
    fn drop_goal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        let req = Request::ClearGoal {
            thread_id: thread_id.clone(),
        };
        if !self.goal_works(&thread_id) || !self.writes_now() {
            return self.fire(req, cx);
        }
        let app = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, req) = (app.clone(), req.clone());
            alert
                .title("Clear the goal and stop its turn?")
                .description("It is changing files or running a command now.")
                .confirm()
                .ok_text("Clear")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Cancel")
                .on_ok(move |_, _, cx| {
                    app.update(cx, |app, cx| app.fire(req.clone(), cx));
                    true
                })
        });
    }

    /// The strip above the message box.
    pub(crate) fn render_goal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let g = self.goal_on_screen().filter(|g| g.status.open())?;
        let t = self.selected_thread()?;
        let pal = palette(cx);
        let (id, p, live) = (g.thread_id.clone(), t.provider, self.connected());
        let form = self.goals.forms.get(&id);
        let at_cap = g.status == GoalStatus::Capped && form.is_some_and(|f| f.text.is_none());
        let button = |key: &'static str, glyph_name: &str, tip: &'static str| {
            Button::new(key)
                .debug_selector(move || key.into())
                .ghost()
                .small()
                .icon(icon(glyph_name))
                .tooltip(tip)
                .disabled(!live)
        };
        let ask = |key, glyph_name, tip, req: Request| {
            button(key, glyph_name, tip)
                .on_click(cx.listener(move |app, _, _, cx| app.fire(req.clone(), cx)))
        };
        let thread_id = id.clone();
        let run = match g.status {
            GoalStatus::Working | GoalStatus::Limited => {
                let pause = Request::PauseGoal { thread_id };
                Some(ask("goal-pause", "pause", "Pause the goal", pause))
            }
            GoalStatus::Paused | GoalStatus::Stuck | GoalStatus::Failed => {
                let go = Request::ResumeGoal {
                    thread_id,
                    cap: None,
                };
                Some(ask("goal-play", "play", "Go on with the goal", go))
            }
            _ => None,
        };
        let edit = (form.is_none()).then(|| {
            button("goal-edit", "pencil", "Edit the goal")
                .on_click(cx.listener(|app, _, window, cx| app.edit_goal(window, cx)))
        });
        let clear = button("goal-clear", "x", "Clear the goal")
            .on_click(cx.listener(|app, _, window, cx| app.drop_goal(window, cx)));
        let tone = match g.status {
            GoalStatus::Working if t.status != ThreadStatus::NeedsYou => pal.primary,
            GoalStatus::Paused => pal.muted_fg,
            _ => pal.warning_fg,
        };
        let asks = t.status == ThreadStatus::NeedsYou;
        let line = line(g, p, asks, now()).join(" \u{b7} ");
        let title = match form.and_then(|f| f.text.as_ref()) {
            Some(input) => div().child(Textarea::new(input)).into_any_element(),
            None => div()
                .id("goal-text")
                .cursor_pointer()
                .line_clamp(2)
                .font_weight(FontWeight::MEDIUM)
                .child(g.text.clone())
                .on_click(cx.listener(|app, _, window, cx| {
                    app.set_panel_tab(PanelTab::Activity, window, cx)
                }))
                .into_any_element(),
        };
        Some(
            div()
                .debug_selector(|| "goal-strip".into())
                .flex()
                .items_start()
                .gap(px(10.))
                .px(px(14.))
                .py(px(10.))
                .rounded(px(12.))
                .border_1()
                .border_color(pal.border)
                .bg(pal.card)
                .text_size(px(text::MD))
                .child(
                    icon("target")
                        .with_size(Size::Size(px(glyph::MD)))
                        .mt(px(3.))
                        .flex_none()
                        .text_color(tone),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(title)
                        .child(
                            div()
                                .text_size(px(text::SM))
                                .text_color(pal.muted_fg)
                                .child(line),
                        )
                        .children(form.map(|f| self.goal_fields(g, f, at_cap, &pal, cx))),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .children(run.filter(|_| !at_cap))
                        .children(edit)
                        .child(clear),
                )
                .into_any_element(),
        )
    }

    fn goal_fields(
        &self,
        g: &Goal,
        f: &Form,
        at_cap: bool,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let live = self.connected();
        let typed = |i: &Entity<InputState>| i.read(cx).value().to_string();
        let to = typed_cap(g.cap, f.dollars, &typed(&f.rounds), &typed(&f.amount));
        let ok = match (at_cap, to) {
            (true, Ok(to)) => go_on(&g.cap, &to, f.dollars),
            (true, Err(_)) => "Go on".to_owned(),
            (false, _) => "Save".to_owned(),
        };
        let id = g.thread_id.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .mt(px(6.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(20.))
                    .child(field("Rounds", &f.rounds, 64., pal))
                    .child(field("Stop at", &f.amount, 80., pal)),
            )
            .children(f.error.clone().map(|e| {
                div()
                    .text_size(px(text::SM))
                    .text_color(pal.error_fg)
                    .child(e)
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        Button::new("goal-ok")
                            .primary()
                            .small()
                            .when(at_cap, |b| b.icon(icon("play")))
                            .label(ok)
                            .disabled(!live)
                            .on_click(cx.listener(|app, _, _, cx| app.submit_goal(cx))),
                    )
                    .child(
                        Button::new("goal-leave")
                            .ghost()
                            .small()
                            .label(if at_cap { "Leave it here" } else { "Cancel" })
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.goals.forms.remove(&id);
                                if at_cap {
                                    app.goals.left.insert(id.clone());
                                }
                                cx.notify();
                            })),
                    ),
            )
    }

    /// The goal's figures and its rounds, first in the Activity tab.
    pub(crate) fn render_rounds(&self, pal: &Palette) -> Option<Div> {
        let g = self.goal_on_screen().filter(|g| !g.rounds.is_empty())?;
        let p = self.selected_thread()?.provider;
        let now = now();
        let longest = g.rounds.iter().map(|r| round_ms(r, now)).max()?.max(1);
        let tiles = [
            ("rounds", g.rounds.len().to_string()),
            ("worked", minutes(worked_ms(g, now))),
            ("stops at", amount(&g.cap, by_money(g, p))),
        ];
        let tiles = tiles.map(|(l, v)| crate::activity::tile(pal, l, v, None));
        let early = g.rounds.len().saturating_sub(MAX_ROUNDS);
        let small = || div().text_size(px(text::SM)).text_color(pal.muted_fg);
        let rows = g.rounds[early..].iter().map(|r| {
            let ms = round_ms(r, now);
            let runs = r.ended_at.is_none();
            let doing = runs.then(|| self.step_now()).flatten();
            let below = match (&doing, r.reason.as_str()) {
                (Some(step), _) => Some(step.clone()),
                (None, "") => None,
                (None, reason) => Some(reason.to_owned()),
            };
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .px(px(12.))
                .py(px(8.))
                .rounded(px(8.))
                .border_1()
                .border_color(pal.border)
                .when(runs, |d| d.bg(pal.card))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .w(px(20.))
                                .flex_none()
                                .text_size(px(text::SM))
                                .font_weight(FontWeight::MEDIUM)
                                .child(r.number.to_string()),
                        )
                        .child(
                            div().flex_1().min_w_0().child(
                                div()
                                    .h(px(6.))
                                    .rounded_full()
                                    .bg(pal.primary)
                                    .w(relative((ms as f32 / longest as f32).max(0.02))),
                            ),
                        )
                        .child(small().flex_none().child(time(ms)))
                        .child(
                            small()
                                .flex_none()
                                .w(px(48.))
                                .text_right()
                                .children((r.tokens > 0).then(|| tokens(r.tokens))),
                        ),
                )
                .children(below.map(|b| {
                    small()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .pl(px(28.))
                        .children(doing.is_some().then(|| spinner(pal, glyph::SM)))
                        .child(
                            div()
                                .min_w_0()
                                .when(doing.is_some(), |d| d.truncate())
                                .child(b),
                        )
                }))
        });
        let head = div()
            .flex()
            .items_center()
            .justify_between()
            .pt(px(6.))
            .child(
                div()
                    .text_size(px(text::MD))
                    .font_weight(FontWeight::MEDIUM)
                    .child(match early {
                        0 => "Rounds".to_owned(),
                        n => format!("Rounds from {}", n + 1),
                    }),
            )
            .child(small().pr(px(12.)).child("tokens"));
        Some(
            div()
                .debug_selector(|| "goal-rounds".into())
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(div().flex().gap(px(6.)).children(tiles))
                .child(head)
                .children(rows),
        )
    }

    /// Make the fields in Settings > General.
    pub(crate) fn goal_defaults_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let caps: Vec<_> = self
            .envs
            .iter()
            .filter(|e| e.connected())
            .map(|e| (e.cfg.id.clone(), e.goal_cap))
            .collect();
        for (env, cap) in caps {
            let says = [cap.rounds.to_string(), money(cap.cents), tokens(cap.tokens)];
            match self.goals.defaults.get_mut(&env) {
                Some(d) if d.of == Some(cap) => {}
                Some(d) => {
                    d.of = Some(cap);
                    for (input, text) in d.fields.iter().zip(says) {
                        input.update(cx, |i, cx| i.set_value(text, window, cx));
                    }
                }
                None => {
                    let fields = says.map(|text| {
                        let input = cx.new(|cx| InputState::new(window, cx).default_value(text));
                        let env = env.clone();
                        cx.subscribe_at(&input, window, move |app, _, ev: &InputEvent, _, cx| {
                            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                                app.save_goal_defaults(&env, cx);
                            }
                        })
                        .detach();
                        input
                    });
                    self.goals.defaults.insert(
                        env,
                        Defaults {
                            of: Some(cap),
                            fields,
                        },
                    );
                }
            }
        }
    }

    /// Their window is another one now.
    pub(crate) fn drop_goal_defaults(&mut self) {
        self.goals.defaults.clear();
    }

    pub(crate) fn save_all_goal_defaults(&mut self, cx: &mut Context<Self>) {
        let machines: Vec<_> = self.goals.defaults.keys().cloned().collect();
        for env in machines {
            self.save_goal_defaults(&env, cx);
        }
    }

    /// The limits a computer has, and those typed for it.
    fn goal_defaults_typed(&self, env: &EnvId, cx: &App) -> Option<(GoalCap, GoalCap)> {
        let d = self.goals.defaults.get(env)?;
        let was = self.env(env)?.goal_cap;
        let typed = d.fields.each_ref().map(|i| i.read(cx).value().to_string());
        let cap = GoalCap {
            rounds: typed[0].trim().parse().unwrap_or(was.rounds),
            cents: parse_money(&typed[1]).unwrap_or(was.cents),
            tokens: parse_tokens(&typed[2]).unwrap_or(was.tokens),
        };
        Some((was, cap))
    }

    /// The limits that were typed and are not saved, for each computer.
    pub(crate) fn unsaved_goal_defaults(&self, cx: &App) -> Vec<(EnvId, Request)> {
        let one = |env: &EnvId| {
            let (was, cap) = self.goal_defaults_typed(env, cx)?;
            (cap != was).then(|| (env.clone(), Request::SetGoalDefaults(cap)))
        };
        self.goals.defaults.keys().filter_map(one).collect()
    }

    fn save_goal_defaults(&mut self, env: &EnvId, cx: &mut Context<Self>) {
        let Some((was, cap)) = self.goal_defaults_typed(env, cx) else {
            return;
        };
        // The fields say again what holds.
        if let Some(d) = self.goals.defaults.get_mut(env) {
            d.of = None;
        }
        cx.notify();
        let ask = |e: &crate::env::Env| e.dispatch(Request::SetGoalDefaults(cap));
        let Some(rx) = self.env(env).filter(|_| cap != was).and_then(ask) else {
            return;
        };
        let env = env.clone();
        let put = move |app: &mut Self, cap| {
            if let Some(e) = app.env_mut(&env) {
                e.goal_cap = cap;
            }
        };
        put(self, cap);
        cx.spawn(async move |this, cx| {
            let reply = rx.recv().await.ok();
            this.update(cx, |app, cx| {
                if !matches!(reply, Some(Ok(_))) {
                    put(app, was);
                    app.on_reply(reply, cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// For Settings: where new goals stop, for each machine, with its name when there are several.
    pub(crate) fn goal_defaults(&self, pal: &Palette) -> Vec<(String, AnyElement)> {
        let several = self.envs.len() > 1;
        let envs = self.envs.iter();
        envs.filter_map(|e| {
            let [rounds, money, tokens] = &self.goals.defaults.get(&e.cfg.id)?.fields;
            let title = match several {
                true => format!("A new goal on {} stops at", e.cfg.name),
                false => "A new goal stops at".to_owned(),
            };
            let fields = div()
                .flex()
                .flex_wrap()
                .gap(px(16.))
                .child(field("Rounds", rounds, 56., pal))
                .child(field("Cost", money, 64., pal))
                .child(field("Tokens", tokens, 64., pal));
            Some((title, fields.into_any_element()))
        })
        .collect()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use bunshn_protocol::Event;
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use super::{
        Goal, GoalCap, GoalRound, GoalStatus, MessageTo, Provider, Request, ThreadId, ThreadStatus,
        Unsent, amount, by_money, go_on, line, raised, typed_cap,
    };
    use crate::{BunshnApp, drawn, env::EnvConfig, net::NetEvent};

    pub(crate) fn goal(status: GoalStatus, rounds: u32, cents: u32) -> Goal {
        let round = |number| GoalRound {
            number,
            started_at: 0,
            ended_at: Some(6 * 60_000),
            tokens: 1000,
            reason: "2 tests fail".into(),
        };
        Goal {
            thread_id: ThreadId("t1".into()),
            text: "all tests pass".into(),
            status,
            cap: GoalCap::default(),
            rounds: (1..=rounds).map(round).collect(),
            cents,
            tokens: 0,
        }
    }

    #[test]
    fn the_strip_says_where_it_stands_and_stops() {
        let say = |g: &Goal, p, asks| line(g, p, asks, 0).join(", ");
        let claude = Provider::ClaudeCode;
        let mut g = goal(GoalStatus::Working, 4, 342);
        assert_eq!(say(&g, claude, false), "Round 4 of 25, 24m, $3.42 of $10");
        assert!(say(&g, claude, true).starts_with("Waits for you, Round 4"));
        g.cents = 0;
        assert!(say(&g, claude, false).ends_with("stops at $10"));
        g.tokens = 1_200_000;
        let codex = say(&g, Provider::Codex, false);
        assert!(codex.ends_with("1.2M of 10M tokens"), "{codex}");
        g.status = GoalStatus::Stuck;
        assert!(say(&g, claude, false).starts_with("Stuck, "));
    }

    #[test]
    fn at_its_cap_twice_as_much_is_offered() {
        let offer = |g: &Goal, p| {
            let to = raised(g, p);
            let dollars = by_money(g, p);
            (to.rounds, amount(&to, dollars), go_on(&g.cap, &to, dollars))
        };
        let claude = Provider::ClaudeCode;
        let g = goal(GoalStatus::Capped, 9, 1004);
        assert_eq!(offer(&g, claude), (25, "$20".into(), "Go on to $20".into()));
        let g = goal(GoalStatus::Capped, 25, 400);
        let rounds = (50, "$10".into(), "Go on to 50 rounds".into());
        assert_eq!(offer(&g, claude), rounds);
        let mut g = goal(GoalStatus::Capped, 3, 0);
        g.tokens = g.cap.tokens;
        let tokens = (25, "20M".into(), "Go on to 20M".into());
        assert_eq!(offer(&g, Provider::Codex), tokens);
        // Claude's too, where its work costs nothing.
        assert_eq!(offer(&g, claude), tokens);
        // What is typed is never read as something else.
        let typed = |r, a| typed_cap(g.cap, true, r, a);
        assert_eq!(typed(" 30 ", "$7.50").unwrap().cents, 750);
        assert!(typed("many", "$20").is_err() && typed("30", "lots").is_err());
    }

    pub(crate) type Sent = async_channel::Receiver<crate::net::Cmd>;

    /// The app with the idle thread t1 open, and what it asks of the server.
    pub(crate) fn app(
        cx: &mut TestAppContext,
    ) -> (Entity<BunshnApp>, Sent, &mut VisualTestContext) {
        let (app, cx) = drawn::app(cx);
        let (net, sent) = async_channel::unbounded();
        app.update(cx, |app, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, drawn::project("p", "t1"));
            app.threads = vec![drawn::working(1)];
            app.threads[0].status = ThreadStatus::Idle;
            app.selected = Some(ThreadId("t1".into()));
            app.envs[0].cmds = net;
            app.envs[0].status = crate::net::Status::Connected;
            cx.notify();
        });
        cx.run_until_parked();
        (app, sent, cx)
    }

    fn hear(app: &Entity<BunshnApp>, cx: &mut VisualTestContext, event: Event) {
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.apply(env, NetEvent::Event(event), window, cx);
        });
        cx.run_until_parked();
    }

    fn changed(goal: Option<Goal>) -> Event {
        Event::GoalChanged {
            thread_id: ThreadId("t1".into()),
            goal,
        }
    }

    /// The requests about goals since the last look.
    fn asked(sent: &Sent) -> Vec<crate::net::Cmd> {
        let all = std::iter::from_fn(|| sent.try_recv().ok());
        let about = |c: &crate::net::Cmd| {
            let r = &c.req;
            matches!(
                r,
                Request::SetGoal { .. }
                    | Request::PauseGoal { .. }
                    | Request::ResumeGoal { .. }
                    | Request::SetGoalDefaults(_)
            )
        };
        let (about, other): (Vec<_>, Vec<_>) = all.partition(about);
        other.into_iter().for_each(|c| std::mem::forget(c.reply));
        about
    }

    #[gpui_kit::test]
    fn the_strip_follows_the_goal(cx: &mut TestAppContext) {
        let (app, sent, cx) = app(cx);
        let strip = |cx: &mut VisualTestContext| cx.debug_bounds("goal-strip").is_some();
        assert!(!strip(cx));
        hear(&app, cx, changed(Some(goal(GoalStatus::Working, 1, 0))));
        assert!(strip(cx));
        let mut round = goal(GoalStatus::Working, 2, 0).rounds.remove(1);
        round.ended_at = None;
        let news = Event::GoalRound {
            thread_id: ThreadId("t1".into()),
            round,
            cents: 120,
            tokens: 0,
        };
        hear(&app, cx, news);
        let id = ThreadId("t1".into());
        app.read_with(cx, |app, _| {
            let g = app.goal_of(&id).unwrap();
            assert_eq!((g.rounds.len(), g.cents), (2, 120));
            assert!(app.goal_works(&id) && !app.goal_asks(&id));
        });

        // At its cap it asks, and goes on only as far as the fields say.
        hear(&app, cx, changed(Some(goal(GoalStatus::Capped, 9, 1004))));
        app.update(cx, |app, cx| {
            assert!(app.goal_asks(&id));
            app.submit_goal(cx);
        });
        let to = asked(&sent).remove(0);
        assert!(matches!(to.req, Request::ResumeGoal { cap: Some(c), .. }
            if c.cents == 2000 && c.rounds == 25));
        std::mem::forget(to.reply);
        app.update(cx, |app, cx| {
            app.goals.forms.remove(&id);
            app.goals.left.insert(id.clone());
            assert!(!app.goal_asks(&id));
            cx.notify();
        });
        cx.run_until_parked();
        assert!(strip(cx) && app.read_with(cx, |app, _| app.goals.forms.is_empty()));

        hear(&app, cx, changed(Some(goal(GoalStatus::Met, 9, 1004))));
        assert!(!strip(cx));
        hear(&app, cx, changed(None));
        assert!(app.read_with(cx, |app, _| app.goal_of(&id).is_none()));
    }

    /// While it waits for a limit it can be paused; paused, it can go on.
    #[gpui_kit::test]
    fn the_strip_pauses_a_goal_that_waits(cx: &mut TestAppContext) {
        let (app, sent, cx) = app(cx);
        for (status, key) in [
            (GoalStatus::Working, "goal-pause"),
            (GoalStatus::Limited, "goal-pause"),
            (GoalStatus::Paused, "goal-play"),
        ] {
            hear(&app, cx, changed(Some(goal(status, 1, 0))));
            let at = cx.debug_bounds(key).unwrap().center();
            cx.simulate_click(at, Default::default());
            let to = asked(&sent).remove(0);
            match key {
                "goal-pause" => assert!(matches!(to.req, Request::PauseGoal { .. })),
                _ => assert!(matches!(to.req, Request::ResumeGoal { cap: None, .. })),
            }
            std::mem::forget(to.reply);
        }
    }

    #[gpui_kit::test]
    fn a_typed_goal_asks_before_it_ends_what_runs(cx: &mut TestAppContext) {
        let (app, sent, cx) = app(cx);
        let to = MessageTo::Thread(ThreadId("t1".into()));
        let typed = |text: &str| Unsent {
            text: text.into(),
            ..Unsent::nothing(to.clone())
        };
        let send = |text: &str, cx: &mut VisualTestContext| {
            app.update_in(cx, |app, window, cx| {
                app.send_goal(&typed(text), window, cx)
            })
        };
        // Those the server does.
        for text in ["fix it", "/goal pause", "/goal"] {
            assert!(!send(text, cx), "{text}");
        }
        assert!(send("/goal all tests pass", cx));
        let first = asked(&sent).remove(0);
        assert!(
            matches!(&first.req, Request::SetGoal { text, cap: None, anyway: false, .. }
            if text == "all tests pass")
        );
        std::mem::forget(first.reply);
        // While a turn runs it is queued, as every command.
        app.update(cx, |app, _| app.threads[0].status = ThreadStatus::Working);
        assert!(!send("/goal all tests pass", cx));
        assert!(asked(&sent).is_empty());
    }

    #[gpui_kit::test]
    fn each_machine_has_its_own_caps(cx: &mut TestAppContext) {
        let (app, sent, cx) = app(cx);
        let (other, theirs) = async_channel::unbounded();
        app.update(cx, |app, cx| {
            let mut cfg = EnvConfig::local();
            (cfg.id, cfg.name) = ("far".into(), "Laptop".into());
            let mut far = crate::start_env(cfg, &app.data_dir, &app.net_tx, cx);
            far.cmds = other;
            far.status = crate::net::Status::Connected;
            app.envs.push(far);
        });
        let fields = |app: &Entity<BunshnApp>, cx: &mut VisualTestContext| {
            app.update_in(cx, |app, window, cx| {
                app.goal_defaults_sync(window, cx);
                let d = &app.goals.defaults["far"];
                d.fields.each_ref().map(|i| i.read(cx).value().to_string())
            })
        };
        assert_eq!(fields(&app, cx), ["25", "$10", "10M"]);
        app.update_in(cx, |app, window, cx| {
            let amount = app.goals.defaults["far"].fields[1].clone();
            amount.update(cx, |i, cx| i.set_value("5", window, cx));
            let rounds = app.goals.defaults["far"].fields[0].clone();
            rounds.update(cx, |i, cx| i.set_value("many", window, cx));
            app.save_goal_defaults(&"far".into(), cx);
        });
        let to = asked(&theirs).remove(0);
        assert!(matches!(to.req, Request::SetGoalDefaults(c) if c.cents == 500 && c.rounds == 25));
        std::mem::forget(to.reply);
        assert!(asked(&sent).is_empty());
        assert_eq!(fields(&app, cx), ["25", "$5", "10M"]);
    }

    #[gpui_kit::test]
    fn the_question_takes_no_keyboard_from_a_text_box(cx: &mut TestAppContext) {
        let u = || Unsent {
            text: "/goal all tests pass".into(),
            ..Unsent::nothing(MessageTo::Thread(ThreadId("t1".into())))
        };
        drawn::asks_beside(
            cx,
            true,
            |app, window, cx| assert!(app.send_goal(&u(), window, cx)),
            |req| {
                let ends = bunshn_protocol::Response::GoalWouldEnd(vec!["npm run dev".into()]);
                matches!(req, Request::SetGoal { .. }).then_some(ends)
            },
        );
    }

    #[gpui_kit::test]
    fn what_was_typed_behind_the_question_stays(cx: &mut TestAppContext) {
        let (app, sent, cx) = app(cx);
        let to = MessageTo::Thread(ThreadId("t1".into()));
        let goal = Unsent {
            text: "/goal all tests pass".into(),
            ..Unsent::nothing(to.clone())
        };
        app.update_in(cx, |app, window, cx| {
            app.select(ThreadId("t1".into()), window, cx);
            app.restore(goal.clone(), window, cx);
            app.add_typed(&to, "Then this", &[], window, cx);
            app.goal_agreed(goal, window, cx);
            assert_eq!(app.typed(&to, cx).text, "Then this");
        });
        cx.run_until_parked();
        let ask = asked(&sent).remove(0);
        assert!(matches!(ask.req, Request::SetGoal { anyway: true, .. }));
        // No answer, but no lost connection either.
        std::mem::forget(ask.reply);
    }

    /// Another dialog is open as the answer comes: the question is not lost without a word.
    #[gpui_kit::test]
    fn a_goal_that_cannot_ask_says_so(cx: &mut TestAppContext) {
        use gpui_kit::component::WindowExt as _;
        let (app, cx) = drawn::main_window(cx);
        let u = Unsent {
            text: "/goal all tests pass".into(),
            ..Unsent::nothing(MessageTo::Thread(ThreadId("t1".into())))
        };
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, drawn::project("p", "t1"));
            app.threads = vec![drawn::working(1)];
            app.select(ThreadId("t1".into()), window, cx);
            window.open_alert_dialog(cx, |alert, _, _| alert.title("Another"));
            assert!(window.notifications(cx).is_empty());
            app.goal_would_end(u.clone(), vec!["npm run dev".into()], window, cx);
            assert_eq!(window.notifications(cx).len(), 1);
            assert_eq!(app.typed(&u.to, cx).text, u.text, "it can be sent again");
        });
    }
}
