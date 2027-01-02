//! The right panel: one dock of tool tabs (`settings::PanelTab`), each its own component with
//! its own toolbar. The user sizes the dock; maximise fills the window up to
//! the sidebar.

use bunshn_protocol::{ShownPlace, Thread, ThreadId};
use gpui_kit::component::{
    Disableable as _, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenuItem},
    tooltip::Tooltip,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::keymap::{Cmd, hint, with_hint};
use crate::place::{Opens, Spot, Strip};
use crate::settings::PanelTab;
use crate::sidebar::icon;
use crate::theme::{Palette, palette};
use crate::{BunshnApp, View};

/// A tab's toolbar row (actions for that tool), under the tab strip.
pub(crate) fn toolbar(pal: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .flex_wrap()
        .flex_none()
        .min_h(px(40.))
        .px_3()
        .py_1()
        .border_b_1()
        .border_color(pal.border)
}

pub(crate) fn section(pal: &Palette, label: &str, body: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(crate::theme::text::XS))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.muted_fg)
                .child(label.to_owned()),
        )
        .child(body)
}

/// A tooltip with `text`, for `.tooltip(..)` on any element with an id.
pub(crate) fn tip(text: String) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |window, cx| Tooltip::new(text.clone()).build(window, cx)
}

/// The row of tabs inside a tool, one per open file or page (`page_tab`). It scrolls sideways.
pub(crate) fn page_tabs(id: &'static str, scroll: &ScrollHandle) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_1()
        .min_w_0()
        .gap(px(2.))
        .overflow_x_scroll()
        .track_scroll(scroll)
}

/// A tab inside a tool. As in the panel's own strip, only the shown one carries a close button,
/// and a middle-click closes any; one that does not close has neither.
pub(crate) fn page_tab(
    id: SharedString,
    label: impl IntoElement,
    on: bool,
    pal: &Palette,
    close: Option<impl Fn(&mut BunshnApp, &mut Window, &mut Context<BunshnApp>) + Clone + 'static>,
    cx: &mut Context<BunshnApp>,
) -> Stateful<Div> {
    let middle = close.clone();
    let button = close.filter(|_| on).map(|close| {
        div()
            .id("close")
            .flex()
            .flex_none()
            .items_center()
            .rounded(px(4.))
            .hover(|s| s.bg(pal.border))
            .tooltip(tip("Close".into()))
            .on_click(cx.listener(move |app, _, window, cx| {
                cx.stop_propagation();
                close(app, window, cx)
            }))
            .child(
                icon("x").with_size(gpui_kit::component::Size::Size(px(crate::theme::glyph::SM))),
            )
    });
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(26.))
        .px_2()
        .rounded(px(6.))
        .text_size(px(crate::theme::text::SM))
        .text_color(if on { pal.foreground } else { pal.muted_fg })
        .when(on, |d| d.bg(pal.accent))
        .cursor_pointer()
        .hover(|s| s.text_color(pal.foreground))
        .child(div().min_w_0().max_w(px(200.)).truncate().child(label))
        .children(button)
        .when_some(middle, |d, close| {
            d.on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |app, _, window, cx| close(app, window, cx)),
            )
        })
}

/// What agents want to show in the tools. Nothing opens by itself for it.
#[derive(Default)]
pub(crate) struct Offers {
    /// Tabs with something that is not on show: a dot stands for it, and leads to the place
    /// that a thread shows.
    pub dots: Vec<(PanelTab, Option<(ThreadId, ShownPlace)>)>,
    /// What a turn changed, to point out once it has ended.
    pub at_end: Option<ShownPlace>,
    /// The command that an agent shows, while its terminal is not in front.
    pub run: Option<u64>,
}

/// Something new is behind this.
pub(crate) fn dot(pal: &Palette) -> Div {
    div()
        .flex_none()
        .size(px(6.))
        .rounded_full()
        .bg(pal.primary)
}

impl PanelTab {
    /// Those of the "+" menu.
    pub(crate) const ALL: [PanelTab; 6] = [
        PanelTab::Diff,
        PanelTab::Files,
        PanelTab::Terminal,
        PanelTab::Thread,
        PanelTab::Scratch,
        PanelTab::Preview,
    ];

