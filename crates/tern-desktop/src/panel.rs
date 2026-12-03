//! The right panel: one dock of tool tabs (Context, Activity, Diff, Files), each its own
//! component with its own toolbar. The user sizes the dock; maximise fills the window up to
//! the sidebar.

use gpui_kit::component::{
    Disableable as _, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenuItem},
    tooltip::Tooltip,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::Thread;

use crate::TernApp;
use crate::chrome;
use crate::keymap::{Cmd, hint};
use crate::settings::PanelTab;
use crate::sidebar::icon;
use crate::theme::{Palette, layout, palette};

/// A tab's toolbar row (actions for that tool), under the tab strip.
pub(crate) fn toolbar(pal: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .flex_wrap()
        .flex_none()
        .min_h(px(40.))
        .px_3()
        .py_1()
        .border_b_1()
        .border_color(pal.border)
}

pub(crate) fn section(pal: &Palette, label: &str, body: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(crate::theme::text::XS))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.muted_fg)
                .child(label.to_uppercase()),
        )
        .child(body)
}

/// A tooltip with `text`, for `.tooltip(..)` on any element with an id.
pub(crate) fn tip(text: String) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |window, cx| Tooltip::new(text.clone()).build(window, cx)
}

impl PanelTab {
    pub(crate) const ALL: [PanelTab; 6] = [
        PanelTab::Context,
        PanelTab::Activity,
        PanelTab::Diff,
        PanelTab::Files,
        PanelTab::Automations,
        PanelTab::Preview,
    ];

    fn label(self) -> &'static str {
        match self {
            PanelTab::Context => "Context",
            PanelTab::Activity => "Activity",
            PanelTab::Diff => "Diff",
            PanelTab::Files => "Files",
            PanelTab::Automations => "Automations",
            PanelTab::Preview => "Preview",
        }
    }

    fn glyph(self) -> &'static str {
        match self {
            PanelTab::Context => "info",
            PanelTab::Activity => "activity",
            PanelTab::Diff => "diff",
            PanelTab::Files => "folder-tree",
            PanelTab::Automations => "zap",
            PanelTab::Preview => "globe",
        }
    }
}

impl TernApp {
    /// The panel is showing the Diff tab.
    pub(crate) fn diff_open(&self) -> bool {
        self.settings.details_open && self.settings.panel_tab == PanelTab::Diff
    }

    /// Show or hide the tool panel (in the chat header while it is hidden, beside maximise
    /// while it is shown).
    pub(crate) fn render_panel_toggle(&self, cx: &mut Context<Self>) -> AnyElement {
        let open = self.settings.details_open;
        Button::new("toggle-details")
            .icon(icon("panel-right"))
            .ghost()
            .selected(open)
            .tooltip(format!(
                "{} tool panel ({})",
                if open { "Hide" } else { "Show" },
                hint(Cmd::ToggleDetails).unwrap_or("")
            ))
            .on_click(cx.listener(|app, _, window, cx| {
                app.settings.panel_max = false;
                app.run(Cmd::ToggleDetails, window, cx)
            }))
            .into_any_element()
    }

