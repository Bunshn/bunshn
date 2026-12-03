//! The Preview tab: an HTML fence shown live (scripts on, network off) in a webview placed over
//! the tab's body. The webview is a native child window, so it floats above GPUI and is hidden
//! whenever the tab is not fully on screen (settings, palette, dialogs).

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::*;

use crate::TernApp;
use crate::html::{Base, PreviewRect, document};
use crate::panel::toolbar;
use crate::settings::PanelTab;
use crate::sidebar::icon;
use crate::theme::{self, palette};

impl TernApp {
    /// Opens `src` in the Preview tab, replacing what was there.
    pub(crate) fn open_preview(
        &mut self,
        src: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pal = palette(cx);
        let base = Base::of(&pal, cx.theme().is_dark(), pal.background);
        let html = document(&src, &base, true);
        if !self.html.open_preview(html, window, &self.data_dir) {
            return;
        }
        self.preview = Some(src);
        // New webview: send its bounds again on the next paint.
        self.preview_rect.set(None);
        self.set_panel_tab(PanelTab::Preview, window, cx);
    }

    pub(crate) fn close_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.html.close_preview();
        self.preview = None;
        if self.settings.panel_tab == PanelTab::Preview {
            self.set_panel_tab(PanelTab::Context, window, cx);
        }
        cx.notify();
    }

    /// Shows the webview only while its tab is what the user sees.
    pub(crate) fn sync_preview(&self, window: &mut Window, cx: &mut App) {
        let shown = self.preview.is_some()
            && self.view == crate::View::Chat
            && self.settings.details_open
            && self.settings.panel_tab == PanelTab::Preview
            && self.palette.is_none()
            && !window.has_active_dialog(cx)
            && !window.has_active_sheet(cx);
        self.html.set_preview_visible(shown);
    }

    pub(crate) fn render_preview(&self, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let sink = self.html.bounds_sink();
        let last: Rc<Cell<Option<PreviewRect>>> = self.preview_rect.clone();
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                toolbar(&pal)
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(theme::text::SM))
                            .text_color(pal.muted_fg)
                            .child("Live HTML · scripts on, network off"),
                    )
                    .child(
                        Button::new("close-preview")
                            .icon(icon("x"))
                            .ghost()
                            .small()
                            .tooltip("Close preview")
                            .on_click(
                                cx.listener(|app, _, window, cx| app.close_preview(window, cx)),
                            ),
                    ),
            )
            .child(
                div().flex_1().min_h_0().child(
                    canvas(
                        move |b, _, _| {
                            let rect = [
                                b.origin.x.as_f32(),
                                b.origin.y.as_f32(),
                                b.size.width.as_f32(),
                                b.size.height.as_f32(),
                            ];
                            if last.get() != Some(rect)
                                && let Some(sink) = &sink
                            {
                                last.set(Some(rect));
                                sink.send(rect);
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .size_full(),
                ),
            )
            .into_any_element()
    }
}