    pub(crate) const EVERY: [PanelTab; 10] = [
        PanelTab::Side,
        PanelTab::Scratch,
        PanelTab::Diff,
        PanelTab::Files,
        PanelTab::Preview,
        PanelTab::Thread,
        PanelTab::Terminal,
        PanelTab::Automations,
        PanelTab::Handoff,
        PanelTab::Log,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            PanelTab::Side => "This chat",
            PanelTab::Activity => "Activity",
            PanelTab::Diff => "Changes",
            PanelTab::Files => "Files",
            PanelTab::Automations => "Automations",
            PanelTab::Preview => "Preview",
            PanelTab::Code => "Code",
            PanelTab::Thread => "Sub-threads",
            PanelTab::Scratch => "Scratchpad",
            PanelTab::Handoff => "Handoff",
            PanelTab::Log => "Log",
            PanelTab::Terminal => "Terminal",
        }
    }

    pub(crate) fn glyph(self) -> &'static str {
        match self {
            PanelTab::Side => "message-square",
            PanelTab::Activity => "activity",
            PanelTab::Diff => "diff",
            PanelTab::Files => "folder-tree",
            PanelTab::Automations => "zap",
            PanelTab::Preview => "globe",
            PanelTab::Code => "braces",
            PanelTab::Thread => "list-tree",
            PanelTab::Scratch => "notebook-pen",
            PanelTab::Handoff => "arrow-right-left",
            PanelTab::Log => "scroll-text",
            PanelTab::Terminal => "terminal",
        }
    }
}

/// A line of the "+" menu: `new` puts a dot on it, `out` says that the tool is in a window.
fn menu_item(label: String, new: bool, out: bool) -> PopupMenuItem {
    let name = label.clone();
    PopupMenuItem::element(move |_, cx| {
        let pal = palette(cx);
        let size = gpui_kit::component::Size::Size(px(crate::theme::glyph::MD));
        let mark = icon("picture-in-picture-2").with_size(size);
        div()
            .flex()
            .flex_1()
            .items_center()
            .gap(px(8.))
            .child(label.clone())
            .when(new, |d| d.child(dot(&pal)))
            .child(div().flex_1())
            .when(out, |d| d.child(mark.text_color(pal.primary)))
    })
    .accessibility_label(name)
}

impl BunshnApp {
    /// The panel is showing the Diff tab.
    pub(crate) fn diff_open(&self) -> bool {
        self.settings.places.on_show(PanelTab::Diff)
    }

    /// The user sees `tab`: it is in front of a group that is on screen.
    pub(crate) fn in_sight(&self, tab: PanelTab) -> bool {
        if tab == PanelTab::Side && self.side.margin.is_some() {
            // It goes with the chat.
            let covers = self.settings.panel_max || self.boards.narrow;
            return self.view == View::Chat && !(covers && self.side_seen(Strip::Dock));
        }
        match self.settings.places.place(tab) {
            Some(s) if s.is_main() => self.side_seen(s) && self.front_tools(s).contains(&tab),
            Some(_) => self.settings.places.on_show(tab),
            None => false,
        }
    }

