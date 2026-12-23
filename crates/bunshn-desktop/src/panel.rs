//! The right panel: one dock of tool tabs (Context, Activity, Diff, Files, Code), each its own
//! component with its own toolbar. The user sizes the dock; maximise fills the window up to
//! the sidebar.

use std::collections::HashSet;

use bunshn_protocol::{Thread, ThreadId};
use gpui_kit::component::{
    Disableable as _, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenuItem},
    tooltip::Tooltip,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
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
                .child(label.to_owned()),
        )
        .child(body)
}

/// A tooltip with `text`, for `.tooltip(..)` on any element with an id.
pub(crate) fn tip(text: String) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |window, cx| Tooltip::new(text.clone()).build(window, cx)
}

/// The row of tabs inside a tool, one per open file or page (`page_tab`). It scrolls sideways.
pub(crate) fn page_tabs(id: &'static str, scroll: &ScrollHandle) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_1()
        .min_w_0()
        .gap(px(2.))
        .overflow_x_scroll()
        .track_scroll(scroll)
}

/// A tab inside a tool. As in the panel's own strip, only the shown one carries a close button,
/// and a middle-click closes any; one that does not close has neither.
pub(crate) fn page_tab(
    id: SharedString,
    label: impl IntoElement,
    on: bool,
    pal: &Palette,
    close: Option<impl Fn(&mut BunshnApp, &mut Window, &mut Context<BunshnApp>) + Clone + 'static>,
    cx: &mut Context<BunshnApp>,
) -> Stateful<Div> {
    let middle = close.clone();
    let button = close.filter(|_| on).map(|close| {
        div()
            .id("close")
            .flex()
            .flex_none()
            .items_center()
            .rounded(px(4.))
            .hover(|s| s.bg(pal.border))
            .tooltip(tip("Close".into()))
            .on_click(cx.listener(move |app, _, window, cx| {
                cx.stop_propagation();
                close(app, window, cx)
            }))
            .child(
                icon("x").with_size(gpui_kit::component::Size::Size(px(crate::theme::glyph::SM))),
            )
    });
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(26.))
        .px_2()
        .rounded(px(6.))
        .text_size(px(crate::theme::text::SM))
        .text_color(if on { pal.foreground } else { pal.muted_fg })
        .when(on, |d| d.bg(pal.accent))
        .cursor_pointer()
        .hover(|s| s.text_color(pal.foreground))
        .child(div().min_w_0().max_w(px(200.)).truncate().child(label))
        .children(button)
        .when_some(middle, |d, close| {
            d.on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |app, _, window, cx| close(app, window, cx)),
            )
        })
}

/// What agents want to show in the panel.
#[derive(Default)]
pub(crate) struct Offers {
    /// Tabs with something that is not on show: a dot stands for it.
    pub dots: Vec<PanelTab>,
    /// An agent opened the panel, and the user has not used it since.
    pub by_agent: bool,
    /// Threads in which the user closed the panel: there it stays closed.
    pub quiet: HashSet<ThreadId>,
}

/// Something new is behind this.
fn dot(pal: &Palette) -> Div {
    div()
        .flex_none()
        .size(px(6.))
        .rounded_full()
        .bg(pal.primary)
}

impl PanelTab {
    pub(crate) const ALL: [PanelTab; 8] = [
        PanelTab::Context,
        PanelTab::Scratch,
        PanelTab::Activity,
        PanelTab::Diff,
        PanelTab::Files,
        PanelTab::Code,
        PanelTab::Automations,
        PanelTab::Preview,
    ];

    fn label(self) -> &'static str {
        match self {
            PanelTab::Context => "Session",
            PanelTab::Activity => "Activity",
            PanelTab::Diff => "Diff",
            PanelTab::Files => "Files",
            PanelTab::Automations => "Automations",
            PanelTab::Preview => "Preview",
            PanelTab::Code => "Code",
            PanelTab::Thread => "Sub-thread",
            PanelTab::Scratch => "Scratchpad",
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
            PanelTab::Code => "braces",
            PanelTab::Thread => "list-tree",
            PanelTab::Scratch => "notebook-pen",
        }
    }
}

