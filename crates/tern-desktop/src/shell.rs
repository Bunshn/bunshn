//! App shell pieces around the timeline: chat header, details dock and status bar.

use gpui_kit::component::{
    Disableable as _, Selectable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    input::Input,
    status_bar::StatusBar,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::{Thread, ThreadOrigin};

use crate::TernApp;
use crate::chrome;
use crate::keymap::{Cmd, hint};
use crate::net::Status;
use crate::sidebar::icon;
use crate::theme::{layout, palette};

impl TernApp {
    /// 52px header: thread title (with a breadcrumb for children), project chip, panel toggles.
    pub(crate) fn render_header(
        &self,
        title: String,
        thread: Option<&Thread>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let project_row = thread
            .and_then(|t| self.projects.iter().find(|p| p.id == t.project_id))
            .or_else(|| {
                self.draft
                    .as_ref()
                    .and_then(|d| self.projects.iter().find(|p| p.id == d.project_id))
            });
        // A default thread is titled with its project name: show a "default" tag instead of
        // repeating the name in a chip.
        let is_default = thread
            .zip(project_row)
            .is_some_and(|(t, p)| p.default_thread_id == t.id);
        let project = project_row
            .map(|p| p.name.clone())
            .filter(|name| !(is_default && *name == title));
        let parent = thread
            .and_then(|t| t.parent_id.as_ref())
            .and_then(|id| self.threads.iter().find(|x| &x.id == id));
        let branch = thread.and_then(|t| self.branch_of(t));
        let chip = |glyph: &str, text: String| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.))
                .h(px(22.))
                .px(px(7.))
                .rounded(px(6.))
                .border_1()
                .border_color(pal.border)
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.muted_fg)
                .child(
                    icon(glyph)
                        .with_size(Size::Size(px(12.)))
                        .text_color(pal.muted_fg),
                )
                .child(text)
        };
        // The rightmost header leaves room for the caption buttons.
        let rightmost = !self.settings.details_open;
        div()
            .flex()
            .items_center()
            .gap_2()
            .flex_none()
            .h(px(layout::TOPBAR))
            .px_4()
            .when(rightmost, |d| d.pr(px(chrome::reserved_right() + 8.)))
            .border_b_1()
            .border_color(pal.border)
            .text_size(px(14.))
            .when(!self.settings.sidebar_open, |d| {
                d.child(
                    Button::new("show-sidebar")
                        .icon(icon("panel-left"))
                        .ghost()
                        .tooltip(format!(
                            "Show sidebar ({})",
                            hint(Cmd::ToggleSidebar).unwrap_or("")
                        ))
                        .on_click(cx.listener(|app, _, window, cx| {
                            app.run(Cmd::ToggleSidebar, window, cx)
                        })),
                )
            })
            .when_some(parent, |d, p| {
                d.child(
                    div()
                        .truncate()
                        .max_w(px(160.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.muted_fg)
                        .child(p.title.clone()),
                )
                .child(div().text_color(pal.muted_fg).child("›"))
            })
            .when_some(thread.and_then(|t| t.origin), |d, o| {
                d.child(
                    icon(match o {
                        ThreadOrigin::Fork => "git-fork",
                        ThreadOrigin::Spawn => "split",
                        ThreadOrigin::Agent => "bot",
                    })
                    .with_size(Size::Size(px(14.)))
                    .text_color(pal.foreground),
                )
            })
            .child(if self.renaming && thread.is_some() {
                div()
                    .w(px(320.))
                    .child(Input::new(&self.rename_input).small())
                    .into_any_element()
            } else {
                div()
                    .id("thread-title")
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(thread.is_some(), |d| {
                        d.tooltip(|window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new("Double-click to rename")
                                .build(window, cx)
                        })
                    })
                    .on_click(cx.listener(|app, ev: &ClickEvent, window, cx| {
                        if ev.click_count() == 2 {
                            app.start_rename(window, cx);
                        }
                    }))
                    .child(title)
                    .into_any_element()
            })
            .when(is_default, |d| {
                d.child(
                    div()
                        .flex_none()
                        .px(px(5.))
                        .h(px(16.))
                        .flex()
                        .items_center()
                        .rounded(px(3.))
                        .border_1()
                        .border_color(pal.input)
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.muted_fg)
                        .child("default"),
                )
            })
            .when_some(project, |d, p| d.child(chip("folder-git-2", p)))
            .when_some(branch, |d, b| d.child(chip("git-branch", b)))
            .child(chrome::drag_region(div().flex_1().h_full()))
            .child(
                Button::new("toggle-terminal")
                    .icon(icon("terminal"))
                    .ghost()
                    .selected(self.term_open)
                    .disabled(self.selected.is_none())
                    .tooltip(format!(
                        "Toggle terminal ({})",
                        hint(Cmd::ToggleTerminal).unwrap_or("")
                    ))
                    .on_click(cx.listener(|app, _, window, cx| app.toggle_terminal(window, cx))),
            )
            .child(self.render_git_button(cx))
            .child(
                Button::new("toggle-diff")
                    .icon(icon("diff"))
                    .ghost()
                    .selected(self.diff_open())
                    .tooltip(format!(
                        "Show diff ({})",
                        hint(Cmd::ToggleDiff).unwrap_or("")
                    ))
                    .on_click(
                        cx.listener(|app, _, window, cx| app.run(Cmd::ToggleDiff, window, cx)),
                    ),
            )
            .child(
                Button::new("toggle-details")
                    .icon(icon("panel-right"))
                    .ghost()
                    .selected(self.settings.details_open)
                    .tooltip(format!(
                        "Toggle tool panel ({})",
                        hint(Cmd::ToggleDetails).unwrap_or("")
                    ))
                    .on_click(
                        cx.listener(|app, _, window, cx| app.run(Cmd::ToggleDetails, window, cx)),
                    ),
            )
            .into_any_element()
    }

    /// How full the model's context is after the last turn: a bar and "Context 48.2k / 200k".
    pub(crate) fn render_context_bar(
        &self,
        thread: &tern_protocol::ThreadId,
        cx: &App,
    ) -> Option<AnyElement> {
        let pal = palette(cx);
        // Live usage, else the last stored turn's (after a restart).
        let u = self.usage.get(thread).or_else(|| {
            (self.selected.as_ref() == Some(thread))
                .then(|| self.turns.iter().rev().find_map(|t| t.usage.as_ref()))
                .flatten()
        })?;
        let (used, window) = (u.context_used?, u.context_window.filter(|w| *w > 0)?);
        let frac = (used as f32 / window as f32).clamp(0., 1.);
        let colour = if frac > 0.85 {
            pal.error_fg
        } else if frac > 0.6 {
            pal.warning_fg
        } else {
            pal.primary
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .pt(px(2.))
                .child(
                    div()
                        .h(px(4.))
                        .w_full()
                        .rounded_full()
                        .bg(pal.border)
                        .child(div().h_full().w(relative(frac)).rounded_full().bg(colour)),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(pal.muted_fg)
                        .child(format!(
                            "Context {} / {}",
                            crate::tokens(used),
                            crate::tokens(window)
                        )),
                )
                .into_any_element(),
        )
    }

    /// 24px status bar: connection state on the left, usage on the right.
    pub(crate) fn render_status_bar(
        &self,
        usage: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let name = &self.current_env().cfg.name;
        let (dot, text) = match (self.status(), &self.error) {
            (Status::Connecting, _) => (pal.warning_fg, format!("{name} · Connecting…")),
            (Status::Connected, None) => (pal.success, format!("{name} · Connected")),
            (Status::Connected, Some(e)) => (pal.warning_fg, format!("{name} · Connected: {e}")),
            (Status::Disconnected(r), _) => (pal.error, format!("{name} · Disconnected: {r}")),
        };
        // Other environments that are down.
        let down = self
            .envs
            .iter()
            .filter(|e| !e.connected() && e.cfg.id != self.current_env().cfg.id)
            .count();
        let text = if down > 0 {
            format!(
                "{text}   ·   {down} other environment{} offline",
                if down == 1 { "" } else { "s" }
            )
        } else {
            text
        };
        let mut bar = StatusBar::new()
            .h(px(layout::STATUSBAR))
            .py_0()
            .px_3()
            .text_size(px(11.5))
            .bg(pal.sidebar)
            .left(div().size(px(6.)).rounded_full().bg(dot))
            .left(text);
        if let Some(u) = usage {
            bar = bar.right(u);
        }
        bar.into_any_element()
    }
}

pub(crate) fn cost(usd: f64) -> String {
    if usd < 0.01 {
        format!("${usd:.4}")
    } else {
        format!("${usd:.2}")
    }
}

/// Shorten `s` to about `max` chars by cutting out the middle ("D:\Proj…\Tern").
pub fn ellipsize_middle(s: &str, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max {
        return s.to_owned();
    }
    let tail = max * 2 / 3;
    let head = max - tail - 1;
    let head: String = chars[..head].iter().collect();
    let tail: String = chars[chars.len() - tail..].iter().collect();
    format!("{head}…{tail}")
}

#[cfg(test)]
mod tests {
    use super::ellipsize_middle;

    #[core::prelude::v1::test]
    fn middle_ellipsis_keeps_ends() {
        assert_eq!(ellipsize_middle("short", 30), "short");
        let long = "D:\\Projects\\Some\\Very\\Deep\\Folder\\Tern";
        let e = ellipsize_middle(long, 20);
        assert_eq!(e.chars().count(), 20);
        assert!(e.starts_with("D:\\") && e.ends_with("Tern") && e.contains('…'));
    }
}
