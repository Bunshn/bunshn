//! The chat's side panel: the widgets of the open thread (`widgets.rs`) beside its text.
//!
//! It is the tool `PanelTab::Side`, with a place among the tools like any other. While the chat's
//! empty margin has room it is drawn there instead, and its tab has nothing to show. It opens and
//! hides only as the user presses; until then a dot says that something in it wants a look.

use std::collections::HashSet;

use bunshn_client::widgets::{Held, State};
use bunshn_protocol::ThreadId;
use gpui_kit::component::{
    Selectable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::*;

use crate::keymap::{Cmd, with_hint};
use crate::place::Strip;
use crate::settings::PanelTab;
use crate::sidebar::icon;
use crate::theme::palette;
use crate::{BunshnApp, View, layout, sections};

#[derive(Default)]
pub(crate) struct Side {
    /// Where it is beside the chat's text. None: it is a tool, or hidden.
    pub margin: Option<layout::Beside>,
    /// The tools beside the chat were hidden when it opened there, and hide with it again.
    pub brought: bool,
    /// What wanted a look and has been on show.
    seen: HashSet<String>,
    dot: bool,
    /// The thread, and whether the panel was in sight, when that was worked out.
    at: (Option<ThreadId>, bool),
}

/// What in `w` wants a look: that an agent made it, and lines that warn. How full the context is
/// and what is used of the plan stand beside the message box already.
fn wants(w: &Held) -> Vec<String> {
    let mut all = Vec::new();
    if w.about.hidden || w.is_own("context") || w.is_own("usage") {
        return all;
    }
    if !w.about.maker.is_empty() {
        all.push(w.id.clone());
    }
    // The same tool server fails in each thread: that is one thing to look at.
    let of = match w.is_own("tools") {
        true => "tools",
        false => &w.id,
    };
    let warns = |s: State| matches!(s, State::Warning | State::Failed);
    let lines = w.view.lines.iter().filter(|l| warns(l.state));
    all.extend(lines.map(|l| format!("{of}\n{}\n{:?}", l.title, l.state)));
    if warns(w.view.state) {
        all.push(format!("{of}\n\n{:?}", w.view.state));
    }
    all
}

impl BunshnApp {
    /// The room for the panel beside the chat's text, and beside the tools that stand there without it.
    fn side_room(&self, win_w: f32) -> Option<layout::Beside> {
        let places = &self.settings.places;
        let out = places.place(PanelTab::Side).is_some_and(|s| !s.is_main());
        if out || places.side_stays || self.selected.is_none() {
            return None;
        }
        let others = places.tree(Strip::Dock).filter(|_| places.dock_open());
        let others = others.and_then(|t| t.keep(&|t| *t != PanelTab::Side && self.fills(*t)));
        let dock = others.as_ref().map(crate::dock_of);
        let sidebar_w = self.sidebar_width();
        let plan = layout::plan(win_w, sidebar_w, self.settings.sidebar_open, dock);
        if plan.narrow {
            return None;
        }
        let dock_w = dock.map_or(0., |d| plan.dock_w(d, self.settings.panel_width));
        let sidebar_w = if plan.sidebar { sidebar_w } else { 0. };
        layout::side_beside(win_w - sidebar_w - dock_w, self.settings.chat_width)
    }

    /// Before the window is drawn: where the panel is now. Tools that open can take its margin; it
    /// stands among them then.
    pub(crate) fn sync_side(&mut self, win_w: f32) {
        let open = self.settings.side_open;
        self.side.margin = self.side_room(win_w).filter(|_| open);
        let places = &self.settings.places;
        if open
            && self.side.margin.is_none()
            && places.place(PanelTab::Side).is_none()
            && places.dock_open()
            && self.seen_tree(Strip::Dock).is_some()
        {
            // Never in a window: one that nobody asked for would come up.
            self.settings.places.join_side();
        }
        let at = (self.selected.clone(), self.in_sight(PanelTab::Side));
        if self.side.at != at {
            self.side.at = at;
            self.side_look();
        }
    }

    /// What wants a look is seen while the panel is in sight, else the dot says so. Gives whether
    /// the dot changed.
    pub(crate) fn side_look(&mut self) -> bool {
        let thread = self.selected_thread();
        let all = thread.and_then(|t| self.widgets_of(t)).map(|(_, all)| all);
        let all = all.unwrap_or_default().into_iter().flat_map(wants);
        let all: Vec<String> = all.collect();
        let was = self.side.dot;
        if self.in_sight(PanelTab::Side) {
            self.side.seen.extend(all);
            self.side.dot = false;
        } else {
            self.side.dot = all.iter().any(|w| !self.side.seen.contains(w));
        }
        self.side.dot != was
    }

    /// The user wants to see the panel. The keyboard stays where it is.
    pub(crate) fn show_side(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.side_open = true;
        self.view = View::Chat;
        self.side.margin = self.side_room(self.boards.win_w);
        if self.side.margin.is_some() {
            self.turn_to_chat();
        } else {
            let hidden = !self.side_seen(Strip::Dock);
            self.settings.places.open_side();
            self.side.brought = hidden;
            self.turn_to(PanelTab::Side);
        }
        self.load_tool(PanelTab::Side, window, cx);
        self.side_look();
        self.save_settings();
        cx.notify();
    }

    /// Hidden, it keeps its place among the tools; only its window goes.
    pub(crate) fn hide_side(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let side = PanelTab::Side;
        if self.side.margin.is_none() {
            self.pick_next(side, window, cx);
        }
        let out = self.settings.places.place(side);
        if out.is_some_and(|s| !s.is_main()) {
            self.settings.places.close(side);
        }
        self.settings.side_open = false;
        self.side.margin = None;
        if std::mem::take(&mut self.side.brought) || self.seen_tree(Strip::Dock).is_none() {
            self.settings.places.show_dock(false);
            self.settings.panel_max = false;
            self.boards.turned = false;
        }
        self.save_settings();
        cx.notify();
    }

    pub(crate) fn toggle_side(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_none() {
            return;
        }
        match self.in_sight(PanelTab::Side) {
            true => self.hide_side(window, cx),
            false => self.set_panel_tab(PanelTab::Side, window, cx),
        }
    }

    /// In the chat's header.
    pub(crate) fn render_side_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let open = self.in_sight(PanelTab::Side);
        let says = match open {
            true => "Hide this chat's panel",
            false => "Show this chat's panel",
        };
        let button = Button::new("toggle-side")
            .icon(icon(PanelTab::Side.glyph()))
            .ghost()
            .selected(open)
            .tooltip(with_hint(says, Cmd::ToggleSide, cx))
            .on_click(cx.listener(|app, _, window, cx| app.toggle_side(window, cx)));
        let dot = self.side.dot.then(|| {
            crate::panel::dot(&palette(cx))
                .debug_selector(|| "side-dot".into())
                .absolute()
                .top(px(3.))
                .right(px(3.))
        });
        div()
            .debug_selector(|| "toggle-side".into())
            .relative()
            .flex_none()
            .child(button)
            .children(dot)
            .into_any_element()
    }

    /// The panel in the chat's margin: a view of its own, so its news draws nothing else.
    pub(crate) fn render_side(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let width = self.side.margin?.panel;
        let pane = self.pane(PanelTab::Side, cx);
        let ring = self.ring_on(Some(sections::Section::Tool(PanelTab::Side)));
        let fill = StyleRefinement::default().absolute().size_full();
        Some(
            div()
                .debug_selector(|| "side-margin".into())
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .w(px(width))
                .child(AnyView::from(pane).cached(fill))
                .children(ring.then(|| sections::ring(&palette(cx))))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::ThreadId;
    use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};

    use crate::BunshnApp;
    use crate::drawn::{main_window, project, working};
    use crate::keymap::Cmd;
    use crate::place::{Opens, Places, Spot, Strip};
    use crate::settings::PanelTab::{Files, Side};

    fn rig(cx: &mut TestAppContext, places: Places) -> (Entity<BunshnApp>, &mut VisualTestContext) {
        let (app, cx) = main_window(cx);
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, project("p", "t1"));
            app.threads = vec![working(1)].into();
            app.settings.places = places;
            app.select(ThreadId("t1".into()), window, cx);
        });
        (app, cx)
    }

    fn wide(cx: &mut VisualTestContext, w: f32) {
        cx.simulate_resize(size(px(w), px(900.)));
        // The width of the sidebar is known after the first frame.
        for _ in 0..2 {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        }
    }

    fn click(cx: &mut VisualTestContext, name: &'static str) {
        let at = cx.debug_bounds(name).expect(name).center();
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
    }

    /// In the margin, and among the tools.
    fn at(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) -> (bool, bool) {
        let margin = cx.debug_bounds("side-margin").is_some();
        let tool = app.read_with(cx, |app, _| {
            app.side_seen(Strip::Dock) && app.front_tools(Strip::Dock).contains(&Side)
        });
        (margin, tool)
    }

    #[gpui_kit::test]
    fn it_is_in_the_margin_where_there_is_room_and_else_a_tool(cx: &mut TestAppContext) {
        let (app, cx) = rig(cx, Places::default());
        wide(cx, 1700.);
        assert_eq!(at(&app, cx), (false, false), "hidden at first");
        let text = cx.debug_bounds("thread-title");
        click(cx, "toggle-side");
        assert_eq!(at(&app, cx), (true, false));
        assert_eq!(cx.debug_bounds("thread-title"), text);
        // Less room: with no tools on show it waits, and opens nothing by itself.
        wide(cx, 1200.);
        assert_eq!(at(&app, cx), (false, false));
        click(cx, "toggle-side");
        wide(cx, 1200.);
        assert_eq!(at(&app, cx), (false, true));
        // It goes back and forth with the room.
        wide(cx, 1700.);
        assert_eq!(at(&app, cx), (true, false));
        wide(cx, 1200.);
        assert_eq!(at(&app, cx), (false, true));
        click(cx, "toggle-side");
        wide(cx, 1200.);
        assert_eq!(at(&app, cx), (false, false));
        app.read_with(cx, |app, _| assert!(!app.side_seen(Strip::Dock)));
    }

    #[gpui_kit::test]
    fn a_widened_sidebar_does_not_send_it_to_and_fro(cx: &mut TestAppContext) {
        let (app, cx) = rig(cx, Places::default());
        wide(cx, 1350.);
        let from = gpui_kit::point(px(crate::theme::layout::SIDEBAR), px(450.));
        let to = gpui_kit::point(px(400.), px(450.));
        let none = Modifiers::default();
        cx.simulate_mouse_down(from, gpui_kit::MouseButton::Left, none);
        cx.simulate_mouse_move(to, gpui_kit::MouseButton::Left, none);
        wide(cx, 1350.);
        cx.simulate_mouse_move(to, gpui_kit::MouseButton::Left, none);
        cx.simulate_mouse_up(to, gpui_kit::MouseButton::Left, none);
        wide(cx, 1350.);
        app.read_with(cx, |app, _| assert!(app.sidebar_width() > 380.));
        click(cx, "toggle-side");
        for _ in 0..4 {
            wide(cx, 1350.);
            assert_eq!(at(&app, cx), (false, true));
        }
    }

    #[gpui_kit::test]
    fn tools_that_open_take_its_margin_and_give_it_back(cx: &mut TestAppContext) {
        let (app, cx) = rig(cx, Places::default());
        wide(cx, 1700.);
        click(cx, "toggle-side");
        app.update_in(cx, |app, window, cx| app.pick_tab(Files, window, cx));
        wide(cx, 1700.);
        assert_eq!(at(&app, cx), (false, true));
        app.update_in(cx, |app, window, cx| {
            assert!(app.in_sight(Files) && app.in_sight(Side));
            // Moved by the user, it stays there when it is hidden and opened again.
            app.send_tool(Side, Spot::With(Files), window, cx);
            app.toggle_side(window, cx);
            assert!(app.in_sight(Files) && !app.in_sight(Side));
            app.toggle_side(window, cx);
            assert!(!app.in_sight(Files) && app.in_sight(Side));
            assert_eq!(app.settings.places.tree(Strip::Dock).unwrap().columns(), 1);
            // The last other tool closes: the chat has its margin again.
            app.close_panel_tab(Files, window, cx);
        });
        wide(cx, 1700.);
        assert_eq!(at(&app, cx), (true, false));
        // With the keyboard too: F6 goes to it, and its own key closes it.
        app.update_in(cx, |app, window, cx| {
            app.input.update(cx, |i, cx| i.focus(window, cx));
            app.step_section(true, window, cx);
            assert_eq!(app.keyboard_tool(window, cx), Some(Side));
            app.run(Cmd::ClosePanel, window, cx);
            assert!(!app.settings.side_open);
        });
    }

    #[gpui_kit::test]
    fn as_before_keeps_it_among_the_tools_until_its_tab_is_closed(cx: &mut TestAppContext) {
        let (app, cx) = rig(cx, Places::default());
        app.update(cx, |app, _| app.settings.say_moved = true);
        wide(cx, 1700.);
        click(cx, "toggle-side");
        wide(cx, 1700.);
        // The line stays in the chat's column, and the panel beside it.
        let side = cx.debug_bounds("side-margin").unwrap();
        let line = cx.debug_bounds("notice-line").unwrap();
        assert!(line.right() <= side.left(), "{line:?} {side:?}");
        // With less margin than the panel needs, the column moves left out of its way.
        wide(cx, 1350.);
        let beside = cx.debug_bounds("side-margin").unwrap();
        let moved = cx.debug_bounds("notice-line").unwrap();
        assert!(moved.right() <= beside.left(), "{moved:?} {beside:?}");
        wide(cx, 1700.);
        click(cx, "as-before");
        wide(cx, 1700.);
        assert_eq!(at(&app, cx), (false, true));
        click(cx, "undo-as-before");
        wide(cx, 1700.);
        assert_eq!(at(&app, cx), (true, false));
        app.read_with(cx, |app, _| assert!(!app.settings.places.dock_open()));
        // Hidden and shown with its button it stays there; closed, the margin is its place again.
        app.update_in(cx, |app, window, cx| app.as_before(window, cx));
        click(cx, "toggle-side");
        wide(cx, 1700.);
        assert_eq!(at(&app, cx), (false, false));
        click(cx, "toggle-side");
        wide(cx, 1700.);
        assert_eq!(at(&app, cx), (false, true));
        app.update_in(cx, |app, window, cx| app.close_panel_tab(Side, window, cx));
        wide(cx, 1700.);
        click(cx, "toggle-side");
        wide(cx, 1700.);
        assert_eq!(at(&app, cx), (true, false));
    }

    #[gpui_kit::test]
    fn no_window_opens_for_it_by_itself(cx: &mut TestAppContext) {
        for opens in [Opens::Windows, Opens::Tabs] {
            let (app, cx) = rig(cx, Places::default());
            wide(cx, 1700.);
            app.update_in(cx, |app, window, cx| {
                app.settings.places.set_opens(opens);
                app.toggle_side(window, cx);
                assert!(app.side.margin.is_some());
                app.settings.places.arrange(Files, Spot::Beside).unwrap();
                app.settings.places.show_dock(true);
            });
            wide(cx, 1700.);
            assert_eq!(at(&app, cx), (false, true));
            app.read_with(cx, |app, _| assert_eq!(app.settings.places.windows(), []));
        }
    }

    #[gpui_kit::test]
    fn its_window_closes_with_it(cx: &mut TestAppContext) {
        let (app, cx) = rig(cx, Places::default());
        wide(cx, 1700.);
        app.update_in(cx, |app, window, cx| {
            app.send_tool(Side, Spot::Window, window, cx);
            assert!(app.in_sight(Side) && app.side.margin.is_none());
            app.toggle_side(window, cx);
            assert_eq!(app.settings.places.windows(), []);
            app.toggle_side(window, cx);
            assert!(app.side.margin.is_some(), "the next time in the margin");
        });
    }
}
