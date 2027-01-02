//! The tabs of a row: as many as fit, all of them whole, then a button for the others, then "+".

use gpui_kit::*;

use crate::theme::{glyph, text};

/// What the row has to know of a tab.
pub(crate) struct Of {
    pub id: SharedString,
    /// The name that it has only while it is in front.
    pub name: Option<SharedString>,
    pub on: bool,
    /// Something in it wants a look.
    pub dot: bool,
    pub unsent: bool,
}

/// The tabs that are not shown.
pub(crate) struct Hidden {
    pub count: usize,
    pub dot: bool,
    /// One of them holds a message that is not sent.
    pub unsent: bool,
    /// There is room for the number alone.
    pub short: bool,
}

/// The button for them.
type More = Box<dyn FnOnce(Hidden) -> AnyElement>;

/// The least that the tab in front shrinks to, in the narrowest row: its mark and its "x".
const LEAST: Pixels = px(58.);
/// With less for it, the button for the others is short.
const TIGHT: Pixels = px(110.);
/// Widths are rounded.
const ROUND: Pixels = px(0.5);

pub(crate) struct TabRow {
    tabs: Vec<(Of, AnyElement)>,
    more: Option<More>,
    /// As wide as `more` can be, and when it is short.
    widest: [AnyElement; 2],
    plus: AnyElement,
}

pub(crate) fn tab_row(
    tabs: Vec<(Of, Stateful<Div>)>,
    plus: impl IntoElement,
    more: impl Fn(Hidden) -> AnyElement + 'static,
) -> TabRow {
    // Digits can differ in width.
    let count = match tabs.len() {
        0..10 => 8,
        10..100 => 88,
        _ => 888,
    };
    let unsent = tabs.iter().any(|(of, _)| of.unsent);
    let widest = [false, true].map(|short| {
        more(Hidden {
            count,
            dot: false,
            unsent,
            short,
        })
    });
    // The cell can be narrower than the tab, which then cuts its name.
    let cell = |(of, tab): (Of, Stateful<Div>)| {
        let tab = tab.flex_shrink(1.).min_w_0();
        (of, div().flex().size_full().child(tab).into_any_element())
    };
    TabRow {
        tabs: tabs.into_iter().map(cell).collect(),
        more: Some(Box::new(more)),
        widest,
        plus: (div().flex().items_center().h_full().child(plus)).into_any_element(),
    }
}

/// How wide a tab is, and how much wider it gets in front.
#[derive(Clone, Copy)]
struct Wide {
    is: Pixels,
    front: Pixels,
}

/// Which tabs show in `room`, in this order, when the button for the others takes `more` of it.
/// Those that fit from the first on, and the one in front at least. If it is not among them it has
/// the last place, and keeps it as the `guest` while another that is shown comes to the front, so
/// that no tab moves for that.
fn fit(
    tabs: &[Wide],
    front: usize,
    guest: Option<usize>,
    room: Pixels,
    more: Pixels,
) -> Vec<usize> {
    // `n` from the first on, and `last`.
    let room = room.max(px(0.));
    let fits = |n: usize, last: Option<usize>, room: Pixels| {
        let all = || tabs[..n].iter().chain(last.map(|ix| &tabs[ix]));
        let sum = all().fold(px(0.), |sum, t| sum + t.is);
        sum + all().fold(px(0.), |most, t| most.max(t.front)) <= room + ROUND
    };
    if fits(tabs.len(), None, room) {
        return (0..tabs.len()).collect();
    }
    let room = room - more;
    let most = |to: usize, last| (0..=to).rev().find(|n| fits(*n, last, room)).unwrap_or(0);
    let first = most(tabs.len() - 1, None);
    let with = |last: usize| {
        let all = (0..most(first, Some(last))).chain([last]);
        all.collect::<Vec<_>>()
    };
    if front >= first {
        return with(front);
    }
    let kept = guest.filter(|ix| *ix >= first).map(with);
    kept.filter(|all| all.contains(&front))
        .unwrap_or_else(|| (0..first).collect())
}

pub(crate) struct Measured {
    tabs: Vec<Wide>,
    /// As [`TabRow::widest`].
    more: [Pixels; 2],
    plus: Pixels,
}

/// The tab that has the last place without being next in the order.
#[derive(Default)]
struct Guest(Option<SharedString>);

impl Element for TabRow {
    type RequestLayoutState = Measured;
    /// The button, if there is one, and the tabs that show.
    type PrepaintState = (Option<AnyElement>, Vec<usize>);

