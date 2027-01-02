//! The list of all tabs of a row, for those that do not fit in it: behind "3 more", with a check
//! at the one in front. It belongs to the app and not to the row, as the docks make their rows
//! anew when a tab comes or goes, and the list stays open then.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::{
    Selectable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    menu::{PopupMenu, PopupMenuItem},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::panel::dot;
use crate::panes::Key;
use crate::place::Strip;
use crate::settings::PanelTab;
use crate::sidebar::icon;
use crate::tab_row::Hidden;
use crate::tabs::pencil;
use crate::theme::{glyph, palette, text};

#[derive(Clone, PartialEq, Debug)]
pub(crate) enum TabOf {
    Tool(PanelTab),
    Pane(Key),
}

/// What a tab says in the list.
struct Told {
    id: SharedString,
    name: SharedString,
    mark: Option<AnyElement>,
    dot: bool,
    /// It holds a message that is not sent.
    unsent: bool,
    time: String,
}

/// The tabs of a row, and which is in front.
pub(crate) type Row = (Vec<TabOf>, usize);

#[derive(Default)]
pub(crate) struct TabList {
    open: Option<Open>,
    /// The button was pressed while its list was open: that closes it and does not open it again.
    pressed: bool,
}

struct Open {
    window: AnyWindowHandle,
    /// Where the row is: a tab that moves elsewhere does not take the list along.
    strip: Option<Strip>,
    at: Point<Pixels>,
    view: Entity<PopupMenu>,
    row: Row,
    /// What had the keyboard, and whether that is in the tab in front.
    before: FocusHandle,
    inside: bool,
    _closed: Subscription,
}