impl BunshnApp {
    /// The panel is showing the Diff tab.
    pub(crate) fn diff_open(&self) -> bool {
        self.settings.details_open && self.settings.panel_tab == PanelTab::Diff
    }

    /// Show or hide the tool panel (in the chat header while it is hidden, beside maximise
    /// while it is shown).
    pub(crate) fn render_panel_toggle(&self, cx: &mut Context<Self>) -> AnyElement {
        let open = self.settings.details_open;
        let news = !open && !self.offers.dots.is_empty();
        let button = Button::new("toggle-details")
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
            }));
        let dot = news.then(|| dot(&palette(cx)).absolute().top(px(3.)).right(px(3.)));
        div()
            .relative()
            .child(button)
            .children(dot)
            .into_any_element()
    }

    /// An agent has something for the open thread in `tab`. It comes to the front if the user
    /// has nothing open there and did not close the panel in this thread; otherwise a dot says
    /// so. True when it is in front.
    pub(crate) fn offer_tab(
        &mut self,
        tab: PanelTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let s = &mut self.settings;
        let chat = self.view == crate::View::Chat;
        if chat && s.details_open && s.panel_tab == tab {
            return true;
        }
        let quiet = self
            .selected
            .as_ref()
            .is_none_or(|id| self.offers.quiet.contains(id));
        let free = self.offers.by_agent || !s.details_open && !quiet;
        if chat && free {
            self.set_panel_tab(tab, window, cx);
            self.offers.by_agent = true;
            return true;
        }
        if !s.panel_tabs.contains(&tab) {
            s.panel_tabs.push(tab);
            self.save_settings();
        }
        if !self.offers.dots.contains(&tab) {
            self.offers.dots.push(tab);
        }
        cx.notify();
        false
    }

    /// Another thread comes on screen. A panel that an agent opened and nobody used goes with
    /// the old one.
    pub(crate) fn leave_thread(&mut self, to: Option<&ThreadId>, cx: &mut Context<Self>) {
        let [from, to] = [self.selected.as_ref(), to].map(|id| id.map(|id| self.top_of(id)));
        if from != to {
            self.pad_seen(cx);
            self.offers.dots.clear();
            if std::mem::take(&mut self.offers.by_agent) {
                self.settings.details_open = false;
                self.settings.panel_max = false;
                self.save_settings();
            }
        }
    }

    /// The user closed the panel.
    pub(crate) fn hide_panel(&mut self) {
        self.settings.details_open = false;
        self.offers.by_agent = false;
        self.offers.quiet.extend(self.selected.clone());
    }

    /// "+": the tool tabs to open (checked when in the strip), the terminal and git.
    pub(crate) fn render_tools_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let app = cx.entity();
        let off = self.selected.is_none();
        let git_off = off || !self.connected();
        let term = self.term_open;
        let open_tabs = self.settings.panel_tabs.clone();
        let panel_open = self.settings.details_open;
        Button::new("tools-menu")
            .icon(icon("plus"))
            .ghost()
            .disabled(off)
            .tooltip("Open a tool")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
                let on = |f: fn(&mut BunshnApp, &mut Window, &mut Context<BunshnApp>)| {
                    let app = app.clone();
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        app.update(cx, |a, cx| f(a, window, cx));
                    }
                };
                let git = app.clone();
                let mut menu = menu.min_w(px(220.)).label("Tabs");
                for t in PanelTab::ALL {
                    if t == PanelTab::Preview {
                        continue;
                    }
                    let label = match (t, hint(Cmd::ToggleDiff)) {
                        (PanelTab::Diff, Some(k)) => format!("Diff  {k}"),
                        _ => t.label().to_owned(),
                    };
                    let app = app.clone();
                    menu = menu.item(
                        PopupMenuItem::new(label)
                            .icon(icon(t.glyph()))
                            .checked(panel_open && open_tabs.contains(&t))
                            .on_click(move |_, window, cx| {
                                app.update(cx, |a, cx| a.set_panel_tab(t, window, cx));
                            }),
                    );
                }
                let menu = menu
                    .separator()
                    .item(
                        PopupMenuItem::new(format!(
                            "Terminal  {}",
                            hint(Cmd::ToggleTerminal).unwrap_or("")
                        ))
                        .icon(icon("terminal"))
                        .checked(term)
                        .on_click(on(|a, w, cx| a.toggle_terminal(w, cx))),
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
                    move |m, _, cx| BunshnApp::git_menu(git.clone(), m, cx),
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
        self.offers.by_agent = false;
        self.offers.dots.retain(|t| *t != tab);
        self.settings.panel_tab = tab;
        self.settings.details_open = true;
        if !self.settings.panel_tabs.contains(&tab) {
            self.settings.panel_tabs.push(tab);
        }
        match tab {
            PanelTab::Diff => {
                self.sync_turn_sel(window, cx);
                self.refresh_diff(cx);
            }
            PanelTab::Files => self.files_sync(window, cx),
            PanelTab::Code => self.code_sync(cx),
            PanelTab::Context => self.refresh_latest(cx),
            PanelTab::Activity => self.activity_sync(cx),
            PanelTab::Scratch => self.pad_show(window, cx),
            PanelTab::Automations | PanelTab::Preview | PanelTab::Thread => {}
        }
        self.save_settings();
        cx.notify();
    }

    /// Remove `tab` from the strip; the panel hides when it was the last one.
    pub(crate) fn close_panel_tab(
        &mut self,
        tab: PanelTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if tab == PanelTab::Preview {
            self.clear_preview(cx);
        }
        if tab == PanelTab::Thread {
            self.kids.panel = None;
        }
        let tabs = &mut self.settings.panel_tabs;
        let Some(i) = tabs.iter().position(|&t| t == tab) else {
            cx.notify();
            return;
        };
        tabs.remove(i);
        if self.settings.panel_tab == tab {
            match tabs.get(i.saturating_sub(1)).or(tabs.first()).copied() {
                Some(next) => return self.set_panel_tab(next, window, cx),
                None => {
                    self.hide_panel();
                    self.settings.panel_max = false;
                }
            }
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
        // Show the Preview tab while it has content.
        let tab = match self.settings.panel_tab {
            PanelTab::Preview if self.preview.is_none() => PanelTab::Context,
            PanelTab::Thread if self.kid_in_panel().is_none() => PanelTab::Context,
            t if !self.settings.panel_tabs.contains(&t) => self
                .settings
                .panel_tabs
                .first()
                .copied()
                .unwrap_or_default(),
            t => t,
        };
        let max = self.settings.panel_max;
        // The sub-thread tab is named after the sub-thread it shows.
        let kid_title = self
            .kid_in_panel()
            .map(|t| SharedString::from(t.title.clone()));
        // Own tabs rather than gpui-kit's `TabBar`: its underline tabs pad their labels down to
        // the line, so they sat below the header's centre. These fill the header height, centre
        // their labels on it and draw the underline on its border.
        let shown = self
            .settings
            .panel_tabs
            .iter()
            .copied()
            .filter(|&t| t != PanelTab::Preview || self.preview.is_some())
            .filter(|&t| t != PanelTab::Thread || kid_title.is_some());
        let has_tabs = shown.clone().next().is_some();
        let labels = self.settings.tab_labels;
        let tabs = div().flex().h_full().min_w_0().children(shown.map(|t| {
            let on = t == tab;
            // A narrow panel names only the open tab, so the strip clears the caption buttons.
            let named = match labels {
                crate::settings::TabLabels::Text => true,
                crate::settings::TabLabels::Icons => false,
                crate::settings::TabLabels::Both => on || !compact,
            };
            let name = match (&kid_title, t) {
                (Some(title), PanelTab::Thread) => title.clone(),
                _ => SharedString::from(t.label()),
            };
            let group = SharedString::from(format!("panel-tab-{}", t.label()));
            let close = div()
                .id(SharedString::from(format!("close-tab-{}", t.label())))
                .flex()
                .flex_none()
                .items_center()
                .rounded(px(4.))
                .text_color(pal.muted_fg)
                .hover(|s| s.bg(pal.border).text_color(pal.foreground))
                .tooltip(tip(format!("Close {name}")))
                .on_click(cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    app.close_panel_tab(t, window, cx)
                }))
                .child(
                    icon("x")
                        .with_size(gpui_kit::component::Size::Size(px(crate::theme::glyph::SM))),
                );
            div()
                .id(group)
                .flex()
                .items_center()
                .gap(px(6.))
                .h_full()
                // The sub-thread's name gives way, so its close button stays in view.
                .when(t == PanelTab::Thread, |d| d.min_w_0())
                .px(px(if compact { 10. } else { 8. }))
                .border_b_2()
                .border_color(if on { pal.primary } else { transparent_black() })
                .text_size(px(crate::theme::text::MD))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if on { pal.foreground } else { pal.muted_fg })
                .cursor_pointer()
                .hover(|s| s.text_color(pal.foreground))
                .when(labels != crate::settings::TabLabels::Text, |d| {
                    d.child(
                        icon(t.glyph()).with_size(gpui_kit::component::Size::Size(px(
                            crate::theme::glyph::MD,
                        ))),
                    )
                })
                .when(named, |d| {
                    d.child(
                        div()
                            .id(SharedString::from(format!("tab-name-{}", t.label())))
                            .max_w(px(180.))
                            .min_w_0()
                            .truncate()
                            .child(name.clone())
                            // A sub-thread's name is often cut short.
                            .when(t == PanelTab::Thread, |d| d.tooltip(tip(name.to_string()))),
                    )
                })
                .when(!named, |d| d.tooltip(tip(name.to_string())))
                .when(self.offers.dots.contains(&t), |d| d.child(dot(&pal)))
                // Only the selected tab carries a close button; middle-click closes any tab.
                .when(on, |d| d.child(close))
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |app, _, window, cx| app.close_panel_tab(t, window, cx)),
                )
                .on_click(cx.listener(move |app, _, window, cx| app.set_panel_tab(t, window, cx)))
        }));
        let body: AnyElement = match thread {
            _ if tab == PanelTab::Preview => self.render_preview(cx),
            _ if tab == PanelTab::Thread => self.render_kid_panel(cx),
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
                PanelTab::Code => self.render_code(cx),
                PanelTab::Automations => self.render_automations(t, cx),
                PanelTab::Scratch => self.render_scratch(cx),
                PanelTab::Context | PanelTab::Activity | PanelTab::Preview | PanelTab::Thread => {
                    div()
                        .id("panel-body")
                        .size_full()
                        .overflow_y_scroll()
                        .child(if tab == PanelTab::Context {
                            self.render_context(t, cx)
                        } else {
                            self.render_activity(cx)
                        })
                        .into_any_element()
                }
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
                    .child(
                        chrome::drag_region(div().flex_1().h_full())
                            // Maximised, this row is the only place to drag the window by.
                            .when(max, |d| d.min_w(px(40.))),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .h_full()
                            .when(has_tabs, |d| {
                                d.child(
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
                            })
                            // "+" sits beside the toggle, where the chat header puts it while
                            // the panel is hidden; picking a tab opens the panel.
                            .child(self.render_tools_menu(cx))
                            .child(self.render_panel_toggle(cx)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .track_focus(&self.panel_focus)
                    .on_mouse_down(
                        MouseButton::Left,
                        crate::click_focus(|app| &app.panel_focus, cx),
                    )
                    .capture_any_mouse_down(cx.listener(|app, _, _, _| app.offers.by_agent = false))
                    .child(body),
            )
            .into_any_element()
    }
}
