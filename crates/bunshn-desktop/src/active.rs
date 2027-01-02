//! The strip above the message box: what waits for the user below the open chat, answered here, and
//! the working line, which says what the chat does now and how much works below it.

use bunshn_client::asks::{Tree, waited};
use bunshn_client::workers::{Kind, Mark, beside};
use bunshn_protocol::Thread;
use gpui_kit::component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::below::way;
use crate::cards::glyph;
use crate::sidebar::icon;
use crate::theme::{self, palette, text};
use crate::timeline::{hash, now_ms};
use crate::workers::dot;

pub(crate) const ROW_H: f32 = 32.;
/// The most requests with a row of their own.
const MAX_ROWS: usize = 3;

impl BunshnApp {
    /// The strip, or nothing when nothing works or waits.
    pub(crate) fn render_active(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // A request shows in one place: a panel in sight has its own.
        let mut waiting = self.waiting_here();
        waiting.retain(|id| !self.kid_beside(id, cx));
        let line = self.working_line();
        let (lines, room) = self.lines_now(line.is_some());
        let reads = self.below.open.is_some();
        if waiting.is_empty() && line.is_none() && !reads {
            return None;
        }
        let pal = palette(cx);
        let asks = line.as_ref().is_some_and(|l| l.mark == Mark::NeedsYou);
        let strip = div()
            .id("active-threads")
            .flex()
            .flex_col()
            .flex_none()
            .mb(px(6.))
            .rounded(px(10.))
            .border_1()
            .border_color(if !waiting.is_empty() || reads || asks {
                pal.warning
            } else {
                pal.border
            })
            .overflow_hidden()
            .text_size(px(text::MD));
        let window_h = window.viewport_size().height.as_f32();
        let below = if self.side_seen(crate::place::Strip::Below) {
            crate::layout::below_height(self.settings.terminal_height, window_h)
        } else {
            0.
        };
        let height = window_h - below;
        if let Some(open) = self.render_ask_open(height * 0.5, cx) {
            // The lines are gone, and with them the word that the pointer has left them.
            self.work_held = None;
            return Some(strip.child(open).into_any_element());
        }
        let mut rows: Vec<AnyElement> = Vec::new();
        for id in waiting.iter().take(MAX_ROWS) {
            let t = self.threads.iter().find(|t| t.id == *id);
            rows.extend(t.map(|t| self.render_waiting_row(t, cx)));
        }
        if let Some(next) = waiting.get(MAX_ROWS).cloned() {
            let n = waiting.len() - MAX_ROWS;
            let s = if n == 1 { "s" } else { "" };
            let more = div()
                .id("waiting-more")
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(ROW_H))
                .px_3()
                .cursor_pointer()
                .hover(|s| s.bg(pal.card))
                .on_click(cx.listener(move |app, _, _, cx| app.show_first_of(&next, cx)))
                .child(dot(pal.warning_fg))
                .child(format!("{n} more need{s} you"));
            rows.push(more.into_any_element());
        }
        if let Some(l) = line {
            rows.extend(room.map(|n| self.render_lines(&lines, n, height * 0.3, cx)));
            rows.push(self.render_line(&l, !lines.is_empty(), room.is_some(), cx));
        }
        Some(strip.children(rows).into_any_element())
    }

    /// A thread below the open one that asks something: who, the first line of it and for how
    /// long. All of it, and the buttons, come with "Answer".
    fn render_waiting_row(&self, t: &Thread, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let kind = beside(t).map_or(Kind::SubThread.icon(), |(icon, _)| icon);
        let key = hash(&t.id.0) as usize;
        let path = Tree::new(&self.threads).path(&t.id, self.selected.as_ref(), &self.projects);
        let line = self.first_line(&t.id);
        let age = line.and_then(|l| waited(&l.id, now_ms()));
        let id = t.id.clone();
        let id2 = t.id.clone();
        let quiet = |s: String| {
            div()
                .truncate()
                .text_size(px(text::SM))
                .text_color(pal.muted_fg)
                .child(s)
        };
        div()
            .id(("waiting", key))
            .debug_selector(|| format!("waiting-{}", t.id.0))
            .flex()
            .items_center()
            .gap(px(8.))
            .w_full()
            .h(px(ROW_H))
            .px_3()
            .cursor_pointer()
            .hover(|s| s.bg(pal.card))
            .on_click(cx.listener(move |app, _, _, cx| app.show_first_of(&id, cx)))
            .child(dot(pal.warning_fg))
            .child(glyph(kind, theme::glyph::MD, pal.foreground))
            .child(way(&path, &pal).max_w(relative(0.55)).flex_shrink(1.))
            .child(
                quiet(line.map_or_else(String::new, |l| match l.command {
                    true => format!("$ {}", l.what),
                    false => l.what.clone(),
                }))
                .when(line.is_some_and(|l| l.command), |d| {
                    d.font_family(theme::mono())
                })
                .flex_1()
                .min_w_0(),
            )
            .children(age.map(|s| quiet(s).flex_none()))
            .child(
                Button::new(("answer", key))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child("Answer")
                            .child(icon("chevron-up")),
                    )
                    .ghost()
                    .xsmall()
                    .text_color(pal.primary)
                    .on_click(cx.listener(move |app, _, _, cx| {
                        cx.stop_propagation();
                        app.show_first_of(&id2, cx)
                    })),
            )
            .into_any_element()
    }
}
