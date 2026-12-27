//! Zoom and pan of a picture in a view: only the numbers, nothing of the UI.

/// A length across and one down.
pub(crate) type Pair = (f32, f32);

/// How far in the view goes, as a multiple of fit.
const MOST: f32 = 8.;

/// The view's size and the picture's at 100%, in the same unit.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Frame {
    pub view: Pair,
    pub image: Pair,
}

/// Where a picture is drawn. It starts fitted, and centred.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Zoom {
    /// `None` fits the view, also when that changes size.
    scale: Option<f32>,
    /// From the view's centre to the picture's.
    pan: Pair,
}

impl Frame {
    fn fit(self) -> f32 {
        (self.view.0 / self.image.0).min(self.view.1 / self.image.1)
    }

    /// The least and the most zoom. 100% is always within them.
    fn limits(self) -> Pair {
        let fit = self.fit();
        (fit.min(1.), (fit * MOST).max(1.))
    }

    fn is_empty(self) -> bool {
        self.view.0 <= 0. || self.view.1 <= 0.
    }
}

impl Zoom {
    pub(crate) fn fits(&self, frame: Frame) -> bool {
        let fit = frame.fit();
        (self.scale(frame) - fit).abs() <= fit * 0.001
    }

    pub(crate) fn scale(&self, frame: Frame) -> f32 {
        let (least, most) = frame.limits();
        self.scale.map_or(frame.fit(), |s| s.clamp(least, most))
    }

    /// The picture's top left corner in the view, and its size.
    pub(crate) fn place(&self, frame: Frame) -> (Pair, Pair) {
        let scale = self.scale(frame);
        let size = (frame.image.0 * scale, frame.image.1 * scale);
        let pan = self.held(frame);
        let corner = (
            (frame.view.0 - size.0) / 2. + pan.0,
            (frame.view.1 - size.1) / 2. + pan.1,
        );
        (corner, size)
    }

    /// Whether some of the picture is outside the view.
    pub(crate) fn pannable(&self, frame: Frame) -> bool {
        let (x, y) = self.room(frame);
        x > 0.5 || y > 0.5
    }

    /// Zoom by `factor`; what is at `at` in the view stays there.
    pub(crate) fn by(&mut self, frame: Frame, factor: f32, at: Pair) {
        let (least, most) = frame.limits();
        self.to(frame, (self.scale(frame) * factor).clamp(least, most), at);
    }

    pub(crate) fn drag(&mut self, frame: Frame, by: Pair) {
        let pan = self.held(frame);
        self.pan = (pan.0 + by.0, pan.1 + by.1);
        self.pan = self.held(frame);
    }

    /// From fit to 100% around `at`, and from anything else back to fit.
    pub(crate) fn toggle(&mut self, frame: Frame, at: Pair) {
        if self.fits(frame) {
            self.to(frame, 1., at);
        } else {
            *self = Self::default();
        }
    }

    fn to(&mut self, frame: Frame, scale: f32, at: Pair) {
        if frame.is_empty() {
            return;
        }
        let grown = scale / self.scale(frame);
        let pan = self.held(frame);
        let moved = |at: f32, view: f32, pan: f32| {
            let at = at - view / 2.;
            at - (at - pan) * grown
        };
        self.pan = (
            moved(at.0, frame.view.0, pan.0),
            moved(at.1, frame.view.1, pan.1),
        );
        self.scale = Some(scale);
        self.pan = self.held(frame);
        if self.fits(frame) {
            *self = Self::default();
        }
    }

    /// How far the picture can go to each side before its edge comes into the view.
    fn room(&self, frame: Frame) -> Pair {
        let scale = self.scale(frame);
        let room = |view: f32, image: f32| ((image * scale - view) / 2.).max(0.);
        (
            room(frame.view.0, frame.image.0),
            room(frame.view.1, frame.image.1),
        )
    }

