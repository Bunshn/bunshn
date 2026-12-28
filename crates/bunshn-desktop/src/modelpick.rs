//! The composer's one picker for harness, model, agent and effort level: a button showing all
//! four ("Claude Code · sonnet · High") that opens a popover with the harnesses on the left, the
//! browsed harness's models on the right (filtered by a search field), and rows for the effort
//! level and the harness agent below. Settings use the same picker for the dictation rewrite
//! (harness, model, effort) and each harness's default model ([`PickTarget`]).

use bunshn_client::choices::{DEFAULT_MODEL, EFFORTS, effort_label, matches, model_list};
use bunshn_protocol::{Effort, Provider, Request, Response, ThreadStatus};
use gpui_kit::component::{
    Disableable as _, Selectable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    input::{Enter, Escape, Input, InputState, MoveDown, MoveUp},
    popover::Popover,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::composer::CView;
use crate::sidebar::icon;
use crate::theme::{self, Palette, palette};

/// What a picker edits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PickTarget {
    /// The selected thread or draft (composer).
    View,
    /// Settings > Dictation: the rewrite's harness, model and effort.
    Dictation,
    /// Settings > Providers: the harness's default model for new threads.
    Default(Provider),
}

pub struct PickState {
    /// The picker whose popover is open.
    pub open: Option<PickTarget>,
    /// Harness whose models are listed; `None` is the view's own.
    browse: Option<Provider>,
    search: Entity<InputState>,
    /// Keyboard row (into `rows`), valid while the search is `query`.
    cursor: Option<usize>,
    query: String,
    /// The open picker's selectable rows, in order, as last rendered.
    rows: Vec<PickRow>,
    models_scroll: ScrollHandle,
}

/// A row the keyboard can select: a harness to browse, or a model of the browsed harness.
#[derive(Clone, PartialEq, Debug)]
enum PickRow {
    Harness(Provider),
    Model(Option<String>),
}

/// The row after a key press: Up/Down wrap; the first Down lands on the first model.
fn step(rows: &[PickRow], cursor: Option<usize>, down: bool) -> Option<usize> {
    let n = rows.len();
    if n == 0 {
        return None;
    }
    Some(match (cursor, down) {
        (None, true) => rows
            .iter()
            .position(|r| matches!(r, PickRow::Model(_)))
            .unwrap_or(0),
        (None, false) => n - 1,
        (Some(i), true) => (i + 1) % n,
        (Some(i), false) => (i + n - 1) % n,
    })
}

/// The search box of a picker, for this window.
pub fn search(window: &mut Window, cx: &mut Context<BunshnApp>) -> Entity<InputState> {
    let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search models"));
    cx.observe(&search, |_, _, cx| cx.notify()).detach();
    search
}

impl PickState {
    pub fn new(window: &mut Window, cx: &mut Context<BunshnApp>) -> Self {
        Self {
            open: None,
            browse: None,
            search: search(window, cx),
            cursor: None,
            query: String::new(),
            rows: Vec::new(),
            models_scroll: ScrollHandle::new(),
        }
    }
}

impl BunshnApp {
    /// The view's effort level: the draft's or the thread's.
    pub(crate) fn effort_now(&self) -> Option<Effort> {
        match &self.draft {
            Some(d) => d.effort,
            None => self.selected_thread().and_then(|t| t.effort),
        }
    }

    /// "Claude Code · Opus 5.5 · Medium · build": what the picker button shows, with the
    /// harness defaults resolved so the label always says what will run.
    pub(crate) fn pick_label(&self, view: &CView) -> String {
        let env = self.env_of_project(&view.project_id);
        let model = match &view.model {
            Some(_) => self.model_display(view),
            None => env
                .defaults
                .iter()
                .find(|(p, ..)| *p == view.provider)
                .and_then(|(_, m, _)| m.as_ref().map(|m| m.name.clone()))
                .unwrap_or_else(|| DEFAULT_MODEL.to_owned()),
        };
        let mut parts = vec![crate::providers::label(view.provider).to_owned(), model];
        let effort = match self.effort_now() {
            Some(e) => Some(effort_label(Some(e)).to_owned()),
            None => env.default_effort(view.provider),
        };
        parts.extend(effort);
        if let Some(a) = self.agent_label() {
            parts.push(a);
        }
        parts.join(" · ")
    }

