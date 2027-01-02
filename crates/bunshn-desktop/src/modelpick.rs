//! The composer's one picker for harness, model, agent and effort level: a button showing all
//! four ("Claude Code · sonnet · High") that opens a popover with the harnesses on the left, the
//! browsed harness's models on the right (filtered by a search field), and rows for the effort
//! level and the harness agent below. Settings use the same picker for the dictation rewrite
//! (harness, model, effort) and each harness's default model ([`PickTarget`]).

use bunshn_client::choices::{
    DEFAULT_MODEL, default_effort_label, effort_levels, matches, model_list, nearest_level,
};
use bunshn_protocol::{
    Effort, EphemeralEvent, ModelInfo, Provider, Request, Response, RunsWith, ThreadStatus,
};
use gpui_kit::component::{
    Disableable as _, Selectable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    input::{Enter, Escape, Input, InputState, MoveDown, MoveUp},
    popover::Popover,
    switch::Switch,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::composer::CView;
use crate::msgbox::Seat;
use crate::sidebar::icon;
use crate::theme::{self, Palette, palette};

/// What a picker edits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PickTarget {
    /// The selected thread or draft (composer).
    View,
    /// Settings > Dictation: the rewrite's harness, model and effort.
    Dictation,
    /// Settings > Agents: your default for new threads of a harness.
    Default(Provider),
    /// The settings of the unfolded project: what its new threads run on.
    Project,
    /// The limit card: what the stopped thread goes on with (`limitstop.rs`).
    GoOn,
}

pub struct PickState {
    /// The box whose picker is open, for [`PickTarget::View`].
    pub seat: Seat,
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
            seat: Seat::Main,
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
    pub(crate) fn effort_now(&self, seat: &Seat) -> Option<Effort> {
        match &self.draft {
            Some(d) if *seat == Seat::Main => d.effort,
            _ => self.seat_thread(seat).and_then(|t| t.effort),
        }
    }

    /// "Claude Code · Opus 5.5 · Medium · build": what the picker button shows, with the
    /// harness defaults resolved so the label always says what will run.
    pub(crate) fn pick_label(&self, view: &CView, seat: &Seat) -> String {
        let env = self.env_of_project(&view.project_id);
        let model = match &view.model {
            Some(_) => self.model_display(view, seat),
            None => default_name(env, view.provider),
        };
        let mut parts = vec![crate::providers::label(view.provider).to_owned(), model];
        let (model, effort) = (view.model.as_deref(), self.effort_now(seat));
        parts.extend(env.run_parts(view.provider, model, effort, self.extra_now(seat)));
        if let Some(a) = self.agent_label(seat) {
            parts.push(a);
        }
        parts.join(" · ")
    }

    /// Something was said in a box's thread, which another harness would not know.
    pub(crate) fn begun(&self, seat: &Seat) -> bool {
        match seat {
            Seat::Main => self.draft.is_none() && !self.turns.is_empty(),
            Seat::Panel(id) => self.kids.turns.get(id).is_some_and(|t| !t.is_empty()),
        }
    }