    /// Show or hide the tools beside the chat (in the chat header while they are hidden, beside
    /// maximise while they are shown). In a narrow window it switches between the two.
    pub(crate) fn render_panel_toggle(&self, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let places = &self.settings.places;
        let open = self.side_seen(Strip::Dock);
        let docked = |t: &PanelTab| places.place(*t) == Some(Strip::Dock);
        let news = !open && self.offers.dots.iter().any(|(t, _)| docked(t));
        if self.boards.narrow {
            let thread = self.selected_thread();
            let own = thread.is_some_and(|t| crate::sidebar::Filter::NeedsYou.matches(t));
            let asks = open && (own || self.asks_unseen(cx));
            let part = |id: &'static str, label: &'static str, on: bool, new: bool| {
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .h(px(22.))
                    .px_2()
                    .rounded(px(5.))
                    .text_size(px(crate::theme::text::SM))
                    .text_color(if on { pal.foreground } else { pal.muted_fg })
                    .when(on, |d| d.bg(pal.accent))
                    .cursor_pointer()
                    .child(label)
                    .when(new, |d| {
                        let dot = dot(&pal).debug_selector(move || format!("{id}-dot"));
                        d.child(dot)
                    })
                    .when(!on, |d| {
                        d.tooltip(tip(with_hint(label, Cmd::ToggleDetails, cx)))
                            .on_click(cx.listener(|app, _, window, cx| {
                                app.run(Cmd::ToggleDetails, window, cx)
                            }))
                    })
            };
            return div()
                .flex()
                .flex_none()
                .p(px(2.))
                .rounded(px(7.))
                .border_1()
                .border_color(pal.border)
                .child(part("switch-chat", "Chat", !open, asks))
                .child(part("switch-tools", "Tools", open, news))
                .into_any_element();
        }
        let button = Button::new("toggle-details")
            .icon(icon("panel-right"))
            .ghost()
            .selected(open)
            .tooltip(with_hint(
                if open { "Hide tools" } else { "Show tools" },
                Cmd::ToggleDetails,
                cx,
            ))
            .on_click(cx.listener(|app, _, window, cx| {
                app.settings.panel_max = false;
                app.run(Cmd::ToggleDetails, window, cx)
            }));
        let dot = news.then(|| dot(&pal).absolute().top(px(3.)).right(px(3.)));
        div()
            .relative()
            .child(button)
            .children(dot)
            .into_any_element()
    }

    /// The open thread's agent shows the user a place. In any other thread it waits as a button
    /// in the chat.
    pub(crate) fn agent_shows(&mut self, id: &ThreadId, place: ShownPlace, cx: &mut Context<Self>) {
        if self.selected.as_ref() != Some(id) {
            return;
        }
        let tab = match &place {
            ShownPlace::File { .. } => PanelTab::Files,
            ShownPlace::Page(_) => PanelTab::Scratch,
            ShownPlace::Run(id) => {
                let front = self.term_at().is_some_and(|(_, run)| run == *id);
                if !(self.in_sight(PanelTab::Terminal) && front) {
                    self.offers.run = Some(*id);
                    cx.notify();
                }
                return;
            }
            ShownPlace::Diff { turn_id, .. } => {
                let turn = self.turns.iter().find(|t| t.turn_id == *turn_id);
                match turn.filter(|t| t.has_checkpoint) {
                    Some(t) if t.files_changed > 0 => PanelTab::Diff,
                    Some(_) => return,
                    // The changes are known once the turn has ended: `fetch_turns` asks again.
                    None => {
                        self.offers.at_end = Some(place);
                        return;
                    }
                }
            }
        };
        self.offer_tab(tab, Some((id.clone(), place)), cx);
    }

    /// Open a place that an agent shows.
    pub(crate) fn go_to(&mut self, place: ShownPlace, window: &mut Window, cx: &mut Context<Self>) {
        match place {
            ShownPlace::File { path, line } => {
                self.open_file_at(path, line.unwrap_or(1).saturating_sub(1), 0, window, cx)
            }
            ShownPlace::Diff { turn_id, path } => {
                self.open_diff_turn(Some(turn_id), window, cx);
                self.diff.go_to = path;
            }
            ShownPlace::Page(id) => self.open_scratch(id, window, cx),
            ShownPlace::Run(id) => self.show_terminal(id, cx),
        }
    }

    /// The user picks a tab. A dot on it leads to what an agent shows there.
    pub(crate) fn pick_tab(&mut self, tab: PanelTab, window: &mut Window, cx: &mut Context<Self>) {
        if tab == PanelTab::Terminal {
            let front = self.offers.run.or(self.term_at().map(|(_, run)| run));
            return self.pick_terminal(front.unwrap_or(0), window, cx);
        }
        let dot = self.offers.dots.iter().find(|(t, _)| *t == tab);
        match dot.and_then(|(_, place)| place.clone()) {
            Some((id, place)) => self.open_document(&id, place, window, cx),
            None => self.set_panel_tab(tab, window, cx),
        }
    }

