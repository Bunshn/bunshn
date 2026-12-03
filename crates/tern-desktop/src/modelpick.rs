//! The composer's one picker for harness, model, agent and effort level: a button showing all
//! four ("Claude Code · sonnet · High") that opens a popover with the harnesses on the left, the
//! browsed harness's models on the right (filtered by a search field), and rows for the effort
//! level and the harness agent below.

use gpui_kit::component::{
    Disableable as _, Selectable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    input::{Input, InputState},
    popover::Popover,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::{Effort, Provider, Request, ThreadStatus};

use crate::TernApp;
use crate::composer::{CView, DEFAULT_MODEL, models_for, provider_label};
use crate::sidebar::icon;
use crate::theme::{self, Palette, palette};

/// Effort choices; the first is the harness default.
pub const EFFORTS: [(&str, Option<Effort>); 6] = [
    ("Default", None),
    ("Low", Some(Effort::Low)),
    ("Medium", Some(Effort::Medium)),
    ("High", Some(Effort::High)),
    ("Extra high", Some(Effort::XHigh)),
    ("Max", Some(Effort::Max)),
];

pub fn effort_label(e: Option<Effort>) -> &'static str {
    EFFORTS
        .iter()
        .find(|(_, x)| *x == e)
        .map_or("Default", |(l, _)| l)
}

pub struct PickState {
    pub open: bool,
    /// Harness whose models are listed; `None` is the view's own.
    browse: Option<Provider>,
    search: Entity<InputState>,
}

impl PickState {
    pub fn new(window: &mut Window, cx: &mut Context<TernApp>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search models"));
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        Self {
            open: false,
            browse: None,
            search,
        }
    }
}

/// `items` whose label contains every word of `query` (case-insensitive).
fn matches(label: &str, query: &str) -> bool {
    let label = label.to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|w| label.contains(w))
}

impl TernApp {
    /// The view's effort level: the draft's or the thread's.
    pub(crate) fn effort_now(&self) -> Option<Effort> {
        match &self.draft {
            Some(d) => d.effort,
            None => self.selected_thread().and_then(|t| t.effort),
        }
    }

    /// "Claude Code · sonnet · High · build": what the picker button shows.
    pub(crate) fn pick_label(&self, view: &CView) -> String {
        let mut parts = vec![
            provider_label(view.provider).to_owned(),
            self.model_display(view),
        ];
        if let Some(e) = self.effort_now() {
            parts.push(effort_label(Some(e)).to_owned());
        }
        if let Some(a) = self.agent_label() {
            parts.push(a);
        }
        parts.join(" · ")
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
        self.request(req, cx, |app, reply, cx| {
            if let Some(Err(e)) = reply {
                app.error = Some(e);
                cx.notify();
            }
        });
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
            self.request(req, cx, |app, reply, cx| {
                if let Some(Err(e)) = reply {
                    app.error = Some(e);
                    cx.notify();
                }
            });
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
        .disabled(!self.connected());
        let app = cx.entity();
        let toggle = app.clone();
        Popover::new("model-pick-pop")
            .anchor(Anchor::BottomLeft)
            .open(self.pick.open)
            .on_open_change(move |open, window, cx| {
                let open = *open;
                toggle.update(cx, |a, cx| {
                    a.pick.open = open;
                    if open {
                        a.pick.browse = None;
                        a.pick
                            .search
                            .update(cx, |s, cx| s.set_value("", window, cx));
                    }
                    cx.notify();
                });
            })
            .trigger_style(StyleRefinement::default().max_w(px(width)))
            .trigger(trigger)
            .content(move |_, window, cx| app.update(cx, |a, cx| a.render_pick_body(window, cx)))
            .into_any_element()
    }

