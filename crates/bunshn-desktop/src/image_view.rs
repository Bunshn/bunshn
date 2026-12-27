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
        let dragging = self.drag.is_some();
        let picture = canvas(
            move |bounds, _, _| last.set(bounds),
            move |bounds, _, window, _| {
                let ((x, y), (w, h)) = zoom.place(frame(bounds, &image, window));
                let place = Bounds::new(bounds.origin + point(px(x), px(y)), size(px(w), px(h)));
                let _ = window.paint_image(bounds, place, Corners::default(), image, 0, false);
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