    fn id(&self) -> Option<ElementId> {
        Some("tabs".into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Measured) {
        let any = size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
        let mut style = window.text_style();
        style.font_weight = FontWeight::MEDIUM;
        let mut tabs = Vec::new();
        for (of, tab) in &mut self.tabs {
            let is = tab.layout_as_root(any, window, cx).width;
            // In front it has an "x" too.
            let mut front = px(crate::tabs::GAP + glyph::SM);
            if let Some(name) = &of.name {
                let run = style.to_run(name.len());
                let size = px(text::MD);
                let line = (window.text_system()).shape_line(name.clone(), size, &[run], None);
                front += line.width().ceil().min(px(crate::tabs::NAME)) + px(crate::tabs::GAP);
            }
            tabs.push(match of.on {
                true => Wide {
                    is: is - front,
                    front,
                },
                false => Wide { is, front },
            });
        }
        let measured = Measured {
            more: (self.widest.each_mut()).map(|b| b.layout_as_root(any, window, cx).width),
            plus: self.plus.layout_as_root(any, window, cx).width,
            tabs,
        };
        let sum = (measured.tabs.iter()).fold(px(0.), |sum, t| sum + t.is);
        let front = measured.tabs.iter().map(|t| t.front);
        let all = sum + front.fold(px(0.), Pixels::max) + measured.plus;
        let least = match self.tabs.len() {
            0 => measured.plus,
            1 => LEAST + measured.plus,
            _ => LEAST + measured.more[1] + measured.plus,
        };
        let style = Style {
            size: size(all.ceil().into(), relative(1.).into()),
            min_size: size(least.min(all).into(), Length::Auto),
            flex_shrink: 1.,
            ..Default::default()
        };
        (window.request_layout(style, [], cx), measured)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        wide: &mut Measured,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let id = id.expect("has an id");
        let room = bounds.size.width - wide.plus;
        let short = room - wide.more[0] < TIGHT;
        let wide_more = wide.more[usize::from(short)];
        let high = AvailableSpace::Definite(bounds.size.height);
        let front = self.tabs.iter().position(|(of, _)| of.on).unwrap_or(0);
        let shown = window.with_element_state(id, |guest: Option<Guest>, _| {
            let guest = guest.and_then(|g| g.0);
            let at = guest.and_then(|id| self.tabs.iter().position(|(of, _)| of.id == id));
            let shown = fit(&wide.tabs, front, at, room, wide_more);
            let last = shown.last().filter(|ix| **ix >= shown.len());
            let guest = last.map(|ix| self.tabs[*ix].0.id.clone());
            (shown, Guest(guest))
        });
        let count = self.tabs.len() - shown.len();
        let room = if count > 0 { room - wide_more } else { room };
        let mut at = bounds.origin;
        let mut put = |el: &mut AnyElement, width, window: &mut Window, cx: &mut App| {
            el.layout_as_root(size(AvailableSpace::Definite(width), high), window, cx);
            el.prepaint_at(at, window, cx);
            at.x += width;
        };
        for ix in &shown {
            let Wide { is, front } = wide.tabs[*ix];
            let (of, tab) = &mut self.tabs[*ix];
            let width = if of.on { is + front } else { is };
            put(tab, width.min(room.max(px(0.))), window, cx);
        }
        let more = self.more.take().filter(|_| count > 0).map(|more| {
            let hidden = self.tabs.iter().enumerate();
            let hidden = hidden.filter(|(ix, _)| !shown.contains(ix));
            let hidden: Vec<&Of> = hidden.map(|(_, (of, _))| of).collect();
            let mut more = more(Hidden {
                count,
                dot: hidden.iter().any(|of| of.dot),
                unsent: hidden.iter().any(|of| of.unsent),
                short,
            });
            put(&mut more, wide_more, window, cx);
            more
        });
        put(&mut self.plus, wide.plus, window, cx);
        (more, shown)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Measured,
        (more, shown): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        for ix in shown {
            self.tabs[*ix].1.paint(window, cx);
        }
        if let Some(more) = more {
            more.paint(window, cx);
        }
        self.plus.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    // Not the one of gpui-kit's glob import.
    use core::prelude::v1::test;

    use super::*;

    /// Tabs of 100, 20 more in front; the button takes 50.
    fn of(n: usize, front: usize, guest: Option<usize>, room: f32) -> Vec<usize> {
        let tab = Wide {
            is: px(100.),
            front: px(20.),
        };
        fit(&vec![tab; n], front, guest, px(room), px(50.))
    }

    #[test]
    fn as_many_as_fit() {
        assert_eq!(of(3, 0, None, 320.), [0, 1, 2], "all, without the button");
        assert_eq!(of(3, 0, None, 319.), [0, 1]);
        assert_eq!(of(3, 0, None, 269.), [0]);
        assert_eq!(of(3, 2, None, 10.), [2], "the one in front at least");
        assert!(of(0, 0, None, 10.).is_empty());
    }

    #[test]
    fn the_one_in_front_is_last_and_stays_there() {
        assert_eq!(of(9, 7, None, 400.), [0, 1, 7]);
        assert_eq!(of(9, 1, Some(7), 400.), [0, 1, 7]);
        assert_eq!(of(9, 5, Some(7), 400.), [0, 1, 5]);
        // The third is shown only without the guest.
        assert_eq!(of(9, 2, Some(7), 400.), [0, 1, 2]);
        assert_eq!(of(9, 1, Some(7), 900.), [0, 1, 2, 3, 4, 5, 6, 7]);
    }
}
