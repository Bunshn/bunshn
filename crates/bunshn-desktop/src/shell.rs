//! App shell pieces around the timeline: chat header, details dock and status bar.

pub(crate) use bunshn_client::words::cost;
use bunshn_protocol::{Thread, ThreadOrigin};
use gpui_kit::component::{
    Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    input::Input,
    status_bar::StatusBar,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::chrome;
use crate::net::Status;
use crate::place::Strip;
use crate::sidebar::icon;
use crate::theme::{layout, palette};

impl BunshnApp {
    /// 52px header: thread title (with a breadcrumb for children), project chip, panel toggles.
    pub(crate) fn render_header(
        &self,
        title: String,
        thread: Option<&Thread>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let open = thread.is_some() || self.draft.is_some();
        let project_row = thread
            .map(|t| &t.project_id)
            .or(self.draft.as_ref().map(|d| &d.project_id))
            .and_then(|id| self.project(id));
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
        // The project's name opens the thread's folder elsewhere.
        let opens = thread.and(project_row).map(|_| {
            let name = project.clone().unwrap_or_else(|| "default".into());
            let glyph = icon("folder-git-2")
                .with_size(Size::Size(px(crate::theme::glyph::SM)))
                .text_color(pal.muted_fg);
            let button = Button::new("header-project")
                .ghost()
                .small()
                .icon(glyph)
                .label(name)
                .text_color(pal.muted_fg)
                .tooltip("Open in");
            self.open_in_button(button, |_, _| Default::default(), cx)
        });
        let default_tag = is_default && (opens.is_none() || project.is_some());
        let project = project.filter(|_| opens.is_none());
        let chip = |glyph: Option<&str>, text: String| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(px(crate::theme::text::SM))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.muted_fg)
                .when_some(glyph, |d, g| {
                    d.child(
                        icon(g)
                            .with_size(Size::Size(px(crate::theme::glyph::SM)))
                            .text_color(pal.muted_fg),
                    )
                })
                .child(text)
        };
        // The rightmost header leaves room for the caption buttons.
        let rightmost = !self.side_seen(Strip::Dock);
        // The title, the chips and the space after them all drag the window: with the space alone,
        // a long title left nothing to drag by.
        let named =
            chrome::drag_region(div())
                .flex()
                // The project's and the branch's button follow the chips; the space then comes after them.
                .when(opens.is_none() && branch.is_none(), |d| d.flex_1())
                .h_full()
                .min_w_0()
                // Not while renaming: it would cut the field's focus ring.
                .when(!self.renaming, |d| d.overflow_hidden())
                .items_center()
                .gap_2()
                .when_some(parent, |d, p| {
                    let (id, full) = (p.id.clone(), p.title.clone());
                    let mut name = div();
                    // As the window gets narrow, this name gives way before the title does.
                    name.style().flex_shrink = Some(1000.);
                    d.child(
                        name.id("header-parent")
                            .debug_selector(|| "header-parent".into())
                            // A press in here is for the link, not for the window.
                            .occlude()
                            .truncate()
                            .max_w(px(160.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.muted_fg)
                            .cursor_pointer()
                            .hover(|s| s.text_color(pal.foreground))
                            .tooltip(move |window, cx| {
                                let text = format!("Open {full}");
                                gpui_kit::component::tooltip::Tooltip::new(text).build(window, cx)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.select(id.clone(), window, cx)
                            }))
                            .child(p.title.clone()),
                    )
                    .child(div().text_color(pal.muted_fg).child("›"))
                })
                .when_some(thread.and_then(|t| t.origin), |d, o| {
                    d.child(
                        icon(match o {
                            ThreadOrigin::Fork => "git-fork",
                            ThreadOrigin::Spawn | ThreadOrigin::Agent => "split",
                            ThreadOrigin::Side => "message-circle",
                        })
                        .with_size(Size::Size(px(crate::theme::glyph::MD)))
                        .text_color(pal.foreground),
                    )
                })
                .child(if self.renaming && thread.is_some() {
                    div()
                        // A press in here is for the text, not for the window.
                        .occlude()
                        .w(px(320.))
                        .child(Input::new(&self.rename_input).small())
                        .into_any_element()
                } else {
                    div()
                        .id("thread-title")
                        .debug_selector(|| "thread-title".into())
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .when(thread.is_some(), |d| {
                            d.tooltip(|window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new("Double-click to rename")
                                    .build(window, cx)
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|app, ev: &MouseDownEvent, window, cx| {
                                    if ev.click_count == 2 {
                                        // Left to the system, it would maximise the window.
                                        cx.stop_propagation();
                                        app.start_rename(window, cx);
                                    }
                                }),
                            )
                        })
                        .child(title)
                        .into_any_element()
                })
                // Same chip as project and branch, so the header row reads as one set.
                .when(default_tag, |d| d.child(chip(None, "default".into())))
                .when_some(project, |d, p| d.child(chip(Some("folder-git-2"), p)));
        // Both beside the drag area: a press in there is the title bar's.
        let branch = branch.map(|b| {
            let glyph = "git-branch";
            self.render_branch_label(crate::branchmenu::Place::Header, glyph, b, cx)
        });
        div()
            .flex()
            .items_center()
            .gap_2()
            .flex_none()
            .h(px(layout::TOPBAR))
            .px_4()
            .when(rightmost, |d| d.pr(px(chrome::reserved_right() + 8.)))
            .text_size(px(crate::theme::text::LG))
            .when(!self.sidebar_shown, |d| {
                d.pl_2().child(self.render_sidebar_toggle(cx))
            })
            .child(named)
            .when(opens.is_some() || branch.is_some(), |d| {
                let rest = chrome::drag_region(div()).debug_selector(|| "drag-rest".into());
                d.children(opens)
                    .children(branch)
                    .child(rest.flex_1().h_full())
            })
            .children((open && thread.is_some()).then(|| self.render_side_button(cx)))
            // With the tool panel shown, "+" and its toggle live in the panel's tab row.
            .when(rightmost && open, |d| {
                d.child(self.render_tools_menu(None, cx))
                    .child(self.render_panel_toggle(cx))
            })
            .into_any_element()
    }

    /// "Tabs" sub-thread mode: the open thread's whole tree as a row of tabs under the header.
    pub(crate) fn render_sub_tabs(
        &self,
        thread: Option<&Thread>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.settings.sub_threads != crate::settings::SubThreads::Tabs {
            return None;
        }
        let open = thread?;
        let pal = palette(cx);
        let mut root = open;
        for _ in 0..16 {
            let parent = root.parent_id.as_ref();
            match self.threads.iter().find(|x| Some(&x.id) == parent) {
                Some(p) => root = p,
                None => break,
            }
        }
        // Breadth first; the cap keeps a broken parent loop from running away.
        let mut tree = vec![root];
        let mut i = 0;
        while i < tree.len() && tree.len() < 64 {
            let id = &tree[i].id;
            tree.extend(
                self.threads.iter().filter(|x| {
                    x.parent_id.as_ref() == Some(id) && (!x.archived || x.id == open.id)
                }),
            );
            i += 1;
        }
        if tree.len() < 2 {
            return None;
        }
        let hover = pal.accent.opacity(0.5);
        let tabs = tree.into_iter().enumerate().map(|(ix, t)| {
            let on = t.id == open.id;
            let id = t.id.clone();
            let status = match t.status {
                bunshn_protocol::ThreadStatus::Working => {
                    Some(crate::sidebar::spinner(&pal, crate::theme::glyph::SM))
                }
                bunshn_protocol::ThreadStatus::NeedsYou => Some(
                    div()
                        .flex_none()
                        .size(px(7.))
                        .rounded_full()
                        .bg(pal.warning_fg)
                        .into_any_element(),
                ),
                bunshn_protocol::ThreadStatus::Idle => None,
            };
            div()
                .id(("sub-tab", ix))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .h(px(24.))
                .px_2()
                .max_w(px(200.))
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(crate::theme::text::SM))
                .text_color(if on { pal.foreground } else { pal.muted_fg })
                .when(on, |d| d.bg(pal.accent))
                .when(!on, |d| d.hover(move |s| s.bg(hover)))
                .child(div().truncate().child(if ix == 0 {
                    SharedString::from("Main")
                } else {
                    SharedString::from(t.title.clone())
                }))
                .children(status)
                .on_click(cx.listener(move |app, _, window, cx| app.select(id.clone(), window, cx)))
        });
        Some(
            div()
                .id("sub-tabs")
                .flex()
                .flex_none()
                .items_center()
                .gap(px(2.))
                .px_3()
                .pb_1()
                .overflow_x_scroll()
                .children(tabs)
                .into_any_element(),
        )
    }

    /// Tokens in the model's context after the last turn, and the size of its window.
    pub(crate) fn context_use(&self, thread: &bunshn_protocol::ThreadId) -> Option<(u64, u64)> {
        if self.selected.as_ref() == Some(thread) && self.tl.cleared() {
            return None;
        }
        // Live usage, else the last stored turn's (after a restart).
        let u = self.usage.get(thread).or_else(|| {
            let turns = match self.selected.as_ref() == Some(thread) {
                true => &self.turns,
                false => self.kids.turns.get(thread)?,
            };
            turns.iter().rev().find_map(|t| t.usage.as_ref())
        })?;
        Some((u.context_used?, u.context_window.filter(|w| *w > 0)?))
    }

    /// How full the model's context is after the last turn: a bar and "48.2k of 200k".
    pub(crate) fn render_context_bar(
        &self,
        thread: &bunshn_protocol::ThreadId,
        cx: &App,
    ) -> Option<AnyElement> {
        let pal = palette(cx);
        let (used, window) = self.context_use(thread)?;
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
                        .text_size(px(crate::theme::text::SM))
                        .text_color(pal.muted_fg)
                        .child(format!(
                            "{} of {}",
                            crate::tokens(used),
                            crate::tokens(window)
                        )),
                )
                .into_any_element(),
        )
    }

    /// The current environment's connection: a dot colour and "Local · Connected".
    pub(crate) fn conn_state(&self, pal: &crate::theme::Palette) -> (Hsla, String) {
        let name = &self.current_env().cfg.name;
        match (self.status(), &self.error) {
            (Status::Connecting, _) => (pal.warning_fg, format!("{name} · Connecting…")),
            (Status::Connected, None) => (pal.success, format!("{name} · Connected")),
            (Status::Connected, Some(e)) => (pal.warning_fg, format!("{name} · Connected: {e}")),
            (Status::Disconnected(r), _) => (pal.error, format!("{name} · Disconnected: {r}")),
        }
    }

    /// 24px status bar: connection state on the left, usage on the right. Only while something
    /// is wrong; usage is in the Context tab.
    pub(crate) fn render_status_bar(
        &self,
        usage: Option<String>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let pal = palette(cx);
        let (dot, text) = self.conn_state(&pal);
        // Other environments that are down.
        let down = self
            .envs
            .iter()
            .filter(|e| !e.connected() && e.cfg.id != self.current_env().cfg.id)
            .count();
        if matches!(self.status(), Status::Connected) && self.error.is_none() && down == 0 {
            return None;
        }
        // The line above the message box says it: not twice.
        let said = self.says_no_connection()
            && self.view == crate::View::Chat
            && self.cview().is_some()
            && !self.settings.panel_max;
        if said && down == 0 && usage.is_none() {
            return None;
        }
        let text = if said {
            match down {
                0 => String::new(),
                1 => "1 other computer offline".to_owned(),
                n => format!("{n} other computers offline"),
            }
        } else if down > 0 {
            format!(
                "{text}   ·   {down} other computer{} offline",
                if down == 1 { "" } else { "s" }
            )
        } else {
            text
        };
        let mut bar = StatusBar::new()
            .h(px(layout::STATUSBAR))
            .py_0()
            .px_3()
            .text_size(px(crate::theme::text::XS))
            .bg(pal.sidebar)
            .left(div().size(px(6.)).rounded_full().bg(dot))
            .left(text);
        if let Some(u) = usage {
            bar = bar.right(u);
        }
        Some(bar.into_any_element())
    }
}

