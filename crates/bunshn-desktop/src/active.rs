//! The strip above the message box: what waits for the user below the open chat (a permission with
//! its buttons, and one line for the questions, which leads to them), and the working line, which
//! says what the chat does now and how much works below it.

use bunshn_client::asks::{name, waited};
use bunshn_client::workers::Mark;
use bunshn_protocol::ThreadId;
use gpui_kit::component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::*;

use crate::BunshnApp;
use crate::theme::{palette, text};
use crate::timeline::now_ms;
use crate::workers::dot;

pub(crate) const ROW_H: f32 = 32.;

impl BunshnApp {
    /// The strip, or nothing when nothing works or waits.
    pub(crate) fn render_active(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // A request shows in one place: a panel in sight has its own.
        let waiting = self.asking(cx);
        let line = self.working_line();
        let (lines, room) = self.lines_now(line.is_some());
        let pal = palette(cx);
        let asks = line.as_ref().is_some_and(|l| l.mark == Mark::NeedsYou);
        let window_h = window.viewport_size().height.as_f32();
        let below = if self.side_seen(crate::place::Strip::Below) {
            crate::layout::below_height(self.settings.terminal_height, window_h)
        } else {
            0.
        };
        let height = window_h - below;
        let permit = self.render_ask_open(height * 0.5, cx);
        if permit.is_none() {
            self.below.cards.borrow_mut().hidden();
        }
        if waiting.is_empty() && line.is_none() && permit.is_none() {
            return None;
        }
        let strip = div()
            .id("active-threads")
            .flex()
            .flex_col()
            .flex_none()
            .mb(px(6.))
            .rounded(px(10.))
            .border_1()
            .border_color(if !waiting.is_empty() || permit.is_some() || asks {
                pal.warning
            } else {
                pal.border
            })
            .overflow_hidden()
            .text_size(px(text::MD));
        let mut rows: Vec<AnyElement> = permit.into_iter().collect();
        rows.extend(self.render_asking(&waiting, cx));
        if let Some(l) = line {
            rows.extend(room.map(|n| self.render_lines(&lines, n, height * 0.3, cx)));
            rows.push(self.render_line(&l, !lines.is_empty(), room.is_some(), cx));
        }
        Some(strip.children(rows).into_any_element())
    }

    /// The one line of the sub-threads that ask something: who and what, or how many. It leads to
    /// the one that waits longest.
    fn render_asking(&self, waiting: &[ThreadId], cx: &mut Context<Self>) -> Option<AnyElement> {
        let pal = palette(cx);
        let first = waiting.first()?;
        let t = self.threads.iter().find(|t| t.id == *first)?;
        let line = self.question_of(first);
        let (who, what) = match waiting.len() {
            1 => (
                name(t),
                line.map_or_else(|| "needs you".to_owned(), |l| format!("asks: {}", l.what)),
            ),
            n => (format!("{n} sub-threads"), "ask you something".to_owned()),
        };
        let age = line.and_then(|l| waited(&l.id, now_ms()));
        let (go, go2) = (first.clone(), first.clone());
        let quiet = |s: String| div().truncate().text_color(pal.muted_fg).child(s);
        let line = div()
            .id("asking")
            .debug_selector(|| "asking".into())
            .flex()
            .items_center()
            .gap(px(8.))
            .w_full()
            .h(px(ROW_H + 4.))
            .px_3()
            .cursor_pointer()
            .hover(|s| s.bg(pal.card))
            .on_click(cx.listener(move |app, _, window, cx| app.go_to_ask(&go, window, cx)))
            .child(dot(pal.warning_fg))
            .child(
                div()
                    .max_w(relative(0.5))
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(who),
            )
            .child(quiet(what).flex_1().min_w_0())
            .children(age.map(|s| quiet(s).flex_none().text_size(px(text::SM))))
            .child(
                Button::new("asking-open")
                    .label("Open")
                    .primary()
                    .xsmall()
                    .on_click(cx.listener(move |app, _, window, cx| {
                        cx.stop_propagation();
                        app.go_to_ask(&go2, window, cx)
                    })),
            );
        Some(line.into_any_element())
    }
}