    /// "+": the thread's tools that are not tabs (terminal, git) and the diff.
    pub(crate) fn render_tools_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let app = cx.entity();
        let off = self.selected.is_none();
        let git_off = off || !self.connected();
        let term = self.term_open;
        let diff = self.diff_open();
        Button::new("tools-menu")
            .icon(icon("plus"))
            .ghost()
            .disabled(off)
            .tooltip("Tools")
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, window, cx| {
                let on = |f: fn(&mut TernApp, &mut Window, &mut Context<TernApp>)| {
                    let app = app.clone();
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        app.update(cx, |a, cx| f(a, window, cx));
                    }
                };
                let git = app.clone();
                let menu = menu
                    .min_w(px(220.))
                    .item(
                        PopupMenuItem::new(format!(
                            "Terminal  {}",
                            hint(Cmd::ToggleTerminal).unwrap_or("")
                        ))
                        .icon(icon("terminal"))
                        .checked(term)
                        .on_click(on(|a, w, cx| a.toggle_terminal(w, cx))),
                    )
                    .item(
                        PopupMenuItem::new(format!(
                            "Diff  {}",
                            hint(Cmd::ToggleDiff).unwrap_or("")
                        ))
                        .icon(icon("diff"))
                        .checked(diff)
                        .on_click(on(|a, w, cx| a.run(Cmd::ToggleDiff, w, cx))),
                    )
                    .separator();
                if git_off {
                    return menu;
                }
                menu.submenu_with_icon(
                    Some(icon("git-commit-horizontal")),
                    "Git",
                    window,
                    cx,
                    move |m, _, cx| TernApp::git_menu(git.clone(), m, cx),
                )
            })
            .into_any_element()
    }

    /// Open the panel on `tab`, loading what the tab needs.
    pub(crate) fn set_panel_tab(
        &mut self,
        tab: PanelTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.panel_tab = tab;
        self.settings.details_open = true;
        match tab {
            PanelTab::Diff => {
                self.sync_turn_sel(window, cx);
                self.refresh_diff(cx);
            }
            PanelTab::Files => self.files_sync(cx),
            PanelTab::Context => self.refresh_latest(cx),
            PanelTab::Activity | PanelTab::Automations | PanelTab::Preview => {}
        }
        self.save_settings();
        cx.notify();
    }

    /// The right panel: the tab strip (caption-button high, with maximise), then the tab.
    pub(crate) fn render_panel(
        &self,
        thread: Option<&Thread>,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        // The Preview tab exists only while a page is open in it.
        let tab = match self.settings.panel_tab {
            PanelTab::Preview if self.preview.is_none() => PanelTab::Context,
            t => t,
        };
        let max = self.settings.panel_max;
        // Own tabs rather than gpui-kit's `TabBar`: its underline tabs pad their labels down to
        // the line, so they sat below the header's centre. These fill the header height, centre
        // their labels on it and draw the underline on its border.
        let shown = PanelTab::ALL
            .into_iter()
            .filter(|&t| t != PanelTab::Preview || self.preview.is_some());
        let tabs = div().flex().h_full().children(shown.map(|t| {
            let on = t == tab;
            div()
                .id(SharedString::from(format!("panel-tab-{}", t.label())))
                .flex()
                .items_center()
                .gap(px(6.))
                .h_full()
                .px(px(if compact { 10. } else { 8. }))
                .border_b_2()
                .border_color(if on { pal.primary } else { transparent_black() })
                .text_size(px(crate::theme::text::MD))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if on { pal.foreground } else { pal.muted_fg })
                .cursor_pointer()
                .hover(|s| s.text_color(pal.foreground))
                .child(
                    icon(t.glyph())
                        .with_size(gpui_kit::component::Size::Size(px(crate::theme::glyph::MD))),
                )
                // A narrow panel shows icons only, so the strip clears the caption buttons.
                .when(!compact, |d| d.child(t.label()))
                .when(compact, |d| d.tooltip(tip(t.label().to_owned())))
                .on_click(cx.listener(move |app, _, window, cx| app.set_panel_tab(t, window, cx)))
        }));
        let body: AnyElement = match thread {
            _ if tab == PanelTab::Preview => self.render_preview(cx),
            None => div()
                .p_4()
                .text_size(px(crate::theme::text::MD))
                .text_color(pal.muted_fg)
                .child(if self.draft.is_some() {
                    "Tools appear once the first message is sent."
                } else {
                    "No thread selected."
                })
                .into_any_element(),
            Some(t) => match tab {
                // Diff and Files lay out and scroll their own parts.
                PanelTab::Diff => self.render_diff_body(cx),
                PanelTab::Files => self.render_files(cx),
                PanelTab::Automations => self.render_automations(t, cx),
                PanelTab::Context | PanelTab::Activity | PanelTab::Preview => div()
                    .id("panel-body")
                    .size_full()
                    .overflow_y_scroll()
                    .child(if tab == PanelTab::Context {
                        self.render_context(t, cx)
                    } else {
                        self.render_activity(cx)
                    })
                    .into_any_element(),
            },
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(pal.background)
            .child(
                // Same height as the chat header; the caption buttons keep their corner.
                div()
                    .flex()
                    .items_center()
                    .flex_none()
                    .h(px(layout::TOPBAR))
                    .pl_2()
                    .pr(px(chrome::reserved_right() + 8.))
                    .border_b_1()
                    .border_color(pal.border)
                    // Clip the tabs before they reach the buttons.
                    .child(
                        div()
                            .flex()
                            .h_full()
                            .min_w_0()
                            .overflow_hidden()
                            .child(tabs),
                    )
                    .child(div().pl_1().child(self.render_tools_menu(cx)))
                    .child(chrome::drag_region(div().flex_1().h_full()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .h_full()
                            .child(
                                Button::new("max-panel")
                                    .icon(icon(if max { "minimize-2" } else { "maximize-2" }))
                                    .ghost()
                                    .selected(max)
                                    .tooltip(if max {
                                        "Restore panel"
                                    } else {
                                        "Maximise panel"
                                    })
                                    .on_click(cx.listener(|app, _, _, cx| {
                                        app.settings.panel_max = !app.settings.panel_max;
                                        app.save_settings();
                                        cx.notify();
                                    })),
                            )
                            .child(self.render_panel_toggle(cx)),
                    ),
            )
            .child(div().flex().flex_col().flex_1().min_h_0().child(body))
            .into_any_element()
    }
}
