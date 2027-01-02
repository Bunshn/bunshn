//! What the chat's side panel holds (`side.rs`): the widgets, or for a server without widgets of its own folding cards for the thread's tasks (the agent's plan), sub-threads, running commands, latest changes, how full
//! the model's context is, MCP servers, usage (cost per turn) and details (harness, workspace, branch, agent tools).

use bunshn_client::choices::{mode_label, mode_note};
use bunshn_protocol::{PlanStatus, Thread, ThreadStatus, ToolServerState, Usage, Workspace};
use gpui_kit::component::{Disableable as _, Sizable as _, Size, button::Button};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::panel::tip;
use crate::session::{tool_note, tools_summary};
use crate::shell::ellipsize_middle;
use crate::sidebar::{icon, spinner};
use crate::theme::palette;

/// The line of a folding card that is always on show.
pub(crate) struct CardHead {
    pub id: SharedString,
    pub title: AnyElement,
    /// The title may be longer than its place.
    pub cut: bool,
    pub summary: Option<String>,
    /// Seen under the pointer.
    pub menu: Option<AnyElement>,
    /// Brings the card into view.
    pub reveal: Option<AnyElement>,
}

impl BunshnApp {
    /// The side panel: the thread's widgets. An older server has not all of them: then these cards,
    /// with Tasks, Sub-threads, Running and Changes open and Usage and Details closed. A card with
    /// nothing to show is left out.
    pub(crate) fn render_context(
        &self,
        t: &Thread,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let widgets = self.widgets_of(t);
        if let Some((env, all)) = widgets.as_ref().filter(|_| !self.old_cards(t)) {
            return div()
                .flex()
                .flex_col()
                .gap(px(11.))
                .p_3()
                .children(self.render_widgets(t, env, all, cx))
                .children(self.hidden_widgets(env, all, cx))
                .into_any_element();
        }
        // The times of what works: drawn again each second.
        self.clock.read(cx);
        let pal = palette(cx);
        let lead = |glyph: &str, text: String| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .min_w_0()
                .text_size(px(crate::theme::text::MD))
                .font_weight(FontWeight::MEDIUM)
                .child(
                    icon(glyph)
                        .with_size(Size::Size(px(crate::theme::glyph::MD)))
                        .text_color(pal.muted_fg),
                )
                .child(div().min_w_0().truncate().whitespace_nowrap().child(text))
        };
        let sub = |text: String| {
            div()
                .text_size(px(crate::theme::text::SM))
                .text_color(pal.muted_fg)
                .truncate()
                .child(text)
        };
        let path = match self.project(&t.project_id) {
            // Also when the project got one later.
            Some(_) if matches!(t.workspace, Workspace::Folder { .. }) => {
                "A folder of its own".to_owned()
            }
            Some(p) => ellipsize_middle(&crate::palette::short_path(&p.path), 30),
            None => "No project".to_owned(),
        };
        let worktree = matches!(t.workspace, Workspace::Worktree { .. });
        let git = self.git.get(&t.id);
        let branch_el = self.branch_of(t).map(|b| {
            let mut row = div()
                .flex()
                .items_center()
                .gap(px(6.))
                .min_w_0()
                .child(
                    icon(crate::git::branch_glyph(worktree))
                        .with_size(Size::Size(px(crate::theme::glyph::MD)))
                        .text_color(pal.foreground),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(crate::theme::mono())
                        .text_size(px(crate::theme::text::SM))
                        .child(b),
                );
            if let Some(g) = git
                && (g.ahead > 0 || g.behind > 0)
            {
                row = row.child(
                    div()
                        .flex_none()
                        .text_size(px(crate::theme::text::SM))
                        .text_color(pal.muted_fg)
                        .child(format!("· {}", crate::git::sync_label(g.ahead, g.behind))),
                );
            }
            if worktree {
                row = row.child(
                    div()
                        .flex_none()
                        .px(px(5.))
                        .h(px(16.))
                        .flex()
                        .items_center()
                        .rounded(px(3.))
                        .border_1()
                        .border_color(pal.input)
                        .text_size(px(crate::theme::text::XS))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.muted_fg)
                        .child("worktree"),
                );
            }
            let mut col = div().flex().flex_col().gap(px(4.)).child(row);
            if let Some(g) = git {
                let n = g.dirty_files.len();
                // A clean tree is the normal state: say nothing.
                if n > 0 {
                    col = col.child(sub(format!(
                        "{n} uncommitted file{}",
                        if n == 1 { "" } else { "s" }
                    )));
                }
            }
            col
        });
        let row = |mark: AnyElement, text: String, tail: Option<String>, dim: bool| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .min_h(px(26.))
                .text_size(px(crate::theme::text::MD))
                .child(div().flex_none().w(px(14.)).child(mark))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .when(dim, |d| d.text_color(pal.muted_fg))
                        .child(text),
                )
                .children(tail.map(|t| {
                    div()
                        .flex_none()
                        .text_size(px(crate::theme::text::SM))
                        .text_color(pal.muted_fg)
                        .child(t)
                }))
        };
        let mark = |name: &str, colour: Hsla| {
            icon(name)
                .with_size(Size::Size(px(crate::theme::glyph::MD)))
                .text_color(colour)
                .into_any_element()
        };
        let dot = |colour: Hsla| {
            div()
                .mx(px(3.))
                .size(px(7.))
                .rounded_full()
                .bg(colour)
                .into_any_element()
        };
        let mut c = div().flex().flex_col().gap(px(8.)).p_3();
        if let Some((env, all)) = &widgets {
            let others = all.iter().filter(|w| !w.is_pull());
            let others: Vec<_> = others.copied().collect();
            c = c.children(self.render_widgets(t, env, &others, cx));
        } else if let Some(plan) = self.tl.plan.as_deref().filter(|p| !p.is_empty()) {
            let working = t.status == ThreadStatus::Working;
            let done = plan
                .iter()
                .filter(|e| e.status == PlanStatus::Completed)
                .count();
            let rows = div().flex().flex_col().children(plan.iter().map(|e| {
                let lead = match e.status {
                    PlanStatus::Completed => mark("circle-check", pal.success_fg),
                    // A plan left in progress by an interrupted turn must not spin.
                    PlanStatus::InProgress if working => spinner(&pal, crate::theme::glyph::MD),
                    PlanStatus::InProgress => mark("circle-dot", pal.muted_fg),
                    PlanStatus::Pending => mark("circle", pal.input),
                };
                row(
                    lead,
                    e.content.clone(),
                    None,
                    e.status != PlanStatus::InProgress,
                )
            }));
            let summary = format!("{done} of {}", plan.len());
            let rows = rows.into_any_element();
            c = c.child(self.card("progress", "Plan", summary, true, rows, cx));
        }
        if let Some((summary, rows)) = self.render_work(cx) {
            c = c.child(self.card("subs", "Work", summary, true, rows, cx));
        }
        if let Some(block) = self.render_changes_block(cx) {
            let n = self.latest.as_ref().map_or(0, |l| l.files.len());
            let summary = format!("{n} file{}", if n == 1 { "" } else { "s" });
            c = c.child(self.card("changes", "Changes", summary, true, block, cx));
        }
        let pull = widgets.as_ref().map(|(env, all)| {
            let pull = all.iter().filter(|w| w.is_pull());
            (env, pull.copied().collect::<Vec<_>>())
        });
        c = match pull {
            Some((env, pull)) if !pull.is_empty() => {
                c.children(self.render_widgets(t, env, &pull, cx))
            }
            _ if self.pull_is_widget(t) => c,
            _ => c.children(self.render_pull(t, width, cx)),
        };
        if let Some((summary, rows)) = self.render_stashes(t, cx) {
            c = c.child(self.card("stashed", "Stashed", summary, true, rows, cx));
        }
        if !self.turns.is_empty() {
            let summary = self.context_use(&t.id).map(|(used, window)| {
                format!("{} of {}", crate::tokens(used), crate::tokens(window))
            });
            let body = div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .children(self.render_context_bar(&t.id, cx))
                .children(self.started_with(cx))
                .child(self.context_buttons(t, cx))
                .into_any_element();
            let summary = summary.unwrap_or_default();
            c = c.child(self.card("context", "Context", summary, true, body, cx));
        }
        let cost = self.render_cost(t, cx);
        if let Some(view) = self.cview() {
            let plan = self.render_limits(&view, &crate::msgbox::Seat::Main, true, cx);
            let summary = [cost.as_ref().map(|c| c.0.clone()), self.plan_summary(&view)];
            let summary: Vec<String> = summary.into_iter().flatten().collect();
            let body = div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .when_some(cost, |d, (_, cost)| {
                    d.child(cost)
                        .child(div().mx(px(-12.)).h(px(1.)).bg(pal.border))
                })
                .child(plan)
                .into_any_element();
            c = c.child(self.card("usage", "Usage", summary.join(" · "), false, body, cx));
        }
        let starting = self.tools.starting.as_ref() == Some(&t.id);
        let servers = self.tools.list.iter().enumerate().map(|(ix, s)| {
            let lead = match s.state {
                ToolServerState::Starting => spinner(&pal, crate::theme::glyph::MD),
                ToolServerState::Ready => dot(pal.success_fg),
                ToolServerState::SignIn => dot(pal.warning_fg),
                ToolServerState::Off => dot(pal.input),
                ToolServerState::Failed => dot(pal.error_fg),
            };
            let off = s.state == ToolServerState::Off;
            row(lead, s.name.clone(), tool_note(s), off)
                .id(("tool-server", ix))
                .when_some(s.error.clone(), |d, why| d.tooltip(tip(why)))
        });
        let refresh = t.id.clone();
        let body = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(servers)
            .child(
                div().flex().child(
                    Button::new("refresh-tools")
                        .icon(icon("refresh-cw"))
                        .label(if starting { "Starting…" } else { "Refresh" })
                        .outline()
                        .small()
                        .disabled(starting || t.status != ThreadStatus::Idle)
                        .tooltip("Start the agent's MCP servers again. The conversation goes on.")
                        .on_click(
                            cx.listener(move |app, _, _, cx| {
                                app.refresh_tools(refresh.clone(), cx)
                            }),
                        ),
                ),
            )
            .into_any_element();
        let summary = tools_summary(&self.tools.list);
        c = c.child(self.card("tools", "Tools", summary, true, body, cx));
        let provider = crate::providers::label(t.provider);
        let summary = match self.branch_of(t) {
            Some(b) => format!("{provider} · {b}"),
            None => provider.to_owned(),
        };
        let details = div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(lead(
                        crate::providers::glyph(t.provider),
                        provider.to_owned(),
                    ))
                    .child(sub(format!(
                        "{} · {}",
                        match &t.model {
                            Some(m) => m.clone(),
                            None => self.env_of_project(&t.project_id).default_label(t.provider),
                        },
                        mode_label(t.permission_mode)
                    )))
                    .children(mode_note(t.provider, t.permission_mode).map(|n| sub(n.to_owned())))
                    .children(t.tools.as_ref().map(|tools| {
                        sub(if tools.is_empty() {
                            "Only tools that read".to_owned()
                        } else {
                            format!("Reads, and only: {}", tools.join(", "))
                        })
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(lead("folder-git-2", path))
                    .child(sub(format!(
                        "{}{}",
                        self.env_of_project(&t.project_id).cfg.describe(),
                        if worktree { " · git worktree" } else { "" }
                    ))),
            )
            .children(branch_el)
            .child(self.render_agent_tools(t, cx))
            .into_any_element();
        c.child(self.card("details", "Details", summary, false, details, cx))
            .children(widgets.and_then(|(env, all)| self.hidden_widgets(&env, &all, cx)))
            .into_any_element()
    }

    /// One folding card for an older server: a header that toggles the body. The
    /// one-line summary stands in for a folded body, so an open card does not show it. A click flips the card from its default and saves the choice.
    pub(crate) fn card(
        &self,
        key: &'static str,
        title: impl IntoElement,
        summary: String,
        open_by_default: bool,
        body: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = open_by_default != self.settings.cards_flipped.iter().any(|k| k == key);
        let head = CardHead {
            id: key.into(),
            title: title.into_any_element(),
            // Only a title from outside is cut: a heading stays whole beside a long summary.
            cut: key == "pull",
            // How far the plan and the work are is not in their rows.
            summary: (!open || matches!(key, "progress" | "subs")).then_some(summary),
            menu: None,
            reveal: self.card_reveal(key).map(IntoElement::into_any_element),
        };
        let fold = move |app: &mut Self, cx: &mut Context<Self>| {
            let flipped = &mut app.settings.cards_flipped;
            match flipped.iter().position(|k| k == key) {
                Some(i) => drop(flipped.remove(i)),
                None => flipped.push(key.to_owned()),
            }
            app.save_settings();
            if key == "usage" {
                app.limits_look(cx);
            }
            cx.notify();
        };
        self.card_frame(head, open.then_some(body), fold, cx)
    }

    /// How a folding card looks. Without a `body` it is folded.
    pub(crate) fn card_frame(
        &self,
        head: CardHead,
        body: Option<AnyElement>,
        fold: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let open = body.is_some();
        let (group, name) = (head.id.clone(), head.id.clone());
        let menu = head.menu.map(|menu| {
            // Over the summary, which stays where it is.
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .right(px(30.))
                .flex()
                .items_center()
                .opacity(0.)
                .group_hover(group.clone(), |s| s.opacity(1.))
                .child(div().bg(pal.card).child(menu))
        });
        div()
            .relative()
            .group(group)
            .flex()
            .flex_col()
            .rounded(px(8.))
            .bg(pal.card)
            .border_1()
            .border_color(pal.border)
            .children(head.reveal)
            .child(
                div()
                    .relative()
                    .child(
                        div()
                            .id(head.id)
                            .debug_selector(move || name.to_string())
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .min_h(px(36.))
                            .px_3()
                            .cursor_pointer()
                            .text_size(px(crate::theme::text::MD))
                            .child(
                                div()
                                    .flex_1()
                                    .when(head.cut, |d| d.min_w_0())
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(head.title),
                            )
                            .children(head.summary.map(|summary| {
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(crate::theme::text::SM))
                                    .text_color(pal.muted_fg)
                                    .child(summary)
                            }))
                            .child(
                                icon(if open {
                                    "chevron-down"
                                } else {
                                    "chevron-right"
                                })
                                .with_size(Size::Size(px(crate::theme::glyph::SM)))
                                .text_color(pal.muted_fg),
                            )
                            .on_click(cx.listener(move |app, _, _, cx| fold(app, cx))),
                    )
                    .children(menu),
            )
            .children(body.map(|body| div().px_3().pb_3().child(body)))
            .into_any_element()
    }

    /// Cost of the thread, as a one-line summary and a body: the total, tokens, and a column per turn (hover for the turn). Turns
    /// from before usage was stored fall back to what this session saw.
    fn render_cost(&self, t: &Thread, cx: &mut Context<Self>) -> Option<(String, AnyElement)> {
        let pal = palette(cx);
        let per_turn: Vec<(usize, &Usage, bool)> = self
            .turns
            .iter()
            .enumerate()
            .filter_map(|(i, tr)| tr.usage.as_ref().map(|u| (i + 1, u, tr.ok == Some(false))))
            .collect();
        let (input, output, total, n) = if per_turn.is_empty() {
            let (u, n) = self.usage_sum.get(&t.id)?;
            (u.input_tokens, u.output_tokens, u.cost_usd, *n)
        } else {
            per_turn
                .iter()
                .fold((0, 0, 0., 0), |(i, o, c, n), (_, u, _)| {
                    (
                        i + u.input_tokens,
                        o + u.output_tokens,
                        c + u.cost_usd,
                        n + 1,
                    )
                })
        };
        let max = per_turn
            .iter()
            .map(|(_, u, _)| u.cost_usd)
            .fold(0., f64::max)
            .max(1e-9);
        // The last 32 turns, oldest on the left.
        let shown = &per_turn[per_turn.len().saturating_sub(32)..];
        let first = shown.first().map_or(1, |s| s.0);
        let last = shown.last().map_or(1, |s| s.0);
        let columns = (!shown.is_empty()).then(|| {
            div()
                .flex()
                .items_end()
                .gap(px(4.))
                .h(px(56.))
                .w_full()
                .border_b_1()
                .border_color(pal.border)
                .children(shown.iter().map(|(n, u, failed)| {
                    let h = (u.cost_usd / max).clamp(0.04, 1.) as f32;
                    let text = format!(
                        "Turn {n} · {} · in {} · out {}",
                        crate::shell::cost(u.cost_usd),
                        crate::tokens(u.input_tokens),
                        crate::tokens(u.output_tokens)
                    );
                    // A full-height slot per turn, so cheap turns still have a target to hover.
                    div()
                        .id(("cost-bar", *n))
                        .flex_1()
                        .max_w(px(16.))
                        .h_full()
                        .flex()
                        .items_end()
                        .rounded_t(px(3.))
                        .hover(|s| s.bg(pal.muted))
                        .tooltip(tip(text))
                        .child(
                            div()
                                .w_full()
                                .h(relative(h))
                                .rounded_t(px(3.))
                                .bg(if *failed { pal.error } else { pal.primary }),
                        )
                }))
        });
        let chart = columns.map(|c| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .pt(px(4.))
                .child(c)
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .text_size(px(crate::theme::text::XS))
                        .text_color(pal.muted_fg)
                        .child(format!("Turn {first}"))
                        .child(format!("Turn {last}")),
                )
        });
        let body = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(crate::theme::text::XL))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(crate::shell::cost(total)),
                    )
                    .child(
                        div()
                            .text_size(px(crate::theme::text::SM))
                            .text_color(pal.muted_fg)
                            .child(format!("{n} turn{}", if n == 1 { "" } else { "s" })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .text_size(px(crate::theme::text::SM))
                    .text_color(pal.muted_fg)
                    .child(format!("In {}", crate::tokens(input)))
                    .child(format!("Out {}", crate::tokens(output))),
            )
            .children(chart);
        Some((crate::shell::cost(total), body.into_any_element()))
    }
}