    fn render_pick_body(&mut self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let Some(view) = self.cview() else {
            return div().into_any_element();
        };
        let live = self.connected();
        let working = view.status == ThreadStatus::Working;
        let browse = self.pick.browse.unwrap_or(view.provider);
        let env = self.env_of_project(&view.project_id);
        let query = self.pick.search.read(cx).value().to_string();

        let harnesses = self
            .enabled_providers(Some(view.provider))
            .into_iter()
            .map(|(name, p)| {
                let missing = p != view.provider && env.has(p) == Some(false);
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
                    .when(!on && !missing, |d| {
                        d.hover(|s| s.bg(pal.accent.opacity(0.5)))
                    })
                    .when(missing, |d| d.text_color(pal.muted_fg).opacity(0.6))
                    .child(
                        icon(crate::providers::glyph(p))
                            .with_size(Size::Size(px(theme::glyph::MD))),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .when(p == view.provider, |d| {
                        d.child(div().size(px(6.)).rounded_full().bg(pal.primary))
                    })
                    .when(missing, |d| {
                        d.child(div().text_size(px(theme::text::XS)).child("not installed"))
                    })
                    .when(
                        !missing && (p == view.provider || (live && !working)),
                        |d| {
                            d.on_click(cx.listener(move |a, _, _, cx| {
                                a.pick.browse = Some(p);
                                cx.notify();
                            }))
                        },
                    )
                    .into_any_element()
            })
            .collect::<Vec<_>>();

        // The browsed harness's models: listed by the harness for the view's own, else built in.
        let models: Vec<(String, Option<String>)> = if browse == view.provider {
            self.model_choices(&view)
        } else {
            let default = self
                .settings
                .default_models
                .get(crate::providers::key(browse))
                .cloned();
            models_for(browse)
                .iter()
                .map(|m| {
                    let id = (*m != DEFAULT_MODEL).then(|| (*m).to_owned());
                    let label = if id.is_some() && id == default {
                        format!("{m} (your default)")
                    } else {
                        (*m).to_owned()
                    };
                    (label, id)
                })
                .collect()
        };
        let current = (browse == view.provider).then(|| view.model.clone());
        let model_rows = models
            .into_iter()
            .filter(|(l, _)| matches(l, &query))
            .enumerate()
            .map(|(i, (label, id))| {
                let on = current.as_ref() == Some(&id);
                div()
                    .id(("pick-m", i))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(28.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .text_size(px(theme::text::MD))
                    .hover(|s| s.bg(pal.accent.opacity(0.5)))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .when(on, |d| {
                        d.child(icon("check").with_size(Size::Size(px(theme::glyph::MD))))
                    })
                    .when(live, |d| {
                        d.on_click(cx.listener(move |a, _, window, cx| {
                            a.pick.open = false;
                            a.pick_harness_model(browse, id.clone(), window, cx);
                            cx.notify();
                        }))
                    })
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let empty = model_rows.is_empty();

        let effort = self.effort_now();
        let efforts = EFFORTS.iter().enumerate().map(|(i, (label, e))| {
            let e = *e;
            Button::new(("pick-e", i))
                .label(*label)
                .ghost()
                .xsmall()
                .selected(effort == e)
                .disabled(!live)
                .on_click(cx.listener(move |a, _, _, cx| a.set_effort(e, cx)))
        });
        let agents = (browse == view.provider)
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

        div()
            .flex()
            .flex_col()
            .w(px(520.))
            .max_w(px(520.))
            .gap(px(8.))
            .child(Input::new(&self.pick.search).small().cleanable(true))
            .child(
                div()
                    .flex()
                    .h(px(260.))
                    .gap(px(6.))
                    .child(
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
                    .child(
                        div()
                            .id("pick-models")
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .overflow_y_scroll()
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
            )
            .child(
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
    use super::{effort_label, matches};
    use tern_protocol::Effort;

    #[test]
    fn search_and_labels() {
        assert!(matches("opencode/claude-sonnet-5-5", "sonnet claude"));
        assert!(!matches("gpt-6-luna", "sonnet"));
        assert!(matches("anything", "  "));
        assert_eq!(effort_label(None), "Default");
        assert_eq!(effort_label(Some(Effort::XHigh)), "Extra high");
    }
}