impl BunshnApp {
    /// The button for the tabs that are not shown. `of` is one of the row.
    pub(crate) fn more_tabs(
        &self,
        of: TabOf,
        cx: &mut Context<Self>,
    ) -> impl Fn(Hidden) -> AnyElement + 'static {
        let (app, pal) = (cx.entity(), palette(cx));
        let list = self.tab_list.open.as_ref();
        let opened = list.is_some_and(|l| l.row.0.contains(&of));
        move |Hidden {
                  count,
                  dot: news,
                  unsent,
                  short,
              }| {
            let label = match short {
                true => count.to_string(),
                false => format!("{count} more"),
            };
            let corner = Rc::new(Cell::new(Point::default()));
            let (seen, of, again) = (corner.clone(), of.clone(), of.clone());
            let (press, open) = (app.clone(), app.clone());
            let button = Button::new("more-tabs")
                .debug_selector(move || format!("{count}-more"))
                .label(label)
                .when(short, |b| b.tooltip("More tabs"))
                .dropdown_caret(true)
                .ghost()
                .selected(opened)
                .on_click(move |_, window, cx| {
                    let at = corner.get() + point(px(0.), px(4.));
                    open.update(cx, |app, cx| app.open_tab_list(&of, at, window, cx))
                });
            let place = canvas(move |b, _, _| seen.set(b.bottom_left()), |_, _, _, _| {});
            div()
                .debug_selector(|| "more-tabs".into())
                .relative()
                .flex()
                .items_center()
                .h_full()
                .when(unsent, |d| {
                    d.child(pencil(&pal).debug_selector(|| "unsent-more".into()))
                })
                .capture_any_mouse_down(move |_, _, cx| {
                    press.update(cx, |app, _| {
                        let open = app.tab_list.open.as_ref();
                        let its = open.is_some_and(|o| o.row.0.contains(&again));
                        app.tab_list.pressed = its;
                    })
                })
                // The tool that the row is in does not take the keyboard for that.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .relative()
                        .child(place.absolute().size_full())
                        .child(button)
                        .when(news, |d| {
                            let dot = dot(&pal).debug_selector(|| "dot-more".into());
                            d.child(dot.absolute().top(px(3.)).right(px(3.)))
                        }),
                )
                .into_any_element()
        }
    }

    /// The row that has the tab `of` now.
    pub(crate) fn row_of(&self, of: &TabOf) -> Option<Row> {
        match of {
            TabOf::Tool(tool) => {
                let strip = self.settings.places.place(*tool)?;
                if !self.side_seen(strip) {
                    return None;
                }
                let (tools, front) = match self.seen_tree(strip) {
                    Some(tree) => {
                        let (group, front) = tree.group(tool)?;
                        (group.to_vec(), front)
                    }
                    None => {
                        let all = self.settings.places.tabs(strip);
                        let front = self.settings.places.front(strip);
                        let front = all.iter().position(|t| *t == front)?;
                        (all, front)
                    }
                };
                Some((tools.into_iter().map(TabOf::Tool).collect(), front))
            }
            TabOf::Pane(key) => {
                let (keys, front) = self.row_of_pane(key)?;
                if !self.in_sight(PanelTab::Thread) {
                    return None;
                }
                Some((keys.into_iter().map(TabOf::Pane).collect(), front))
            }
        }
    }

    fn told(&self, of: &TabOf, cx: &App) -> Told {
        match of {
            TabOf::Tool(tool) => {
                let size = Size::Size(px(glyph::MD));
                Told {
                    id: tool.label().into(),
                    name: tool.label().into(),
                    mark: Some(icon(tool.glyph()).with_size(size).into_any_element()),
                    dot: self.has_dot(*tool),
                    unsent: false,
                    time: String::new(),
                }
            }
            TabOf::Pane(key) => {
                let (mark, name) = self.pane_heading(key, cx);
                let thread = match key {
                    Key::Thread(id) => self.threads.iter().find(|t| t.id == *id),
                    Key::Agent(_) => None,
                };
                let now = crate::timeline::now_ms();
                Told {
                    id: key.name(),
                    name,
                    mark,
                    dot: self.pane_dot(key),
                    unsent: thread.is_some_and(|t| self.has_unsent(&t.id, cx)),
                    time: thread.map_or(String::new(), |t| self.thread_worker(t).time(now)),
                }
            }
        }
    }

    /// The user picks `of` in the list. The keyboard stays where it was; from the tab that is
    /// covered now it goes to the one that covers it.
    fn pick_listed(&mut self, of: &TabOf, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.tab_list.open.as_ref();
        let front = open.and_then(|o| Some((o.inside, o.row.0.get(o.row.1)? == of)));
        let follows = front == Some((true, false));
        let before = open.map(|o| o.before.clone());
        match of {
            TabOf::Tool(tool) => self.pick_tab(*tool, window, cx),
            TabOf::Pane(key) => self.pick_pane(key, window, cx),
        }
        match of {
            // Some tools take the keyboard when they are picked.
            _ if !follows => before.iter().for_each(|b| window.focus(b, cx)),
            TabOf::Tool(PanelTab::Terminal) => window.focus(&self.term_focus, cx),
            TabOf::Tool(tool) => window.focus(self.boards.focus(*tool), cx),
            TabOf::Pane(key) => self.focus_pane(key, window, cx),
        }
    }

    /// The window `of` closes, and its list with it.
    pub(crate) fn close_tab_list_in(&mut self, of: AnyWindowHandle) {
        self.tab_list.open.take_if(|o| o.window == of);
    }

    fn open_tab_list(
        &mut self,
        of: &TabOf,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if std::mem::take(&mut self.tab_list.pressed) && !window.last_input_was_keyboard() {
            return;
        }
        let Some(row) = self.row_of(of) else {
            return;
        };
        let before = window.focused(cx).unwrap_or_else(|| self.focus.clone());
        let inside = match row.0.get(row.1) {
            Some(TabOf::Tool(t)) => self.keyboard_tool(window, cx) == Some(*t),
            Some(TabOf::Pane(k)) => self.keyboard_pane(window, cx).as_ref() == Some(k),
            None => false,
        };
        let here = window.window_handle();
        // One in another window closes, and the keyboard there goes back too.
        if let Some(old) = self.tab_list.open.take_if(|o| o.window != here) {
            cx.defer(move |cx| {
                let _ = (old.window).update(cx, |_, window, cx| window.focus(&old.before, cx));
            });
        }
        let (app, its, back) = (cx.entity(), row.clone(), before.clone());
        let room = window.viewport_size();
        let view = PopupMenu::build(window, cx, move |menu, _, _| {
            listed(menu.action_context(back), &app, &its, room)
        });
        view.focus_handle(cx).focus(window, cx);
        let closed = cx.subscribe(&view, |app, view, _: &DismissEvent, cx| {
            app.tab_list.open.take_if(|o| o.view == view);
            cx.notify();
        });
        self.tab_list.open = Some(Open {
            window: here,
            strip: self.strip_of_tab(of),
            at,
            view,
            row,
            before,
            inside,
            _closed: closed,
        });
        cx.notify();
    }

    /// The list, if it is open in this window, with the tabs that the row has by now.
    pub(crate) fn render_tab_list(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let here = window.window_handle();
        let open = self.tab_list.open.as_ref().filter(|o| o.window == here)?;
        let stays = |t: &&TabOf| self.strip_of_tab(t) == open.strip;
        let mut stay = open.row.0.iter().filter(stays);
        let Some(row) = stay.find_map(|t| self.row_of(t)) else {
            // None is left.
            let open = self.tab_list.open.take()?;
            if open.view.focus_handle(cx).contains_focused(window, cx) {
                window.focus(&open.before, cx);
            }
            return None;
        };
        let open = self.tab_list.open.as_mut()?;
        if open.row != row {
            let (app, its, room) = (cx.entity(), row.clone(), window.viewport_size());
            open.view.update(cx, |menu, cx| {
                menu.rebuild(window, cx, |menu, _, _| listed(menu, &app, &its, room))
            });
            open.row = row;
        }
        let at = anchored()
            .position(open.at)
            .snap_to_window_with_margin(px(MARGIN))
            .child(open.view.clone());
        Some(deferred(at).with_priority(1).into_any_element())
    }

    fn strip_of_tab(&self, of: &TabOf) -> Option<Strip> {
        let tool = match of {
            TabOf::Tool(tool) => *tool,
            TabOf::Pane(_) => PanelTab::Thread,
        };
        self.settings.places.place(tool)
    }
}