    pub(crate) fn has_dot(&self, tab: PanelTab) -> bool {
        let run = tab == PanelTab::Terminal && self.offers.run.is_some() && !self.in_sight(tab);
        run || self.offers.dots.iter().any(|(t, _)| *t == tab)
    }

    /// An agent has something for the open thread in `tab`, at `place` if it is one place. A dot
    /// says so, on the tab or on "+", and nothing changes in front. Only a document that is being
    /// written opens by itself (`plans.rs`).
    pub(crate) fn offer_tab(
        &mut self,
        tab: PanelTab,
        place: Option<(ThreadId, ShownPlace)>,
        cx: &mut Context<Self>,
    ) {
        if self.in_sight(tab) && place.is_none() {
            return;
        }
        match self.offers.dots.iter_mut().find(|(t, _)| *t == tab) {
            Some((_, old)) => *old = place.or(old.take()),
            None => self.offers.dots.push((tab, place)),
        }
        cx.notify();
    }

    /// Another thread comes on screen.
    pub(crate) fn leave_thread(&mut self, to: Option<&ThreadId>, cx: &mut Context<Self>) {
        if self.selected.as_ref() != to {
            self.boards.turned = false;
            self.keep_written();
            // Files and changes are the thread's own; the scratchpad is the whole tree's.
            self.offers.dots.retain(|(t, _)| *t == PanelTab::Scratch);
            self.takeover_leave();
            self.aloud_leave(cx);
            self.pull.leave();
            self.offers.at_end = None;
            self.diff.go_to = None;
            self.offers.run = None;
            // What a command wrote is asked for again when it is on show.
            self.terms.retain(|(_, run), _| *run == 0);
        }
        let [from, to] = [self.selected.as_ref(), to].map(|id| id.map(|id| self.top_of(id)));
        if from != to {
            self.pad_seen(cx);
            self.offers.dots.clear();
        }
    }

    /// The user closed the panel.
    pub(crate) fn hide_panel(&mut self) {
        self.settings.places.show_dock(false);
    }

    /// "+": the tools, checked when open, and git. A closed one opens in the group of `beside`.
    pub(crate) fn render_tools_menu(
        &self,
        beside: Option<PanelTab>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let app = cx.entity();
        let off = self.selected.is_none();
        let git_off = off || !self.connected();
        let places = self.settings.places.clone();
        let dots: Vec<PanelTab> = (PanelTab::ALL.into_iter())
            .filter(|t| self.has_dot(*t))
            .collect();
        // An open tool has the dot at its own place.
        let news = dots.iter().any(|t| places.place(*t).is_none());
        // With tools set to open in windows, they do so from here too.
        let beside = beside.filter(|t| places.opens() == Opens::Dock || !places.is_docked(*t));
        let anchor = match beside {
            Some(_) => Anchor::TopLeft,
            None => Anchor::TopRight,
        };
        let button = Button::new("tools-menu")
            .debug_selector(|| "tools-menu".into())
            .icon(icon("plus"))
            .ghost()
            .disabled(off)
            .tooltip("Open a tool")
            .dropdown_menu_with_anchor(anchor, move |menu, window, cx| {
                let git = app.clone();
                let mut menu = menu.min_w(px(220.));
                for t in PanelTab::ALL {
                    let key = match t {
                        PanelTab::Diff => hint(Cmd::ToggleDiff, cx),
                        PanelTab::Terminal => hint(Cmd::ToggleTerminal, cx),
                        _ => None,
                    };
                    let label = match key {
                        Some(k) => format!("{}  {k}", t.label()),
                        None => t.label().to_owned(),
                    };
                    let app = app.clone();
                    let place = places.place(t);
                    let out = place.is_some_and(|s| !s.is_main());
                    let new = dots.contains(&t);
                    menu = menu.item(
                        menu_item(label, new, out)
                            .icon(icon(t.glyph()))
                            .checked(places.is_open(t) && !out)
                            .on_click(move |_, window, cx| {
                                app.update(cx, |a, cx| {
                                    if let Some(of) = beside.filter(|_| place.is_none()) {
                                        a.send_tool(t, Spot::With(of), window, cx);
                                    }
                                    a.pick_tab(t, window, cx);
                                });
                            }),
                    );
                }
                if git_off {
                    return menu;
                }
                menu.separator().submenu_with_icon(
                    Some(icon("git-commit-horizontal")),
                    "Git",
                    window,
                    cx,
                    move |m, _, cx| BunshnApp::git_menu(git.clone(), m, cx),
                )
            });
        let dot = news.then(|| dot(&palette(cx)).absolute().top(px(3.)).right(px(3.)));
        div()
            .relative()
            .flex_none()
            .child(button)
            .children(dot)
            .into_any_element()
    }

