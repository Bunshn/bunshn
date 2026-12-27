//! The picture in the Preview tab: the wheel or a pinch zooms, a drag pans (`image_zoom.rs` has
//! the numbers).

use std::{cell::Cell, rc::Rc, sync::Arc};

use gpui_kit::component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    image_zoom::{Frame, Pair, Zoom},
    linked_image::{Cache, Source, State},
    theme,
};

/// One press of `+`, or one notch of the wheel.
const STEP: f32 = 1.25;
/// How far one notch of the wheel scrolls, with lines of `LINE`.
const NOTCH: f32 = 60.;
const LINE: Pixels = px(20.);

pub(crate) struct ImageView {
    cache: Entity<Cache>,
    source: Source,
    zoom: Zoom,
    /// Where the pointer was last, while it drags the picture.
    drag: Option<Point<Pixels>>,
    /// Where the view was last drawn.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    focus: FocusHandle,
}

impl ImageView {
    pub(crate) fn new(cache: Entity<Cache>, source: Source, cx: &mut Context<Self>) -> Self {
        Self {
            cache,
            source,
            zoom: Zoom::default(),
            drag: None,
            bounds: Rc::default(),
            focus: cx.focus_handle(),
        }
    }

    pub(crate) fn source(&self) -> &Source {
        &self.source
    }

    pub(crate) fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    fn image(&self, cx: &App) -> Option<Arc<RenderImage>> {
        match self.cache.read(cx).state(&self.source) {
            Some(State::Ready { image, .. }) => Some(image.rendered.clone()),
            _ => None,
        }
    }

    /// Change the zoom, given the frame and the place of `at` (or the middle) in the view.
    fn change(
        &mut self,
        at: Option<Point<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Zoom, Frame, Pair),
    ) {
        let Some(image) = self.image(cx) else { return };
        let bounds = self.bounds.get();
        let at = at.unwrap_or_else(|| bounds.center()) - bounds.origin;
        let before = self.zoom;
        change(
            &mut self.zoom,
            frame(bounds, &image, window),
            (at.x.as_f32(), at.y.as_f32()),
        );
        if self.zoom != before {
            cx.notify();
        }
    }

    fn press(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        cx.stop_propagation();
        if ev.click_count == 2 {
            self.drag = None;
            self.change(Some(ev.position), window, cx, Zoom::toggle);
        } else {
            self.drag = Some(ev.position);
        }
        cx.notify();
    }

    fn pull(&mut self, ev: &MouseMoveEvent, window: &Window, cx: &mut Context<Self>) {
        let Some(last) = self.drag else { return };
        if !ev.dragging() {
            self.release(cx);
            return;
        }
        self.drag = Some(ev.position);
        let by = ev.position - last;
        self.change(None, window, cx, |zoom, frame, _| {
            zoom.drag(frame, (by.x.as_f32(), by.y.as_f32()));
        });
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            cx.notify();
        }
    }

    fn key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let pressed = &ev.keystroke;
        let with = pressed.modifiers;
        // With these it is a shortcut, such as the window's own zoom.
        if with.control || with.alt || with.platform {
            return;
        }
        match pressed.key_char.as_deref().unwrap_or(&pressed.key) {
            "+" | "=" => self.change(None, window, cx, |zoom, f, at| zoom.by(f, STEP, at)),
            "-" => self.change(None, window, cx, |zoom, f, at| zoom.by(f, 1. / STEP, at)),
            "0" => self.change(None, window, cx, |zoom, _, _| *zoom = Zoom::default()),
            _ => return,
        }
        cx.stop_propagation();
    }
}

/// 100% is one pixel of the picture on one pixel of the screen.
fn frame(bounds: Bounds<Pixels>, image: &RenderImage, window: &Window) -> Frame {
    let size = image.size(0);
    let dots = window.scale_factor();
    Frame {
        view: (bounds.size.width.as_f32(), bounds.size.height.as_f32()),
        image: (size.width.0 as f32 / dots, size.height.0 as f32 / dots),
    }
}