/// Around the list, to the window's edge.
const MARGIN: f32 = 8.;

fn listed(
    menu: PopupMenu,
    app: &Entity<BunshnApp>,
    (tabs, front): &Row,
    room: gpui_kit::Size<Pixels>,
) -> PopupMenu {
    let most = |wish: f32, room: Pixels| px(wish).min(room - px(4. * MARGIN));
    let wide = most(520., room.width);
    let menu = menu.min_w(px(220.)).max_w(wide);
    let mut menu = menu.max_h(most(480., room.height)).scrollable(true);
    for (ix, of) in tabs.iter().enumerate() {
        let (its, tab) = (app.clone(), of.clone());
        // Beside the name: the check, the mark, the dot and the time.
        let name = wide - px(140.);
        let item = PopupMenuItem::element(move |_, cx| row(its.read(cx).told(&tab, cx), name, cx));
        let (app, of) = (app.clone(), of.clone());
        menu = menu.item(item.checked(ix == *front).on_click(move |_, window, cx| {
            app.update(cx, |app, cx| app.pick_listed(&of, window, cx));
        }));
    }
    menu
}

fn row(told: Told, name: Pixels, cx: &App) -> Div {
    let pal = palette(cx);
    let (id, news) = (told.id.clone(), told.id);
    div()
        .debug_selector(move || format!("pick-{id}"))
        .flex()
        .flex_1()
        .items_center()
        .gap(px(8.))
        .children(told.mark)
        .child(div().max_w(name).truncate().child(told.name))
        .when(told.unsent, |d| {
            let pencil = icon("pencil").with_size(Size::Size(px(glyph::SM)));
            d.child(pencil.text_color(pal.muted_fg))
        })
        .when(told.dot, |d| {
            d.child(dot(&pal).debug_selector(move || format!("pick-dot-{news}")))
        })
        .child(div().flex_1())
        .child(
            div()
                .flex_none()
                .text_size(px(text::SM))
                .text_color(pal.muted_fg)
                .child(told.time),
        )
}