    pub(crate) fn set_effort(
        &mut self,
        seat: &Seat,
        effort: Option<Effort>,
        cx: &mut Context<Self>,
    ) {
        if *seat == Seat::Main
            && let Some(d) = &mut self.draft
        {
            d.effort = effort;
            cx.notify();
            return;
        }
        let Some(t) = self.seat_thread(seat) else {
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
        seat: &Seat,
        provider: Provider,
        model: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.cview_of(seat) else {
            return;
        };
        if provider == view.provider {
            self.set_options(seat, Some(model), None, cx);
        } else if view.draft {
            self.set_harness(seat, provider, window, cx);
            self.set_options(seat, Some(model), None, cx);
        } else if let Some(t) = self.seat_thread(seat) {
            self.switch_thread(t.id.clone(), provider, model, cx);
        }
    }

    /// The picker button (labelled, or an icon when the composer is compact) and its popover.
    pub(crate) fn render_model_pick(
        &self,
        view: &CView,
        seat: &Seat,
        compact: bool,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let env_id = self.env_of_project(&view.project_id).cfg.id.clone();
        // A panel's box asks once it is used (`ask_box_lists`): drawing it starts no harness.
        if *seat == Seat::Main {
            self.ask_default(&env_id, view.provider, cx);
            // The label needs the model's levels only where something is set.
            if self.effort_now(seat).is_some() || self.extra_now(seat) {
                self.ask_list(&env_id, view.provider, cx);
            }
        }
        let label = self.pick_label(view, seat);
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
        self.pick_popover(
            PickTarget::View,
            seat,
            trigger,
            width,
            Anchor::BottomLeft,
            cx,
        )
    }

    /// A settings picker: a labelled button showing the target's choice.
    pub(crate) fn render_settings_pick(
        &self,
        target: PickTarget,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (p, model, effort) = self.target_values(target);
        let extra = self.target_extra(target);
        let env = self.target_env(target);
        let env_id = env.cfg.id.clone();
        self.ask_default(&env_id, p, cx);
        if effort.is_some() || extra {
            self.ask_list(&env_id, p, cx);
        }
        let model_label = match &model {
            Some(m) => self
                .models_of(p, env)
                .into_iter()
                .find(|(_, id)| id.as_ref() == Some(m))
                .map_or_else(|| m.clone(), |(l, _)| l),
            None => default_name(env, p),
        };
        let mut label = vec![model_label];
        label.extend(env.run_parts(p, model.as_deref(), effort, extra));
        if matches!(target, PickTarget::Dictation | PickTarget::Project) {
            label.insert(0, crate::providers::label(p).to_owned());
        }
        if target == PickTarget::Project && self.target_runs().is_none() {
            label = vec!["Not set".to_owned()];
        }
        let trigger = Button::new(SharedString::from(format!("pick-{target:?}")))
            .icon(icon(crate::providers::glyph(p)))
            .label(label.join(" · "))
            .small()
            .w(px(width))
            .max_w_full()
            .dropdown_caret(true);
        self.pick_popover(target, &Seat::Main, trigger, width, Anchor::TopRight, cx)
    }

    /// The target's harness, model and effort as they are now.
    fn target_values(&self, target: PickTarget) -> (Provider, Option<String>, Option<Effort>) {
        match target {
            PickTarget::View => match self.cview_of(&self.pick.seat) {
                Some(v) => (v.provider, v.model, self.effort_now(&self.pick.seat)),
                None => (Provider::ClaudeCode, None, None),
            },
            PickTarget::Dictation => {
                let d = &self.settings.dictation;
                (d.provider, d.model.clone(), d.effort)
            }
            PickTarget::Default(p) => {
                let r = self.user_runs(p);
                (p, r.model, r.effort)
            }
            PickTarget::Project => match self.target_runs() {
                Some(r) => (r.provider, r.model.clone(), r.effort),
                None => (self.last_provider, None, None),
            },
            PickTarget::GoOn => match self.go_pick() {
                Some(g) => (g.runs.provider, g.runs.model.clone(), g.runs.effort),
                None => (Provider::ClaudeCode, None, None),
            },
        }
    }

    fn target_extra(&self, target: PickTarget) -> bool {
        match target {
            PickTarget::View => self.extra_now(&self.pick.seat),
            PickTarget::Dictation => false,
            PickTarget::Default(p) => self.user_runs(p).extra,
            PickTarget::Project => self.target_runs().is_some_and(|r| r.extra),
            PickTarget::GoOn => self.go_pick().is_some_and(|g| g.runs.extra),
        }
    }

    /// What the unfolded project's new threads run on.
    fn target_runs(&self) -> Option<&RunsWith> {
        self.project_runs(self.open_project.as_ref()?)
    }

    /// The computer whose models the target runs on.
    fn target_env(&self, target: PickTarget) -> &crate::env::Env {
        let project = match target {
            PickTarget::View => self.cview_of(&self.pick.seat).map(|v| v.project_id),
            PickTarget::GoOn => self.cview().map(|v| v.project_id),
            PickTarget::Project => self.open_project.clone(),
            // Dictation rewrites on this computer.
            PickTarget::Dictation | PickTarget::Default(_) => None,
        };
        match project {
            Some(p) => self.env_of_project(&p),
            None => &self.envs[0],
        }
    }

    /// Keep what the unfolded project's new threads run on; `None` forgets it.
    pub(crate) fn set_project_runs(&mut self, runs: Option<RunsWith>, cx: &mut Context<Self>) {
        let Some(project_id) = self.open_project.clone() else {
            return;
        };
        let env_id = self.env_of_project(&project_id).cfg.id.clone();
        let Some(env) = self.env_mut(&env_id) else {
            return;
        };
        let Some(mut told) = env.runs.get().cloned() else {
            return;
        };
        // Shown at once; what the server says then holds.
        told.projects.retain(|(p, _)| p != &project_id);
        told.projects
            .extend(runs.clone().map(|r| (project_id.clone(), r)));
        env.runs.hear(&EphemeralEvent::RunDefaults(told));
        self.fire(Request::SetProjectRuns { project_id, runs }, cx);
        cx.notify();
    }

    fn set_target_effort(
        &mut self,
        target: PickTarget,
        effort: Option<Effort>,
        cx: &mut Context<Self>,
    ) {
        match target {
            PickTarget::View => return self.set_effort(&self.pick.seat.clone(), effort, cx),
            PickTarget::GoOn => return self.set_go_effort(effort, cx),
            PickTarget::Dictation => self.settings.dictation.effort = effort,
            PickTarget::Default(p) => {
                let key = crate::providers::key(p).to_owned();
                match effort {
                    Some(e) => self.settings.default_efforts.insert(key, e),
                    None => self.settings.default_efforts.remove(&key),
                };
            }
            PickTarget::Project => {
                let runs = self.target_runs().cloned();
                let runs = runs.map(|r| RunsWith { effort, ..r });
                return self.set_project_runs(runs, cx);
            }
        }
        self.save_settings();
        cx.notify();
    }

    fn set_target_extra(&mut self, target: PickTarget, on: bool, cx: &mut Context<Self>) {
        match target {
            PickTarget::View => return self.set_extra(&self.pick.seat.clone(), on, cx),
            PickTarget::GoOn => return self.set_go_extra(on, cx),
            PickTarget::Dictation => return,
            PickTarget::Default(p) => {
                let key = crate::providers::key(p).to_owned();
                match on {
                    true => self.settings.default_extras.insert(key),
                    false => self.settings.default_extras.remove(&key),
                };
            }
            PickTarget::Project => {
                let runs = self.target_runs().cloned();
                let runs = runs.map(|r| RunsWith { extra: on, ..r });
                return self.set_project_runs(runs, cx);
            }
        }
        self.save_settings();
        cx.notify();
    }

    /// The search box in the window of this picker.
    fn pick_search(&self, target: PickTarget) -> &Entity<InputState> {
        match target {
            PickTarget::View | PickTarget::GoOn => &self.pick.search,
            PickTarget::Dictation | PickTarget::Default(_) | PickTarget::Project => {
                &self.prefs.pick
            }
        }
    }

    pub(crate) fn reset_pick(
        &mut self,
        target: PickTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pick.open = Some(target);
        let env = self.target_env(target).cfg.id.clone();
        if let Some(e) = self.env_mut(&env) {
            e.retry_lists();
        }
        // Which of them have no room.
        if let (PickTarget::View, Some(view)) = (target, self.cview_of(&self.pick.seat)) {
            let env = self.env_of_project(&view.project_id).cfg.id.clone();
            for (_, p) in self.enabled_providers(Some(view.provider)) {
                self.limits_ask(&env, p, false, true, cx);
            }
        }
        if target == PickTarget::GoOn {
            self.start_go_pick(cx);
        }
        self.pick.browse = None;
        self.pick.cursor = None;
        let search = self.pick_search(target).clone();
        search.update(cx, |s, cx| s.set_value("", window, cx));
    }

    /// Open the picker of the box that has the keyboard.
    pub(crate) fn open_model_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let seat = self.keyboard_seat(window, cx);
        self.open_model_pick_of(seat, window, cx);
    }