    /// The user wants `tab`: show it, with its window in front. Only as they press, never when an
    /// answer comes: they may be typing by then, and `show_tab` leaves the keyboard alone.
    pub(crate) fn set_panel_tab(
        &mut self,
        tab: PanelTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_tab(tab, window, cx);
        if !self.at_home(tab, window, cx) {
            self.raise_tool(tab, cx);
        }
    }

    /// Make `tab` the front one of its strip, opening it if it is closed, and load what it needs.
    pub(crate) fn show_tab(&mut self, tab: PanelTab, window: &mut Window, cx: &mut Context<Self>) {
        if tab == PanelTab::Side {
            return self.show_side(window, cx);
        }
        self.side.brought = false;
        self.settings.places.open(tab);
        self.turn_to(tab);
        self.load_tool(tab, window, cx);
        self.save_settings();
        cx.notify();
    }

    /// `tab` came to the front: its dot goes, and it asks for what it shows.
    pub(crate) fn load_tool(&mut self, tab: PanelTab, window: &mut Window, cx: &mut Context<Self>) {
        self.offers.dots.retain(|(t, _)| *t != tab);
        // Opened with nothing to show, it says what comes there.
        if matches!(tab, PanelTab::Preview | PanelTab::Thread) && !self.fills(tab) {
            self.boards.asked.push(tab);
        }
        match tab {
            PanelTab::Diff => {
                self.in_tool(tab, window, cx, |app, window, cx| {
                    app.sync_turn_sel(window, cx)
                });
                self.refresh_diff(cx);
            }
            PanelTab::Files => {
                self.in_tool(tab, window, cx, Self::files_sync);
                self.code_sync(cx);
            }
            PanelTab::Side => self.refresh_latest(cx),
            PanelTab::Scratch => self.in_tool(tab, window, cx, Self::pad_show),
            PanelTab::Automations
            | PanelTab::Activity
            | PanelTab::Code
            | PanelTab::Preview
            | PanelTab::Thread
            | PanelTab::Handoff
            | PanelTab::Terminal
            | PanelTab::Log => {}
        }
    }

    /// Before the front tab `tab` leaves its place: the one that comes to the front there is
    /// picked, as that marks as read what was on show until now. No shell starts for it.
    pub(crate) fn pick_next(&mut self, tab: PanelTab, window: &mut Window, cx: &mut Context<Self>) {
        let places = &self.settings.places;
        let seen = places.on_show(tab);
        let next = places.next_after(tab).filter(|_| seen);
        // One that has nothing to show stays behind, if the group has another.
        let next = next.and_then(|next| {
            let tree = places.place(tab).and_then(|s| places.tree(s));
            let group = tree.and_then(|t| t.group(&tab)).map_or(&[][..], |g| g.0);
            let mut all = [next].into_iter().chain(group.iter().copied());
            all.find(|t| *t != tab && self.fills(*t))
        });
        match next {
            Some(PanelTab::Terminal) => self.show_tab(PanelTab::Terminal, window, cx),
            Some(next) => self.pick_tab(next, window, cx),
            None => {}
        }
    }

    /// Close `tab` where it is; the panel hides when it was the last one.
    pub(crate) fn close_panel_tab(
        &mut self,
        tab: PanelTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if tab == PanelTab::Side {
            // With room, it is in the margin the next time.
            self.settings.places.side_stays = false;
            return self.hide_side(window, cx);
        }
        if tab == PanelTab::Preview {
            self.clear_preview();
        }
        if tab == PanelTab::Handoff {
            self.takeover_close();
        }
        if tab == PanelTab::Log {
            self.pull.log = None;
        }
        self.boards.asked.retain(|t| *t != tab);
        self.pick_next(tab, window, cx);
        match self.settings.places.close(tab) {
            None => {
                cx.notify();
                return;
            }
            Some(_) if self.seen_tree(Strip::Dock).is_none() => {
                self.settings.places.show_dock(false);
                self.settings.panel_max = false;
                self.boards.turned = false;
            }
            Some(_) => {}
        }
        self.save_settings();
        cx.notify();
    }

