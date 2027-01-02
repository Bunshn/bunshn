//! The row of tabs above a group of panels, one look for all of them: the tools (`board.rs`,
//! `toolwin.rs`) and the sub-threads in their tool (`panes.rs`).

use gpui_kit::component::{
    Selectable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    dock::DropIndicator,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::panel::{dot, tip};
use crate::sidebar::icon;
use crate::tab_row::Of;
use crate::theme::{Palette, glyph, text};

/// A row that is not at the top of the window, where it is as high as the chat's header.
pub(crate) const ROW: f32 = 36.;
/// The longest name on a tab, and the gaps in one.
pub(crate) const NAME: f32 = 180.;
pub(crate) const GAP: f32 = 6.;

pub(crate) struct Tab {
    /// Its own among the tabs of a row.
    pub id: SharedString,
    pub name: SharedString,
    /// Before the name: a tool's icon, a thread's state.
    pub mark: Option<AnyElement>,
    /// Without, the name is in the tooltip.
    pub named: bool,
    /// In front.
    pub on: bool,
    /// Something in it wants a look.
    pub dot: bool,
    /// It holds a message that is not sent.
    pub unsent: bool,
    pub compact: bool,
}

impl Tab {
    /// For `tab_row`. `front_named`: of this row only the one in front has its name.
    pub(crate) fn of(&self, front_named: bool) -> Of {
        Of {
            id: self.id.clone(),
            name: front_named.then(|| self.name.clone()),
            on: self.on,
            dot: self.dot,
            unsent: self.unsent,
        }
    }
}

/// Own tabs rather than gpui-kit's `TabBar`: its underline tabs pad their labels down to the line,
/// so they sat below the header's centre. These fill the row's height, centre their labels on it
/// and draw the underline on its border.
pub(crate) fn tab(
    tab: Tab,
    pick: impl Fn(&mut BunshnApp, &mut Window, &mut Context<BunshnApp>) + 'static,
    close: impl Fn(&mut BunshnApp, &mut Window, &mut Context<BunshnApp>) + Clone + 'static,
    pal: &Palette,
    cx: &mut Context<BunshnApp>,
) -> Stateful<Div> {
    let Tab { id, name, on, .. } = tab;
    let (seen, x, news, left) = (id.clone(), id.clone(), id.clone(), id.clone());
    let middle = close.clone();
    let close = div()
        .id(SharedString::from(format!("close-tab-{id}")))
        .debug_selector(move || format!("close-tab-{x}"))
        .flex()
        .flex_none()
        .items_center()
        .rounded(px(4.))
        .text_color(pal.muted_fg)
        .hover(|s| s.bg(pal.border).text_color(pal.foreground))
        .tooltip(tip(format!("Close {name}")))
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .on_click(cx.listener(move |app, _, window, cx| {
            cx.stop_propagation();
            close(app, window, cx)
        }))
        .child(icon("x").with_size(Size::Size(px(glyph::SM))));
    div()
        .id(SharedString::from(format!("panel-tab-{id}")))
        .debug_selector(move || format!("tab-{seen}"))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(GAP))
        .h_full()
        .px(px(if tab.compact { 10. } else { 8. }))
        .border_b_2()
        .border_color(if on { pal.primary } else { transparent_black() })
        .text_size(px(text::MD))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if on { pal.foreground } else { pal.muted_fg })
        .cursor_pointer()
        .hover(|s| s.text_color(pal.foreground))
        .children(tab.mark)
        .map(|d| match tab.named {
            true => d.child(
                div()
                    .id(SharedString::from(format!("tab-name-{id}")))
                    .max_w(px(NAME))
                    .min_w_0()
                    .truncate()
                    .child(name),
            ),
            false => d.tooltip(tip(name.to_string())),
        })
        .when(tab.unsent, |d| {
            d.child(pencil(pal).debug_selector(move || format!("unsent-{left}")))
        })
        .when(tab.dot, |d| {
            d.child(dot(pal).debug_selector(move || format!("dot-{news}")))
        })
        // Only the selected tab carries a close button; middle-click closes any tab.
        .when(on, |d| d.child(close))
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(move |app, _, window, cx| {
                // The group around it does not take the keyboard for that.
                window.prevent_default();
                middle(app, window, cx)
            }),
        )
        .on_click(cx.listener(move |app, _, window, cx| pick(app, window, cx)))
}

/// There is a message that is not sent.
pub(crate) fn pencil(pal: &Palette) -> Div {
    let mark = icon("pencil").with_size(Size::Size(px(glyph::SM)));
    div().flex_none().text_color(pal.muted_fg).child(mark)
}

/// The row: the tabs, "+", then what is for the one in front at the right.
pub(crate) fn row(id: &'static str, pal: &Palette) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex()
        .flex_none()
        .items_center()
        .h(px(ROW))
        .pl_2()
        .pr_2()
        .border_b_1()
        .border_color(pal.border)
}

/// What stands at the right of a row.
pub(crate) fn right() -> Div {
    div().flex().flex_none().items_center().gap_1().h_full()
}

pub(crate) fn plus(id: &'static str, tip: &'static str) -> Button {
    Button::new(id)
        .debug_selector(move || id.into())
        .icon(icon("plus"))
        .ghost()
        .tooltip(tip)
}

/// Fills the room with a panel, and gives it back.
pub(crate) fn enlarge(id: &'static str, large: bool) -> Button {
    let (glyph, tip) = match large {
        true => ("minimize-2", "Restore panel"),
        false => ("maximize-2", "Maximise panel"),
    };
    Button::new(id)
        .debug_selector(move || id.into())
        .icon(icon(glyph))
        .ghost()
        .selected(large)
        .tooltip(tip)
}

/// Over a row or a tab that takes what is dragged.
pub(crate) fn taking(pal: &Palette) -> Hsla {
    pal.primary.opacity(0.15)
}

/// Where a tab that is dragged would go.
pub(crate) fn drop_place(indicator: DropIndicator, pal: &Palette) -> AnyElement {
    let to = indicator.to();
    div()
        .absolute()
        .left(to.origin().x)
        .top(to.origin().y)
        .w(to.size().width)
        .h(to.size().height)
        .bg(taking(pal))
        .border_2()
        .border_color(pal.primary)
        .into_any_element()
}

/// [`Tab::mark`], drawn anew for each frame.
type Mark = dyn Fn(&App) -> Option<AnyElement>;

/// What follows the pointer while a tab is dragged.
pub(crate) struct Ghost {
    pub name: SharedString,
    pub mark: Box<Mark>,
}

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = crate::theme::palette(cx);
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(28.))
            .px_2()
            .rounded(px(6.))
            .border_1()
            .border_color(pal.border)
            .bg(pal.card)
            .text_color(pal.foreground)
            .text_size(px(text::MD))
            .children((self.mark)(cx))
            .child(div().max_w(px(NAME)).truncate().child(self.name.clone()))
    }
}