    /// The pan, kept within `room`.
    fn held(&self, frame: Frame) -> Pair {
        let (x, y) = self.room(frame);
        (self.pan.0.clamp(-x, x), self.pan.1.clamp(-y, y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fits at 50%.
    const WIDE: Frame = Frame {
        view: (400., 300.),
        image: (800., 400.),
    };
    const MIDDLE: Pair = (200., 150.);

    fn near(a: Pair, b: Pair) {
        assert!(
            (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01,
            "{a:?} is not {b:?}"
        );
    }

    /// The point of the picture (0 to 1) that is at `at` in the view.
    fn under(zoom: &Zoom, frame: Frame, at: Pair) -> Pair {
        let (corner, size) = zoom.place(frame);
        ((at.0 - corner.0) / size.0, (at.1 - corner.1) / size.1)
    }

    #[test]
    fn starts_fitted_and_centred() {
        let zoom = Zoom::default();
        assert!(zoom.fits(WIDE) && !zoom.pannable(WIDE));
        assert_eq!(zoom.scale(WIDE), 0.5);
        assert_eq!(zoom.place(WIDE), ((0., 50.), (400., 200.)));
    }

    #[test]
    fn zooms_around_the_pointer() {
        let mut zoom = Zoom::default();
        zoom.by(WIDE, 4., MIDDLE);
        let at = (120., 90.);
        let before = under(&zoom, WIDE, at);
        zoom.by(WIDE, 1.5, at);
        assert_eq!(zoom.scale(WIDE), 3.);
        near(under(&zoom, WIDE, at), before);
        zoom.by(WIDE, 0.8, at);
        near(under(&zoom, WIDE, at), before);
    }

    #[test]
    fn stops_at_fit_and_at_eight_times_fit() {
        let mut zoom = Zoom::default();
        zoom.by(WIDE, 1000., MIDDLE);
        assert_eq!(zoom.scale(WIDE), 4.);
        zoom.by(WIDE, 0.0001, (10., 10.));
        assert_eq!(zoom, Zoom::default());
    }

    #[test]
    fn reaches_full_size_in_a_small_view() {
        let frame = Frame {
            view: (100., 100.),
            image: (4000., 4000.),
        };
        let mut zoom = Zoom::default();
        zoom.by(frame, 1000., (50., 50.));
        assert_eq!(zoom.scale(frame), 1.);
    }

    #[test]
    fn a_drag_stops_at_the_edges() {
        let mut zoom = Zoom::default();
        zoom.drag(WIDE, (50., 50.));
        assert_eq!(zoom, Zoom::default());

        zoom.by(WIDE, 2., MIDDLE);
        assert!(zoom.pannable(WIDE));
        zoom.drag(WIDE, (30., -20.));
        near(zoom.place(WIDE).0, (-170., -70.));
        zoom.drag(WIDE, (9999., 9999.));
        near(zoom.place(WIDE).0, (0., 0.));
        // Nothing of the drag past the edge is left to undo.
        zoom.drag(WIDE, (-10., -10.));
        near(zoom.place(WIDE).0, (-10., -10.));
        zoom.drag(WIDE, (-9999., -9999.));
        near(zoom.place(WIDE).0, (-400., -100.));
    }

    #[test]
    fn a_side_that_fits_stays_centred() {
        let mut zoom = Zoom::default();
        zoom.by(WIDE, 1.2, (0., 0.));
        zoom.drag(WIDE, (-5., 40.));
        let (corner, _) = zoom.place(WIDE);
        near(corner, (corner.0, 30.));
    }

    #[test]
    fn a_double_click_goes_to_full_size_and_back() {
        let mut zoom = Zoom::default();
        let at = (100., 150.);
        let before = under(&zoom, WIDE, at);
        zoom.toggle(WIDE, at);
        assert_eq!(zoom.scale(WIDE), 1.);
        near(under(&zoom, WIDE, at), before);
        zoom.toggle(WIDE, at);
        assert_eq!(zoom, Zoom::default());
    }

    #[test]
    fn a_small_picture_goes_down_to_full_size() {
        let frame = Frame {
            view: (400., 400.),
            image: (100., 100.),
        };
        let mut zoom = Zoom::default();
        zoom.toggle(frame, (0., 0.));
        assert_eq!(zoom.place(frame), ((150., 150.), (100., 100.)));
        zoom.by(frame, 0.5, (0., 0.));
        assert_eq!(zoom.scale(frame), 1.);
        zoom.by(frame, 4., (0., 0.));
        assert!(zoom.fits(frame));
    }

    #[test]
    fn follows_a_view_that_changes_size() {
        let mut zoom = Zoom::default();
        zoom.by(WIDE, 2., MIDDLE);
        zoom.drag(WIDE, (-9999., 0.));
        let larger = Frame {
            view: (1000., 900.),
            ..WIDE
        };
        near(zoom.place(larger).0, (100., 250.));

        zoom = Zoom::default();
        zoom.by(WIDE, 1.2, MIDDLE);
        let taller = Frame {
            view: (600., 900.),
            ..WIDE
        };
        assert!(zoom.fits(taller));
    }

    #[test]
    fn a_view_without_size_breaks_nothing() {
        let frame = Frame {
            view: (0., 0.),
            image: (800., 400.),
        };
        let mut zoom = Zoom::default();
        zoom.by(frame, 2., (0., 0.));
        zoom.drag(frame, (5., 5.));
        let ((x, y), (w, h)) = zoom.place(frame);
        assert!([x, y, w, h].iter().all(|n| n.is_finite()));
    }
}