    /// There is something for the Threads tab to show.
    pub(crate) fn has_threads(&self) -> bool {
        let open = self.kids.panes.chat == self.selected && !self.kids.panes.open.is_empty();
        self.selected.is_some()
            && (open || !self.helpers_here().is_empty() || !self.threads_below().is_empty())
    }

    /// [`PanelTab::label`], for what the tab holds now.
    pub(crate) fn tab_label(&self, tab: PanelTab) -> &'static str {
        tab.label()
    }

    /// The tabs of `strip`, with `tab` in front.
    pub(crate) fn render_tabs(
        &self,
        strip: Strip,
        shown: &[PanelTab],
        tab: PanelTab,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        // Own tabs rather than gpui-kit's `TabBar`: its underline tabs pad their labels down to
        // the line, so they sat below the header's centre. These fill the header height, centre
        // their labels on it and draw the underline on its border.
        let labels = self.settings.tab_labels;
        div()
            .flex()
            .h_full()
            .min_w_0()
            .children(shown.iter().map(|&t| {
                let on = t == tab;
                // A narrow panel names only the open tab, so the strip clears the caption buttons.
                let named = match labels {
                    crate::settings::TabLabels::Text => true,
                    crate::settings::TabLabels::Icons => false,
                    crate::settings::TabLabels::Both => on || !compact,
                };
                let name = SharedString::from(t.label());
                let group = SharedString::from(format!("panel-tab-{}", t.label()));
                let close =
                    div()
                        .id(SharedString::from(format!("close-tab-{}", t.label())))
                        .flex()
                        .flex_none()
                        .items_center()
                        .rounded(px(4.))
                        .text_color(pal.muted_fg)
                        .hover(|s| s.bg(pal.border).text_color(pal.foreground))
                        .tooltip(tip(format!("Close {name}")))
                        .on_click(cx.listener(move |app, _, window, cx| {
                            cx.stop_propagation();
                            app.close_panel_tab(t, window, cx)
                        }))
                        .child(icon("x").with_size(gpui_kit::component::Size::Size(px(
                            crate::theme::glyph::SM,
                        ))));
                // Only the main window takes a tab in.
                let drags = strip.is_main();
                let row = div()
                    .id(group)
                    .debug_selector(move || format!("tab-{}", t.label()));
                let row = match drags {
                    true => self.drag_tab(row, t, cx),
                    false => row,
                };
                row.flex()
                    .items_center()
                    .gap(px(6.))
                    .h_full()
                    .px(px(if compact { 10. } else { 8. }))
                    .border_b_2()
                    .border_color(if on { pal.primary } else { transparent_black() })
                    .text_size(px(crate::theme::text::MD))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if on { pal.foreground } else { pal.muted_fg })
                    .cursor_pointer()
                    .hover(|s| s.text_color(pal.foreground))
                    .when(labels != crate::settings::TabLabels::Text, |d| {
                        d.child(
                            icon(t.glyph()).with_size(gpui_kit::component::Size::Size(px(
                                crate::theme::glyph::MD,
                            ))),
                        )
                    })
                    .when(named, |d| {
                        d.child(
                            div()
                                .id(SharedString::from(format!("tab-name-{}", t.label())))
                                .max_w(px(180.))
                                .min_w_0()
                                .truncate()
                                .child(name.clone()),
                        )
                    })
                    .when(!named, |d| d.tooltip(tip(name.to_string())))
                    .when(self.has_dot(t), |d| d.child(dot(&pal)))
                    // Only the selected tab carries a close button; middle-click closes any tab.
                    .when(on, |d| d.child(close))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |app, _, window, cx| app.close_panel_tab(t, window, cx)),
                    )
                    .on_click(cx.listener(move |app, _, window, cx| app.pick_tab(t, window, cx)))
            }))
            .into_any_element()
    }

    /// What `tab` shows, `width` px wide.
    pub(crate) fn render_tab_body(
        &mut self,
        tab: PanelTab,
        thread: Option<&Thread>,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let says = |text: &'static str| {
            div()
                .p_4()
                .text_size(px(crate::theme::text::MD))
                .text_color(pal.muted_fg)
                .child(text)
                .into_any_element()
        };
        match thread {
            _ if tab == PanelTab::Preview && !self.preview => self.render_no_preview(cx),
            _ if tab == PanelTab::Thread && !self.has_threads() => {
                says("The sub-threads of this chat appear here.")
            }
            _ if tab == PanelTab::Preview => self.render_preview(cx),
            _ if tab == PanelTab::Thread => self.render_threads_tab(cx),
            _ if tab == PanelTab::Handoff => self.render_takeover_tab(cx),
            _ if tab == PanelTab::Log => self.render_log_tab(cx),
            None if self.draft.is_some() => says("Tools appear once the first message is sent."),
            None => says("No thread selected."),
            Some(t) => match tab {
                // Diff and Files lay out and scroll their own parts.
                PanelTab::Diff => self.render_diff_body(cx),
                PanelTab::Files => self.render_files(width, cx),
                // No tabs any more (`place.rs`).
                PanelTab::Automations | PanelTab::Activity | PanelTab::Code => {
                    Empty.into_any_element()
                }
                PanelTab::Scratch => self.render_scratch(width, cx),
                PanelTab::Terminal => self.render_terminal(window, cx),
                PanelTab::Side
                | PanelTab::Preview
                | PanelTab::Thread
                | PanelTab::Handoff
                | PanelTab::Log => div()
                    .id("panel-body")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.limits.scroll)
                    .children((tab == PanelTab::Side).then(|| self.render_context(t, width, cx)))
                    .into_any_element(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{
        FileDiff, FileStatus, Request, Response, Role, Run, ShownPlace, ThreadId, TurnId, TurnInfo,
    };
    use gpui_kit::{TestAppContext, VisualTestContext};

    use crate::drawn;
    use crate::settings::PanelTab;
    use crate::timeline::{Item, ToolItem};

    /// The `n`th turn, and how many files it changed if it has ended.
    fn turn(n: u32, changed: Option<u32>) -> TurnInfo {
        TurnInfo {
            turn_id: TurnId(format!("turn {n}")),
            thread_id: ThreadId("t1".into()),
            started_at: 0,
            finished_at: changed.map(|_| 1),
            ok: changed.map(|_| true),
            has_checkpoint: changed.is_some(),
            reverted: false,
            files_changed: changed.unwrap_or(0),
            additions: 0,
            deletions: 0,
            usage: None,
        }
    }

    #[gpui_kit::test]
    fn what_a_turn_changed_gets_a_dot_once_it_has_ended(cx: &mut TestAppContext) {
        let (app, cx) = drawn::app(cx);
        let (cmds, asked) = async_channel::unbounded();
        let [here, other] = ["t1", "t2"].map(|id| ThreadId(id.into()));
        app.update_in(cx, |app, window, cx| {
            app.envs[0].cmds = cmds;
            app.threads = vec![drawn::working(1), drawn::working(2)].into();
            app.select(here.clone(), window, cx);
        });
        let file = |path: &str| FileDiff {
            path: path.into(),
            old_path: None,
            status: FileStatus::Modified,
            additions: 1,
            deletions: 0,
            binary: false,
            truncated: false,
            hunks: Vec::new(),
        };
        // The thread has these turns now. Gives the tabs with a dot.
        let now = |turns: &[TurnInfo], cx: &mut VisualTestContext| {
            app.update_in(cx, |app, window, cx| app.fetch_turns(window, cx));
            while let Ok(cmd) = asked.try_recv() {
                let answer = match cmd.req {
                    Request::GetTurns { .. } => Response::Turns(turns.to_vec()),
                    Request::GetDiff { .. } => Response::Diff(vec![file("a.rs"), file("b.rs")]),
                    _ => continue,
                };
                let _ = cmd.reply.try_send(Ok(answer));
                cx.run_until_parked();
            }
            app.read_with(cx, |app, _| {
                assert!(
                    !app.settings.places.any_on_show(),
                    "nothing opens by itself"
                );
                let dots = app.offers.dots.iter().map(|(t, _)| *t);
                dots.collect::<Vec<_>>()
            })
        };
        let show = |n: u32, cx: &mut VisualTestContext| {
            let place = ShownPlace::Diff {
                turn_id: TurnId(format!("turn {n}")),
                path: Some("b.rs".into()),
            };
            app.update(cx, |app, cx| app.agent_shows(&here, place, cx));
        };
        // A turn that changed nothing has nothing to show.
        now(&[turn(1, None)], cx);
        show(1, cx);
        assert_eq!(now(&[turn(1, None)], cx), []);
        assert_eq!(now(&[turn(1, Some(0))], cx), []);
        // The call may be here before the window knows of the turn.
        show(2, cx);
        assert_eq!(now(&[turn(1, Some(0)), turn(2, None)], cx), []);
        let done = [turn(1, Some(0)), turn(2, Some(2))];
        assert_eq!(now(&done, cx), [PanelTab::Diff]);
        // It does not wait for a user who went elsewhere meanwhile.
        show(3, cx);
        for id in [other, here.clone()] {
            app.update_in(cx, |app, window, cx| app.select(id, window, cx));
        }
        assert_eq!(now(&[turn(3, Some(2))], cx), []);
    }

    #[gpui_kit::test]
    fn the_chat_has_a_button_for_each_place_shown(cx: &mut TestAppContext) {
        let (app, cx) = drawn::app(cx);
        let step = |tool: &str, input: &str, ok, output: Option<&str>| {
            Item::Tool(ToolItem {
                call_id: input.into(),
                name: format!("mcp__bunshn__{tool}"),
                summary: String::new(),
                input_json: input.into(),
                ok,
                output: output.map(str::to_owned),
                expanded: false,
                shown: Default::default(),
                started_at: 0,
                finished_at: None,
            })
        };
        let show = |input: &str, ok| step("show", input, ok, None);
        let asked = || Item::message(Role::User, "Hello".into(), 0);
        app.update(cx, |app, _| {
            app.turns = vec![turn(1, Some(2)), turn(2, Some(0))];
            app.threads = vec![drawn::working(1)].into();
            app.selected = Some(app.threads[0].id.clone());
            let run = Run {
                id: 7,
                command: "npm run dev\nnpm test".into(),
                started_at: 0,
                ended_at: None,
                code: None,
                last_line: String::new(),
                action: None,
                setup: false,
            };
            app.runs.insert(app.threads[0].id.clone(), vec![run]);
            app.tl.items = vec![
                asked(),
                show(r#"{"file":"src/a.rs","line":13}"#, Some(true)),
                show(r#"{"file":"/w/p/src/a.rs","line":13}"#, Some(true)),
                show(r#"{"file":"src/none.rs"}"#, Some(false)),
                show(r#"{"diff":true,"file":"src/a.rs"}"#, Some(true)),
                show(r#"{"diff":true}"#, None),
                asked(),
                show(r#"{"diff":true}"#, Some(true)),
                show(r#"{"page":9}"#, Some(true)),
                step(
                    "run_command",
                    r#"{"command":"npm run dev\nnpm test"}"#,
                    Some(true),
                    Some("Command 7 runs, since 9 s: npm run dev"),
                ),
                step("read_command", r#"{"id":7}"#, Some(true), None),
                show(r#"{"command":7}"#, Some(true)),
                show(r#"{"command":4}"#, Some(true)),
            ];
            let names = |range| {
                let places = app.places(&range, "/w/p").into_iter();
                places.map(|(_, name)| name).collect::<Vec<_>>().join(", ")
            };
            assert_eq!(names(1..6), "a.rs:13, a.rs, Changes");
            // This turn changed nothing, and the page is gone.
            assert_eq!(names(7..9), "");
            // A command has one button, as long as it is on the list.
            assert_eq!(names(7..13), "npm run dev …");
        });
    }
}