    /// Something was said in the thread on screen, which another harness would not know.
    pub(crate) fn begun(&self) -> bool {
        self.draft.is_none() && !self.turns.is_empty()
    }

    pub(crate) fn set_effort(&mut self, effort: Option<Effort>, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.draft {
            d.effort = effort;
            cx.notify();
            return;
        }
        let Some(t) = self.selected_thread() else {
            return;
        };
        if t.effort == effort {
            return;
        }
        let req = Request::SetThreadEffort {
            thread_id: t.id.clone(),
            effort,
        };
        self.fire(req, cx);
    }

    /// Ask the environment what `p` runs by default (after this frame), once per connection.
    pub(crate) fn ask_default(&self, env_id: &str, p: Provider, cx: &mut Context<Self>) {
        let Some(e) = self.env(env_id) else { return };
        if !e.connected() || e.has(p) != Some(true) || e.defaults.iter().any(|(x, ..)| *x == p) {
            return;
        }
        let env_id = env_id.to_owned();
        let this = cx.entity();
        cx.defer(move |cx| this.update(cx, |app, cx| app.fetch_default(env_id, p, cx)));
    }

    fn fetch_default(&mut self, env_id: String, p: Provider, cx: &mut Context<Self>) {
        let Some(e) = self.env_mut(&env_id) else {
            return;
        };
        if e.defaults.iter().any(|(x, ..)| *x == p) {
            return;
        }
        let Some(rx) = e.dispatch(Request::HarnessDefault { provider: p }) else {
            return;
        };
        e.defaults.push((p, None, None));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Response::DefaultModel { model, effort })) = rx.recv().await {
                this.update(cx, |app, cx| {
                    if let Some(e) = app.env_mut(&env_id)
                        && let Some(slot) = e.defaults.iter_mut().find(|(x, ..)| *x == p)
                    {
                        (slot.1, slot.2) = (model, effort);
                    }
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Pick `model` of `provider`: one request when the harness changes too.
    fn pick_harness_model(
        &mut self,
        provider: Provider,
        model: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.cview() else { return };
        if provider == view.provider {
            self.set_options(Some(model), None, cx);
        } else if self.draft.is_some() {
            self.set_harness(provider, window, cx);
            self.set_options(Some(model), None, cx);
        } else if let Some(t) = self.selected_thread() {
            let req = Request::SetThreadProvider {
                thread_id: t.id.clone(),
                provider,
                model: model.clone(),
            };
            self.last_provider = provider;
            self.last_model = model;
            self.fire(req, cx);
        }
    }

    /// The picker button (labelled, or an icon when the composer is compact) and its popover.
    pub(crate) fn render_model_pick(
        &self,
        view: &CView,
        compact: bool,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let env_id = self.env_of_project(&view.project_id).cfg.id.clone();
        self.ask_default(&env_id, view.provider, cx);
        let label = self.pick_label(view);
        let glyph = crate::providers::glyph(view.provider);
        let trigger = if compact {
            Button::new("model-pick")
                .icon(icon(glyph))
                .ghost()
                .small()
                .tooltip(label)
        } else {
            Button::new("model-pick")
                .icon(icon(glyph))
                .label(label)
                .ghost()
                .small()
                .dropdown_caret(true)
        }
        .disabled(!self.connected() || view.starting());
        self.pick_popover(PickTarget::View, trigger, width, Anchor::BottomLeft, cx)
    }

    /// A settings picker: a labelled button showing the target's choice.
    pub(crate) fn render_settings_pick(
        &self,
        target: PickTarget,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (p, model, effort) = self.target_values(target);
        let local = &self.envs[0];
        self.ask_default(&local.cfg.id.clone(), p, cx);
        let model_label = match &model {
            Some(m) => self
                .models_of(p, local)
                .into_iter()
                .find(|(_, id)| id.as_ref() == Some(m))
                .map_or_else(|| m.clone(), |(l, _)| l),
            None => local.default_label(p),
        };
        let mut label = vec![model_label];
        if target == PickTarget::Dictation {
            label.insert(0, crate::providers::label(p).to_owned());
            label.push(effort_label(effort).to_owned());
        }
        let trigger = Button::new(SharedString::from(format!("pick-{target:?}")))
            .icon(icon(crate::providers::glyph(p)))
            .label(label.join(" · "))
            .small()
            .w(px(width))
            .max_w_full()
            .dropdown_caret(true);
        self.pick_popover(target, trigger, width, Anchor::TopRight, cx)
    }

    /// The target's harness, model and effort as they are now.
    fn target_values(&self, target: PickTarget) -> (Provider, Option<String>, Option<Effort>) {
        match target {
            PickTarget::View => match self.cview() {
                Some(v) => (v.provider, v.model, self.effort_now()),
                None => (Provider::ClaudeCode, None, None),
            },
            PickTarget::Dictation => {
                let d = &self.settings.dictation;
                (d.provider, d.model.clone(), d.effort)
            }
            PickTarget::Default(p) => (
                p,
                self.settings
                    .default_models
                    .get(crate::providers::key(p))
                    .cloned(),
                None,
            ),
        }
    }

    /// The search box in the window of this picker.
    fn pick_search(&self, target: PickTarget) -> &Entity<InputState> {
        match target {
            PickTarget::View => &self.pick.search,
            PickTarget::Dictation | PickTarget::Default(_) => &self.prefs.pick,
        }
    }

    fn reset_pick(&mut self, target: PickTarget, window: &mut Window, cx: &mut Context<Self>) {
        self.pick.open = Some(target);
        // Which of them have no room.
        if let (PickTarget::View, Some(view)) = (target, self.cview()) {
            let env = self.env_of_project(&view.project_id).cfg.id.clone();
            for (_, p) in self.enabled_providers(Some(view.provider)) {
                self.limits_ask(&env, p, false, true, cx);
            }
        }
        self.pick.browse = None;
        self.pick.cursor = None;
        let search = self.pick_search(target).clone();
        search.update(cx, |s, cx| s.set_value("", window, cx));
    }

    /// Open the composer's picker from the keyboard.
    pub(crate) fn open_model_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.cview().is_none() || !self.connected() {
            return;
        }
        self.view = crate::View::Chat;
        self.reset_pick(PickTarget::View, window, cx);
        cx.notify();
    }

    /// Up/Down move over the rows, Enter browses a harness or picks a model, Esc closes.
    fn pick_key(
        &mut self,
        target: PickTarget,
        key: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        match key {
            Some(down) => {
                self.pick.cursor = step(&self.pick.rows, self.pick.cursor, down);
                let models = self
                    .pick
                    .rows
                    .iter()
                    .take(self.pick.cursor.map_or(0, |i| i + 1))
                    .filter(|r| matches!(r, PickRow::Model(_)))
                    .count();
                // Child 0 of the model column is its heading.
                if models > 0 {
                    self.pick.models_scroll.scroll_to_item(models);
                }
            }
            None => {
                // With no row chosen, Enter takes the first match of a search.
                let row = match self.pick.cursor {
                    Some(i) => self.pick.rows.get(i).cloned(),
                    None if !self.pick.query.trim().is_empty() => self
                        .pick
                        .rows
                        .iter()
                        .find(|r| matches!(r, PickRow::Model(_)))
                        .cloned(),
                    None => None,
                };
                let own = self.target_values(target).0;
                let browse = self.pick.browse.unwrap_or(own);
                match row {
                    Some(PickRow::Harness(p)) => self.pick.browse = Some(p),
                    Some(PickRow::Model(id)) => {
                        self.pick.open = None;
                        if target == PickTarget::View {
                            self.pick_harness_model(browse, id, window, cx);
                        } else {
                            self.pick_setting(target, browse, id);
                        }
                    }
                    None => {}
                }
            }
        }
        cx.notify();
    }

    fn pick_popover(
        &self,
        target: PickTarget,
        trigger: Button,
        width: f32,
        anchor: Anchor,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let app = cx.entity();
        let toggle = app.clone();
        Popover::new(SharedString::from(format!("pick-pop-{target:?}")))
            .anchor(anchor)
            .open(self.pick.open == Some(target))
            .on_open_change(move |open, window, cx| {
                let open = *open;
                toggle.update(cx, |a, cx| {
                    if open {
                        a.reset_pick(target, window, cx);
                    } else if a.pick.open == Some(target) {
                        a.pick.open = None;
                    }
                    cx.notify();
                });
            })
            .trigger_style(StyleRefinement::default().max_w(px(width)))
            .trigger(trigger)
            // Typing goes straight to the search.
            .track_focus(&self.pick_search(target).read(cx).focus_handle(cx))
            .content(move |_, window, cx| {
                app.update(cx, |a, cx| a.render_pick_body(target, window, cx))
            })
            .into_any_element()
    }

    /// Models of `p` for the picker: the harness's own list when some thread fetched it, else
    /// the built-in one. `(label, id)`, `None` being the harness default.
    fn models_of(&self, p: Provider, env: &crate::env::Env) -> Vec<(String, Option<String>)> {
        let listed = self
            .models
            .values()
            .find(|m| m.provider == p && !m.list.is_empty());
        model_list(p, listed.map(|m| &m.list[..]), env.default_label(p))
    }

    /// Apply a model picked in a settings picker.
    fn pick_setting(&mut self, target: PickTarget, p: Provider, model: Option<String>) {
        match target {
            PickTarget::Dictation => {
                let d = &mut self.settings.dictation;
                d.provider = p;
                d.model = model;
            }
            PickTarget::Default(_) => {
                let key = crate::providers::key(p).to_owned();
                match model {
                    Some(m) => self.settings.default_models.insert(key, m),
                    None => self.settings.default_models.remove(&key),
                };
            }
            PickTarget::View => return,
        }
        self.save_settings();
    }

    fn render_pick_body(
        &mut self,
        target: PickTarget,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let view = self.cview();
        if target == PickTarget::View && view.is_none() {
            return div().into_any_element();
        }
        let in_view = target == PickTarget::View;
        let (own, model_now, effort) = self.target_values(target);
        let live = !in_view || self.connected();
        let working = in_view
            && view
                .as_ref()
                .is_some_and(|v| v.status == ThreadStatus::Working);
        let browse = self.pick.browse.unwrap_or(own);
        let query = self.pick_search(target).read(cx).value().to_string();
        if query != self.pick.query {
            self.pick.query = query.clone();
            self.pick.cursor = None;
        }
        let cursor = self.pick.cursor;
        // Threads run in their project's environment; dictation rewrites on this computer.
        let env = match &view {
            Some(v) if in_view => self.env_of_project(&v.project_id),
            _ => &self.envs[0],
        };
        let mut rows = Vec::new();
        self.ask_default(&env.cfg.id.clone(), browse, cx);

        let harnesses = match target {
            PickTarget::Default(_) => Vec::new(),
            _ => self.enabled_providers(Some(own)),
        }
        .into_iter()
        .map(|(name, p)| {
            let missing = p != own && env.has(p) == Some(false);
            let clickable = !missing && (p == own || (live && !working));
            let keyed = clickable && {
                rows.push(PickRow::Harness(p));
                cursor == Some(rows.len() - 1)
            };
            let on = p == browse;
            div()
                .id(SharedString::from(format!("pick-h-{name}")))
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(30.))
                .px(px(8.))
                .rounded(px(6.))
                .text_size(px(theme::text::MD))
                .when(on, |d| d.bg(pal.accent))
                .when(keyed && !on, |d| d.bg(pal.accent.opacity(0.5)))
                .when(!on && !missing, |d| {
                    d.hover(|s| s.bg(pal.accent.opacity(0.5)))
                })
                .when(missing, |d| d.text_color(pal.muted_fg).opacity(0.6))
                .child(icon(crate::providers::glyph(p)).with_size(Size::Size(px(theme::glyph::MD))))
                .child(div().flex_1().min_w_0().truncate().child(name))
                .children(self.full_until(env, p).map(|s| {
                    div()
                        .flex_none()
                        .text_size(px(theme::text::XS))
                        .text_color(pal.error_fg)
                        .child(s)
                }))
                .when(p == own, |d| {
                    d.child(div().size(px(6.)).rounded_full().bg(pal.primary))
                })
                .when(missing, |d| {
                    d.child(div().text_size(px(theme::text::XS)).child("not installed"))
                })
                .when(clickable, |d| {
                    d.on_click(cx.listener(move |a, _, _, cx| {
                        a.pick.browse = Some(p);
                        cx.notify();
                    }))
                })
                .into_any_element()
        })
        .collect::<Vec<_>>();

        // The browsed harness's models: the thread's own list in the composer, else the
        // harness's list if known, else built in.
        let models: Vec<(String, Option<String>)> = match &view {
            Some(v) if in_view && browse == own => self.model_choices(v),
            _ => {
                let default = self
                    .settings
                    .default_models
                    .get(crate::providers::key(browse))
                    .cloned();
                self.models_of(browse, env)
                    .into_iter()
                    .map(|(label, id)| match id {
                        Some(_) if id == default && !matches!(target, PickTarget::Default(_)) => {
                            (format!("{label} (your default)"), id)
                        }
                        _ => (label, id),
                    })
                    .collect()
            }
        };
        let current = (browse == own).then_some(model_now);
        let model_rows = models
            .into_iter()
            .filter(|(l, _)| matches(l, &query))
            .enumerate()
            .map(|(i, (label, id))| {
                let on = current.as_ref() == Some(&id);
                let keyed = live && {
                    rows.push(PickRow::Model(id.clone()));
                    cursor == Some(rows.len() - 1)
                };
                div()
                    .id(("pick-m", i))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(28.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .text_size(px(theme::text::MD))
                    .when(keyed, |d| d.bg(pal.accent))
                    .hover(|s| s.bg(pal.accent.opacity(0.5)))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .when(on, |d| {
                        d.child(icon("check").with_size(Size::Size(px(theme::glyph::MD))))
                    })
                    .when(live, |d| {
                        d.on_click(cx.listener(move |a, _, window, cx| {
                            a.pick.open = None;
                            if target == PickTarget::View {
                                a.pick_harness_model(browse, id.clone(), window, cx);
                            } else {
                                a.pick_setting(target, browse, id.clone());
                            }
                            cx.notify();
                        }))
                    })
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let empty = model_rows.is_empty();
        let forgets = (in_view && browse != own && self.begun()).then(|| {
            let name = crate::providers::label(browse);
            div()
                .px(px(8.))
                .pb(px(6.))
                .text_size(px(theme::text::SM))
                .text_color(pal.muted_fg)
                .child(format!("{name} will not know what was said so far"))
        });
        let default_effort = env.default_effort(own);
        self.pick.rows = rows;
        let efforts = EFFORTS.iter().enumerate().map(|(i, (label, e))| {
            let e = *e;
            let label = match (&default_effort, e) {
                (Some(d), None) => format!("{label} ({d})"),
                _ => (*label).to_owned(),
            };
            Button::new(("pick-e", i))
                .label(label)
                .ghost()
                .xsmall()
                .selected(effort == e)
                .disabled(!live)
                .on_click(cx.listener(move |a, _, _, cx| {
                    if target == PickTarget::Dictation {
                        a.settings.dictation.effort = e;
                        a.save_settings();
                        cx.notify();
                    } else {
                        a.set_effort(e, cx)
                    }
                }))
        });
        let show_effort = !matches!(target, PickTarget::Default(_));
        let agents = (in_view && browse == own)
            .then(|| self.thread_agents())
            .flatten()
            .map(|a| {
                a.list
                    .iter()
                    .map(|x| (x.name.clone(), x.subagent))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let agent_now = self.agent_label();

        let w = if harnesses.is_empty() { 340. } else { 520. };
        let has_harnesses = !harnesses.is_empty();
        div()
            .flex()
            .flex_col()
            .w(px(w))
            .max_w(px(w))
            .gap(px(8.))
            .capture_action(
                cx.listener(move |a, _: &MoveUp, w, cx| a.pick_key(target, Some(false), w, cx)),
            )
            .capture_action(
                cx.listener(move |a, _: &MoveDown, w, cx| a.pick_key(target, Some(true), w, cx)),
            )
            .capture_action(cx.listener(move |a, _: &Enter, w, cx| a.pick_key(target, None, w, cx)))
            .capture_action(cx.listener(|a, _: &Escape, _, cx| {
                cx.stop_propagation();
                a.pick.open = None;
                cx.notify();
            }))
            .child(Input::new(self.pick_search(target)).small().cleanable(true))
            .child(
                div()
                    .flex()
                    .h(px(260.))
                    .gap(px(6.))
                    .when(has_harnesses, |d| {
                        d.child(
                            div()
                                .id("pick-harnesses")
                                .flex_none()
                                .w(px(170.))
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .pr(px(6.))
                                .border_r_1()
                                .border_color(pal.border)
                                .overflow_y_scroll()
                                .child(section(&pal, "Harness"))
                                .children(harnesses),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .children(forgets)
                            .child(
                                div()
                                    .id("pick-models")
                                    .flex_1()
                                    .min_h_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.))
                                    .overflow_y_scroll()
                                    .track_scroll(&self.pick.models_scroll)
                                    .child(section(&pal, "Model"))
                                    .children(model_rows)
                                    .when(empty, |d| {
                                        d.child(
                                            div()
                                                .px(px(8.))
                                                .py(px(6.))
                                                .text_size(px(theme::text::SM))
                                                .text_color(pal.muted_fg)
                                                .child("No models match"),
                                        )
                                    }),
                            ),
                    ),
            )
            .when(show_effort, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .pt(px(8.))
                        .border_t_1()
                        .border_color(pal.border)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .child(row_label(&pal, "Effort"))
                                .children(efforts),
                        )
                        .children(
                            [("Agent", false), ("Subagent", true)]
                                .map(|(label, sub)| {
                                    let row: Vec<_> = agents
                                        .iter()
                                        .enumerate()
                                        .filter(|(_, (_, s))| *s == sub)
                                        .map(|(i, (name, _))| {
                                            let shown = if sub {
                                                format!("@{name}")
                                            } else {
                                                name.clone()
                                            };
                                            let on = agent_now.as_deref() == Some(shown.as_str());
                                            let name = name.clone();
                                            Button::new(("pick-a", i))
                                                .label(shown)
                                                .ghost()
                                                .xsmall()
                                                .selected(on)
                                                .disabled(!live || working)
                                                .on_click(cx.listener(move |a, _, _, cx| {
                                                    a.pick_agent(&name, cx)
                                                }))
                                        })
                                        .collect();
                                    (!row.is_empty()).then(|| {
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap(px(4.))
                                            .child(row_label(&pal, label))
                                            .children(row)
                                    })
                                })
                                .into_iter()
                                .flatten(),
                        ),
                )
            })
            .into_any_element()
    }
}

fn section(pal: &Palette, text: &'static str) -> Div {
    div()
        .px(px(8.))
        .pb(px(2.))
        .text_size(px(theme::text::XS))
        .text_color(pal.muted_fg)
        .child(text)
}

fn row_label(pal: &Palette, text: &'static str) -> Div {
    div()
        .w(px(64.))
        .flex_none()
        .text_size(px(theme::text::SM))
        .text_color(pal.muted_fg)
        .child(text)
}

#[cfg(test)]
mod tests {
    use super::{PickRow, step};
    use bunshn_protocol::Provider;

    #[test]
    fn keys_step_over_rows() {
        let rows = [
            PickRow::Harness(Provider::ClaudeCode),
            PickRow::Harness(Provider::Codex),
            PickRow::Model(None),
            PickRow::Model(Some("m".into())),
        ];
        assert_eq!(step(&rows, None, true), Some(2));
        assert_eq!(step(&rows, None, false), Some(3));
        assert_eq!(step(&rows, Some(3), true), Some(0));
        assert_eq!(step(&rows, Some(0), false), Some(3));
        assert_eq!(step(&rows[..2], None, true), Some(0));
        assert_eq!(step(&[], None, true), None);
    }
}