impl Render for ImageView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(image) = self.image(cx) else {
            return Empty.into_any_element();
        };
        let pal = theme::palette(cx);
        let now = frame(self.bounds.get(), &image, window);
        let pannable = self.zoom.pannable(now);
        let percent = self.zoom.scale(now) * 100.;
        let (zoom, last, view) = (self.zoom, self.bounds.clone(), cx.entity());
        let resized = view.clone();
        let dragging = self.drag.is_some();
        let picture = canvas(
            move |bounds, window, cx| {
                // The readout and the cursor were made for the size before.
                if last.replace(bounds).size != bounds.size {
                    window.defer(cx, move |_, cx| resized.update(cx, |_, cx| cx.notify()));
                }
            },
            move |bounds, _, window, _| {
                let ((x, y), (w, h)) = zoom.place(frame(bounds, &image, window));
                let place = Bounds::new(bounds.origin + point(px(x), px(y)), size(px(w), px(h)));
                // Not cropped to `bounds`: GPUI crops at whole pixels of the picture, which shows
                // when they are large. The view clips it.
                let _ = window.paint_image(place, place, Corners::default(), image, 0, false);
                if !dragging {
                    return;
                }
                // A drag goes on where the pointer leaves the view.
                let of = view.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        of.update(cx, |view, cx| view.pull(ev, window, cx));
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        view.update(cx, |view, cx| view.release(cx));
                    }
                });
            },
        )
        .size_full();
        div()
            .id("image-view")
            .debug_selector(|| "image-view".into())
            .relative()
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus)
            .when(pannable, |d| {
                if dragging {
                    d.cursor_grabbing()
                } else {
                    d.cursor_grab()
                }
            })
            .on_mouse_down(MouseButton::Left, cx.listener(Self::press))
            .on_scroll(cx.listener(|view, ev: &ScrollEvent, window, cx| {
                let notches = ev.delta.pixel_delta(LINE).y.as_f32() / NOTCH;
                view.change(Some(ev.position), window, cx, |zoom, f, at| {
                    zoom.by(f, STEP.powf(notches), at);
                });
                cx.stop_propagation();
            }))
            .on_pinch(cx.listener(|view, ev: &PinchEvent, window, cx| {
                view.change(Some(ev.position), window, cx, |zoom, f, at| {
                    zoom.by(f, 1. + ev.delta, at);
                });
                cx.stop_propagation();
            }))
            .on_key_down(cx.listener(Self::key))
            .child(picture)
            .when(!self.zoom.fits(now), |d| {
                d.child(
                    div()
                        .debug_selector(|| "image-fit".into())
                        .absolute()
                        .right(px(8.))
                        .bottom(px(8.))
                        .occlude()
                        .rounded(px(6.))
                        .bg(pal.popover)
                        .child(
                            Button::new("image-fit")
                                .ghost()
                                .xsmall()
                                .label(format!("{percent:.0}%"))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.zoom = Zoom::default();
                                    cx.notify();
                                })),
                        ),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{
        AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext, px, size,
    };

    use super::{ImageView, STEP};
    use crate::linked_image::{Cache, Source};
    use crate::settings::PanelTab;
    use crate::{BunshnApp, drawn, keymap, theme};

    /// The app with a large picture open beside the chat, just clicked.
    fn rig(cx: &mut TestAppContext) -> (Entity<BunshnApp>, &mut VisualTestContext) {
        let (app, cx) = drawn::app(cx);
        app.update_in(cx, |app, window, cx| {
            keymap::bind(&Default::default(), cx);
            app.put_project("local".into(), drawn::project("p", "t1"));
            app.threads = vec![drawn::working(1)];
            app.select(app.threads[0].id.clone(), window, cx);
            let source = Source::Web("https://example.com/a.png".parse().unwrap());
            app.linked_images
                .update(cx, |cache, _| cache.put(source.clone(), 6000, 4000));
            app.open_image_preview(source, window, cx);
        });
        cx.run_until_parked();
        let at = cx.debug_bounds("image-view").expect("a picture").center();
        cx.simulate_click(at, Modifiers::default());
        (app, cx)
    }

    #[gpui_kit::test]
    fn shortcuts_go_on_after_its_tab_is_left(cx: &mut TestAppContext) {
        let (app, cx) = rig(cx);
        let sidebar =
            |cx: &mut VisualTestContext| app.read_with(cx, |a, _| a.settings.sidebar_open);
        let before = sidebar(cx);
        cx.simulate_keystrokes("secondary-b");
        assert_ne!(sidebar(cx), before, "with the picture in front");
        app.update_in(cx, |app, window, cx| {
            app.pick_tab(PanelTab::Context, window, cx)
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("secondary-b");
        assert_eq!(sidebar(cx), before, "with another tab in front");
        app.update_in(cx, |app, window, cx| {
            assert!(app.panel_focus.is_focused(window));
            // Only the picture's own focus moves.
            window.focus(&app.focus, cx);
            app.pick_tab(PanelTab::Preview, window, cx);
            app.pick_tab(PanelTab::Context, window, cx);
            assert!(app.focus.is_focused(window));
        });
    }

    #[gpui_kit::test]
    fn the_readout_follows_the_size_of_the_view(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            theme::install(&Default::default(), cx);
        });
        // On its own: the app may happen to draw once more.
        let (view, cx) = cx.add_window_view(|_, cx| {
            let source = Source::Web("https://example.com/a.png".parse().unwrap());
            let cache = cx.new(|_| Cache::default());
            cache.update(cx, |cache, _| cache.put(source.clone(), 6000, 4000));
            ImageView::new(cache, source, cx)
        });
        cx.simulate_resize(size(px(600.), px(400.)));
        view.update_in(cx, |view, window, cx| {
            view.change(None, window, cx, |zoom, f, at| zoom.by(f, STEP, at));
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("image-fit").is_some());
        // Here the picture fits at more than that.
        cx.simulate_resize(size(px(1200.), px(800.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("image-fit").is_none());
    }
}