    /// Open the picker of the box of `seat`.
    pub(crate) fn open_model_pick_of(
        &mut self,
        seat: Seat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.cview_of(&seat).is_none() || !self.connected() {
            return;
        }
        self.view = crate::View::Chat;
        self.pick.seat = seat;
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
                    Some(PickRow::Model(id)) if target == PickTarget::GoOn => {
                        // Enter again on the picked one goes on.
                        let picked = |g: &crate::limitstop::GoPick| {
                            g.runs.provider == browse && g.runs.model == id
                        };
                        if self.go_pick().is_some_and(picked) {
                            self.go_on_picked(cx);
                        } else {
                            self.pick_go(browse, id, cx);
                        }
                    }
                    Some(PickRow::Model(id)) => {
                        self.pick.open = None;
                        if target == PickTarget::View {
                            let seat = self.pick.seat.clone();
                            self.pick_harness_model(&seat, browse, id, window, cx);
                        } else {
                            self.pick_setting(target, browse, id, cx);
                        }
                    }
                    None => {}
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn pick_popover(
        &self,
        target: PickTarget,
        seat: &Seat,
        trigger: Button,
        width: f32,
        anchor: Anchor,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let app = cx.entity();
        let toggle = app.clone();
        let of = seat.clone();
        Popover::new(SharedString::from(format!("pick-pop-{target:?}")))
            .anchor(anchor)
            // The card's picker is of one thread.
            .open(
                self.pick.open == Some(target)
                    && (target != PickTarget::View || self.pick.seat == *seat)
                    && (target != PickTarget::GoOn || self.go_pick().is_some()),
            )
            .on_open_change(move |open, window, cx| {
                let open = *open;
                toggle.update(cx, |a, cx| {
                    if open {
                        a.pick.seat = of.clone();
                        a.reset_pick(target, window, cx);
                        if target == PickTarget::View && of != Seat::Main {
                            a.ask_box_lists(&of, window, cx);
                        }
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

    /// Models of `p` on that computer: its list, else one that a thread there fetched, else the
    /// built-in one. `(label, id)`, `None` being the harness default.
    pub(crate) fn models_of(
        &self,
        p: Provider,
        env: &crate::env::Env,
    ) -> Vec<(String, Option<String>)> {
        let listed: Option<Vec<ModelInfo>> = env.list(p).map(|l| {
            let info = |m: &bunshn_protocol::HarnessModel| ModelInfo {
                id: m.id.clone(),
                name: m.name.clone(),
            };
            l.iter().map(info).collect()
        });
        let of_thread = || {
            let here = |id: &bunshn_protocol::ThreadId| {
                let thread = self.threads.iter().find(|t| t.id == *id);
                thread.is_some_and(|t| self.env_of_project(&t.project_id).cfg.id == env.cfg.id)
            };
            let fetched = self
                .models
                .iter()
                .find(|(id, m)| m.provider == p && !m.list.is_empty() && here(id));
            fetched.map(|(_, m)| m.list.clone())
        };
        let listed = listed.filter(|l| !l.is_empty()).or_else(of_thread);
        model_list(p, listed.as_deref(), env.default_label(p))
    }

    /// Apply a model picked in a settings picker.
    fn pick_setting(
        &mut self,
        target: PickTarget,
        p: Provider,
        model: Option<String>,
        cx: &mut Context<Self>,
    ) {
        match target {
            PickTarget::Dictation => {
                let d = &mut self.settings.dictation;
                if d.provider != p {
                    d.effort = None;
                }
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
            PickTarget::Project => {
                // Another harness starts from your defaults for it.
                let had = self.target_runs().filter(|r| r.provider == p).cloned();
                let runs = had.unwrap_or_else(|| self.user_runs(p));
                return self.set_project_runs(Some(RunsWith { model, ..runs }), cx);
            }
            PickTarget::View | PickTarget::GoOn => return,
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
        let seat = match target {
            PickTarget::View => self.pick.seat.clone(),
            _ => Seat::Main,
        };
        let view = self.cview_of(&seat);
        let go = target == PickTarget::GoOn;
        if (target == PickTarget::View && view.is_none()) || (go && self.go_pick().is_none()) {
            return div().into_any_element();
        }
        let in_view = target == PickTarget::View;
        let (own, model_now, effort) = self.target_values(target);
        let live = !(in_view || go) || self.connected();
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
        // A project has nothing picked until it has a default.
        let unset = target == PickTarget::Project && self.target_runs().is_none();
        let extra_on = self.target_extra(target);
        // Threads run in their project's environment; dictation rewrites on this computer.
        let env = self.target_env(target);
        let env_id = env.cfg.id.clone();
        let mut rows = Vec::new();
        self.ask_default(&env_id, browse, cx);
        self.ask_list(&env_id, browse, cx);
        if browse != own {
            self.ask_list(&env_id, own, cx);
        }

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
                // On the card, how much room each has; elsewhere only that it is full.
                .children(
                    match go {
                        true => (!missing).then(|| self.room(&env_id, p)),
                        false => self.full_until(env, p).map(|s| (s, true)),
                    }
                    .map(|(s, full)| {
                        div()
                            .flex_none()
                            .text_size(px(theme::text::XS))
                            .text_color(if full { pal.error_fg } else { pal.muted_fg })
                            .child(s)
                    }),
                )
                .when(p == own && !unset, |d| {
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
            Some(v) if in_view && browse == own => self.model_choices(v, &seat),
            // The stopped thread's own list, which its project can add to.
            Some(v) if go && browse == v.provider => self.model_choices(v, &seat),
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
        let model_now_id = model_now.clone();
        let current = (browse == own && !unset).then_some(model_now);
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
                            // It stays open, for the effort.
                            if target == PickTarget::GoOn {
                                a.pick_go(browse, id.clone(), cx);
                            } else if target == PickTarget::View {
                                let seat = a.pick.seat.clone();
                                a.pick_harness_model(&seat, browse, id.clone(), window, cx);
                            } else {
                                a.pick_setting(target, browse, id.clone(), cx);
                            }
                            cx.notify();
                        }))
                    })
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let empty = model_rows.is_empty();
        let forgets = (in_view && browse != own && self.begun(&seat)).then(|| {
            let name = crate::providers::label(browse);
            div()
                .px(px(8.))
                .pb(px(6.))
                .text_size(px(theme::text::SM))
                .text_color(pal.muted_fg)
                .child(format!("{name} will not know what was said so far"))
        });
        // What the Effort row and the switch show is of the model that is picked.
        let announced = env.runs.get().is_some();
        let info = env
            .model(own, model_now_id.as_deref())
            .filter(|_| announced);
        let levels = info.and_then(|m| m.efforts.as_deref());
        let picked_here = browse == own && !unset;
        let extra = match target {
            PickTarget::View => self.extra_switch(&seat),
            PickTarget::Dictation => None,
            // A side chat only reads.
            PickTarget::GoOn if self.side_now(&Seat::Main) => None,
            _ => info.and_then(|m| m.extra.clone()),
        }
        .filter(|_| picked_here);
        let replaced = extra_on && extra.as_ref().is_some_and(|x| x.replaces_effort);
        let default_label = match info {
            Some(m) => default_effort_label(m.default_effort),
            None => {
                let known = model_now_id.is_none() || !announced;
                match env.default_effort(own).filter(|_| known) {
                    Some(d) => format!("Default ({d})"),
                    None => default_effort_label(None),
                }
            }
        };
        let has_row = !(picked_here && levels.is_some_and(<[_]>::is_empty));
        let mut steps = Vec::new();
        if picked_here {
            steps.push((default_label, None));
            steps.extend(effort_levels(levels).into_iter().map(|(l, e)| (l, Some(e))));
        }
        let runs = effort.and_then(|e| nearest_level(e, levels));
        let efforts = steps.into_iter().enumerate().map(|(i, (label, e))| {
            Button::new(("pick-e", i))
                .label(label)
                .ghost()
                .xsmall()
                .selected(runs == e)
                .disabled(!live || replaced)
                .on_click(cx.listener(move |a, _, _, cx| a.set_target_effort(target, e, cx)))
        });
        let efforts: Vec<_> = efforts.collect();
        let extra = extra.map(|x| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_size(px(theme::text::SM)).child(x.name))
                        .child(
                            div()
                                .text_size(px(theme::text::XS))
                                .text_color(pal.muted_fg)
                                .child(x.note),
                        ),
                )
                .child(
                    Switch::new("pick-extra")
                        .checked(extra_on)
                        .disabled(!live)
                        .on_click(cx.listener(move |a, on: &bool, _, cx| {
                            a.set_target_extra(target, *on, cx)
                        })),
                )
        });
        let goes = go.then(|| {
            div().flex().justify_end().child(
                Button::new("pick-go")
                    .label("Go on")
                    .primary()
                    .small()
                    .disabled(!live || self.going_on())
                    .on_click(cx.listener(|a, _, _, cx| a.go_on_picked(cx))),
            )
        });
        self.pick.rows = rows;
        let agents = (in_view && browse == own)
            .then(|| self.thread_agents(&seat))
            .flatten()
            .map(|a| {
                a.list
                    .iter()
                    .map(|x| (x.name.clone(), x.subagent))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let agent_now = self.agent_label(&seat);
        let below = has_row || extra.is_some() || !agents.is_empty();

        let w = if harnesses.is_empty() { 340. } else { 520. };
        // Room for "full until 17:05" beside a name.
        let column = if go { 220. } else { 170. };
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
                                .w(px(column))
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
            .when(below, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .pt(px(8.))
                        .border_t_1()
                        .border_color(pal.border)
                        .when(has_row, |d| {
                            d.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .h(px(24.))
                                    .when(picked_here, |d| d.child(row_label(&pal, "Effort")))
                                    .children(efforts),
                            )
                        })
                        .children(extra)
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
                                                    let seat = a.pick.seat.clone();
                                                    a.pick_agent(&seat, &name, cx)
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
            .children(goes)
            .into_any_element()
    }
}

/// The harness's default model by name, else "Default".
fn default_name(env: &crate::env::Env, p: Provider) -> String {
    let its = env.defaults.iter().find(|(x, ..)| *x == p);
    let model = its.and_then(|(_, m, _)| m.as_ref());
    model.map_or_else(|| DEFAULT_MODEL.to_owned(), |m| m.name.clone())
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
