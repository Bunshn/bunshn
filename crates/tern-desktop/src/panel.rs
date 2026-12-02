//! The right panel: one dock of tool tabs (Context, Activity, Diff, Files), each its own
//! component with a title and actions in the panel's header. Diff and Files make the dock wide.

use gpui_kit::component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
    tab::TabBar,
    tooltip::Tooltip,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::Thread;

use crate::TernApp;
use crate::chrome;
use crate::settings::PanelTab;
use crate::sidebar::icon;
use crate::theme::{Palette, layout, palette};

pub(crate) fn section(pal: &Palette, label: &str, body: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(11.))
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
    pub(crate) const ALL: [PanelTab; 4] = [
        PanelTab::Context,
        PanelTab::Activity,
        PanelTab::Diff,
        PanelTab::Files,
    ];

    fn label(self) -> &'static str {
        match self {
            PanelTab::Context => "Context",
            PanelTab::Activity => "Activity",
            PanelTab::Diff => "Diff",
            PanelTab::Files => "Files",
        }
    }

    fn glyph(self) -> &'static str {
        match self {
            PanelTab::Context => "info",
            PanelTab::Activity => "activity",
            PanelTab::Diff => "diff",
            PanelTab::Files => "folder-tree",
        }
    }

    /// Diff and Files need room for code; they use the wide dock.
    pub(crate) fn wide(self) -> bool {
        matches!(self, PanelTab::Diff | PanelTab::Files)
    }
}

impl TernApp {
    /// The panel is showing the Diff tab.
    pub(crate) fn diff_open(&self) -> bool {
        self.settings.details_open && self.settings.panel_tab == PanelTab::Diff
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
            PanelTab::Activity => {}
        }
        self.save_settings();
        cx.notify();
    }

    /// The right panel: header (the tab's title and actions), the tab strip, then the tab.
    pub(crate) fn render_panel(
        &self,
        thread: Option<&Thread>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let tab = self.settings.panel_tab;
        let (left, right) = match (tab, thread) {
            (PanelTab::Diff, Some(_)) => {
                let (l, r) = self.render_diff_actions(cx);
                (Some(l), Some(r))
            }
            (PanelTab::Files, Some(_)) => (None, Some(self.render_files_actions(cx))),
            _ => (None, None),
        };
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .flex_none()
            .h(px(layout::TOPBAR))
            .pl_4()
            .pr(px(chrome::reserved_right() + 8.))
            .child(
                div()
                    .flex_none()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tab.label()),
            )
            .children(left)
            .child(chrome::drag_region(div().flex_1().h_full()))
            .children(right)
            // Under the caption buttons the header toggle closes the panel instead.
            .when(chrome::reserved_right() == 0., |d| {
                d.child(
                    Button::new("close-panel")
                        .icon(icon("x"))
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(|app, _, _, cx| {
                            app.settings.details_open = false;
                            app.save_settings();
                            cx.notify();
                        })),
                )
            });
        let tabs = TabBar::new("panel-tabs")
            .underline()
            .selected_index(PanelTab::ALL.iter().position(|t| *t == tab).unwrap_or(0))
            .children(PanelTab::ALL.map(|t| {
                gpui_kit::component::tab::Tab::new()
                    .label(t.label())
                    .prefix(icon(t.glyph()).xsmall())
            }))
            .on_click(cx.listener(|app, ix: &usize, window, cx| {
                if let Some(t) = PanelTab::ALL.get(*ix) {
                    app.set_panel_tab(*t, window, cx);
                }
            }));
        let body: AnyElement = match thread {
            None => div()
                .p_4()
                .text_size(px(13.))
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
                PanelTab::Context | PanelTab::Activity => div()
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
            .child(header)
            .child(
                div()
                    .flex_none()
                    .px_2()
                    .border_b_1()
                    .border_color(pal.border)
                    .child(tabs),
            )
            .child(div().flex().flex_col().flex_1().min_h_0().child(body))
            .into_any_element()
    }
}
