//! Context tab: the thread's harness, workspace, branch, status, latest changes, cost per turn
//! and how full the model's context is.

use bunshn_protocol::{Thread, ThreadStatus, Usage, Workspace};
use gpui_kit::component::{Sizable as _, Size};
use gpui_kit::*;

use crate::BunshnApp;
use crate::composer::{mode_label, provider_label};
use crate::panel::{section, tip};
use crate::shell::ellipsize_middle;
use crate::sidebar::icon;
use crate::theme::palette;

impl BunshnApp {
    /// The Context tab: harness, workspace, branch, status, latest changes, cost and context.
    pub(crate) fn render_context(&self, t: &Thread, cx: &mut Context<Self>) -> AnyElement {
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
        let project = self.projects.iter().find(|p| p.id == t.project_id);
        let (dot, status) = match t.status {
            ThreadStatus::Idle => (pal.muted_fg, "Idle"),
            ThreadStatus::Working => (pal.primary, "Working"),
            ThreadStatus::NeedsYou => (pal.warning_fg, "Needs you"),
        };
        let path = project.map_or_else(String::new, |p| {
            ellipsize_middle(&crate::palette::short_path(&p.path), 30)
        });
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
                col = col.child(sub(if n == 0 {
                    "Working tree clean".to_owned()
                } else {
                    format!("{n} uncommitted file{}", if n == 1 { "" } else { "s" })
                }));
            }
            section(&pal, "Branch", col.into_any_element())
        });
        let mut c = div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .p_4()
            .child(section(
                &pal,
                "Provider",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(lead(
                        crate::providers::glyph(t.provider),
                        provider_label(t.provider).to_owned(),
                    ))
                    .child(sub(format!(
                        "{} · {}",
                        match &t.model {
                            Some(m) => m.clone(),
                            None => self.env_of_project(&t.project_id).default_label(t.provider),
                        },
                        mode_label(t.permission_mode)
                    )))
                    .into_any_element(),
            ))
            .child(section(
                &pal,
                "Workspace",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(lead("folder-git-2", path))
                    .child(sub(format!(
                        "{} · {}",
                        self.env_of_project(&t.project_id).cfg.describe(),
                        if worktree {
                            "git worktree"
                        } else {
                            "main checkout"
                        }
                    )))
                    .into_any_element(),
            ))
            .children(branch_el)
            .child(section(
                &pal,
                "Status",
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(crate::theme::text::MD))
                    .font_weight(FontWeight::MEDIUM)
                    .child(div().size(px(7.)).rounded_full().bg(dot))
                    .child(status)
                    .into_any_element(),
            ));
        if let Some(block) = self.render_changes_block(cx) {
            c = c.child(block);
        }
        c.children(self.render_cost(t, cx))
            .child(self.render_agent_tools(t, cx))
            .into_any_element()
    }

    /// Cost of the thread: the total, tokens, and a column per turn (hover for the turn). Turns
    /// from before usage was stored fall back to what this session saw.
    pub(crate) fn render_cost(&self, t: &Thread, cx: &mut Context<Self>) -> Option<AnyElement> {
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
            .children(chart)
            .children(self.render_context_bar(&t.id, cx));
        Some(section(&pal, "Cost", body).into_any_element())
    }
}