/// Shorten `s` to about `max` chars by cutting out the middle ("D:\Proj…\Bunshn").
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
    use crate::drawn;
    use gpui_kit::{TestAppContext, px, size};

    /// As a window gets narrow, the branch in the header is cut before the title is.
    #[gpui_kit::test]
    fn the_branch_gets_shorter_before_the_title(cx: &mut TestAppContext) {
        let (app, cx) = drawn::app(cx);
        app.update(cx, |app, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, drawn::project("p", "main"));
            let mut t = drawn::working(1);
            t.title = "Tidy up the parser".into();
            t.branch = Some("feature/a-branch-with-a-rather-long-name".into());
            app.selected = Some(t.id.clone());
            app.threads = vec![t];
            cx.notify();
        });
        let mut widths = |w: f32| {
            cx.simulate_resize(size(px(w), px(700.)));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            ["thread-title", "branch-label-top-name"]
                .map(|name| cx.debug_bounds(name).unwrap().size.width)
        };
        let [title, branch] = widths(1600.);
        let narrow = (6..16)
            .rev()
            .map(|n| widths(n as f32 * 100.))
            .find(|w| w[1] < branch - px(40.))
            .expect("the branch gets shorter");
        assert_eq!(narrow[0], title);
    }

    #[core::prelude::v1::test]
    fn middle_ellipsis_keeps_ends() {
        assert_eq!(ellipsize_middle("short", 30), "short");
        let long = "D:\\Projects\\Some\\Very\\Deep\\Folder\\Bunshn";
        let e = ellipsize_middle(long, 20);
        assert_eq!(e.chars().count(), 20);
        assert!(e.starts_with("D:\\") && e.ends_with("Bunshn") && e.contains('…'));
    }
}
