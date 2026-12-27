//! The Preview tab shows a linked image or runs an HTML fence in a WebView with network access
//! disabled. Windows places the WebView above GPUI, so Bunshn hides it when another view covers it.

use std::cell::Cell;
use std::rc::Rc;

#[cfg(target_os = "linux")]
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::*;

use crate::BunshnApp;
use crate::html::{Base, PreviewRect, document};
use crate::image_view::ImageView;
use crate::linked_image::Source;
use crate::panel::toolbar;
use crate::settings::PanelTab;
use crate::sidebar::icon;
use crate::theme::{self, palette};

pub(crate) enum Preview {
    Html,
    Image(Entity<ImageView>),
}

impl BunshnApp {
    /// Opens `src` in the Preview tab, replacing what was there.
    pub(crate) fn open_preview(
        &mut self,
        src: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Its web view is a part of that window.
        if !self.in_main_window(window) {
            return self.show_in_main(window, cx, |app, window, cx| {
                app.open_preview(src, window, cx)
            });
        }
        let pal = palette(cx);
        let base = Base::of(&pal, cx.theme().is_dark(), pal.background);
        let html = document(&src, &base, true);
        if !self.html.open_preview(html, window, &self.data_dir) {
            return;
        }
        self.preview = Some(Preview::Html);
        self.linked_images.update(cx, |cache, _| cache.pin(None));
        // New webview: send its bounds again on the next paint.
        self.preview_rect.set(None);
        self.set_panel_tab(PanelTab::Preview, window, cx);
    }

    /// Opens `src` in the default browser, with its scripts on: where no webview fits in a tab.
    #[cfg(target_os = "linux")]
    pub(crate) fn open_in_browser(
        &mut self,
        src: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pal = palette(cx);
        let base = Base::of(&pal, cx.theme().is_dark(), pal.background);
        let dir = self.data_dir.clone();
        let saved = cx
            .background_executor()
            .spawn(async move { crate::browser::save_page(&src, &base, &dir) });
        cx.spawn_in(window, async move |_, cx| {
            let saved = saved.await;
            let _ = cx.update(|window, cx| match saved {
                Ok(url) => cx.open_url(url.as_str()),
                Err(e) => window.push_notification(
                    Notification::error(format!("Could not save the page: {e}")),
                    cx,
                ),
            });
        })
        .detach();
    }

    pub(crate) fn close_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_panel_tab(PanelTab::Preview, window, cx);
    }

    pub(crate) fn clear_preview(&mut self, cx: &mut Context<Self>) {
        if matches!(self.preview.take(), Some(Preview::Html)) {
            self.html.close_preview();
        }
        self.linked_images.update(cx, |cache, _| cache.pin(None));
    }

    pub(crate) fn open_image_preview(
        &mut self,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.preview, Some(Preview::Html)) {
            self.html.close_preview();
        }
        // A new view, so the picture starts fitted.
        let cache = self.linked_images.clone();
        let shown = source.clone();
        let view = cx.new(|cx| ImageView::new(cache, shown, cx));
        self.preview = Some(Preview::Image(view));
        self.linked_images
            .update(cx, |cache, _| cache.pin(Some(source.clone())));
        crate::linked_image::load(&self.linked_images, source, true, cx);
        self.set_panel_tab(PanelTab::Preview, window, cx);
    }

    /// Shows the webview only while its tab is what the user sees.
    pub(crate) fn sync_preview(&self, window: &mut Window, cx: &mut App) {
        let shown = matches!(self.preview, Some(Preview::Html))
            && self.in_sight(PanelTab::Preview)
            && self.palette.is_none()
            && self.viewer.is_none()
            && !window.has_active_dialog(cx)
            && !window.has_active_sheet(cx);
        self.html.set_preview_visible(shown);
    }

    pub(crate) fn render_preview(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(Preview::Image(view)) = &self.preview {
            return self.render_image_preview(view, cx);
        }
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
