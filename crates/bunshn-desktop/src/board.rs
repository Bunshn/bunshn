//! Groups with tabs in the toolkit's dock: the one way that the tools stand beside and under the
//! chat, and the sub-threads' panels in their tool (`panes.rs`). The rules are `places_grid.rs`;
//! here such a tree becomes a dock, and what the user does to the dock is read back.
//!
//! Then the tools' own part: a view for each, the row of tabs of each group, and dragging.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use bunshn_client::layout::Edge;
use bunshn_protocol::ThreadId;
use gpui_kit::component::{
    Placement, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    dock::{
        AnyDrag, BasePanel, BasePanelView, DockArea, DockAreaRenderer, DockEvent, DockLayout,
        DockPlacement, DropIndicator, DropTarget, NodeId, PaneNode, PaneRef, PanelEvent, PanelId,
        TabGroupContext, TabGroupRenderer,
    },
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::layout::{BELOW_MIN, below_height, below_max};
use crate::place::{Places, Spot, Strip};
use crate::places_grid::Node;
use crate::sections::Section;
use crate::settings::PanelTab;
use crate::sidebar::icon;
use crate::theme::{glyph, layout, palette, text};
use crate::windows::KeepWindow as _;
use crate::{BunshnApp, PANEL_LABELS, View, chrome};

// ---- a tree and a dock ----------------------------------------------------------------------

/// The dock's layout of `tree`, whose panels are `view`.
pub(crate) fn layout_of<K: Clone + PartialEq>(
    tree: Option<&Node<K>>,
    view: &dyn Fn(&K) -> Option<Arc<dyn BasePanelView>>,
    cx: &App,
) -> DockLayout {
    fn part<K: Clone + PartialEq>(
        tree: &Node<K>,
        view: &dyn Fn(&K) -> Option<Arc<dyn BasePanelView>>,
        cx: &App,
    ) -> DockLayout {
        match tree {
            Node::Split { across, parts } => {
                let split = match across {
                    true => DockLayout::h_split(),
                    false => DockLayout::v_split(),
                };
                parts.iter().fold(split, |split, (size, p)| {
                    split.child(part(p, view, cx), size.map(px))
                })
            }
            Node::Tabs { panes, front } => {
                let views = panes.iter().filter_map(view);
                let tabs = views.fold(DockLayout::tabs(), |tabs, v| tabs.panel_view(v, cx));
                tabs.active_index(*front)
            }
        }
    }
    match tree {
        // The root of the dock is a split.
        Some(tree @ Node::Tabs { .. }) => DockLayout::v_split().child(part(tree, view, cx), None),
        Some(tree) => part(tree, view, cx),
        None => DockLayout::v_split(),
    }
}

/// The tree that `area` shows now, where `key` knows the panels.
pub(crate) fn read<K: Clone + PartialEq>(
    area: &DockArea,
    key: &dyn Fn(PanelId) -> Option<K>,
) -> Option<Node<K>> {
    fn part<K>(node: &PaneNode, key: &dyn Fn(PanelId) -> Option<K>) -> Option<Node<K>> {
        match node.kind() {
            PaneRef::Split {
                axis,
                children,
                sizes,
            } => {
                let mut parts: Vec<_> = children
                    .iter()
                    .zip(sizes)
                    .filter_map(|(child, size)| Some((size.map(|s| s.as_f32()), part(child, key)?)))
                    .collect();
                match parts.len() {
                    0 => None,
                    1 => Some(parts.remove(0).1),
                    _ => Some(Node::Split {
                        across: axis == Axis::Horizontal,
                        parts,
                    }),
                }
            }
            PaneRef::Tabs { panels, active_ix } => {
                let panes: Vec<K> = panels.iter().filter_map(|p| key(*p)).collect();
                (!panes.is_empty()).then(|| Node::Tabs {
                    front: active_ix.min(panes.len() - 1),
                    panes,
                })
            }
        }
    }
    part(area.layout(DockPlacement::Center)?.root(), key)
}

/// The group of `area` that holds this panel.
pub(crate) fn group_of(area: &DockArea, panel: EntityId) -> Option<NodeId> {
    let layout = area.layout(DockPlacement::Center)?;
    layout.find_panel_node(PanelId::from(panel))
}

// ---- the tools ------------------------------------------------------------------------------

/// The groups on one side of the chat, as the dock was last given them.
struct Board {
    area: Entity<DockArea>,
    drawn: Option<Node<PanelTab>>,
}

pub(crate) struct Boards {
    beside: Option<Board>,
    below: Option<Board>,
    panes: HashMap<PanelTab, Entity<ToolPane>>,
    focus: HashMap<PanelTab, FocusHandle>,
    /// The tab that the user drags.
    dragged: Option<PanelTab>,
    /// Opened by hand with nothing to show: they stay, and say what comes there.
    pub asked: Vec<PanelTab>,
    /// There is no room for the chat and the tools beside each other: one of them shows.
    pub narrow: bool,
    /// The tools are that one.
    pub turned: bool,
    /// How wide the window was when `narrow` was worked out.
    pub win_w: f32,
    /// The places, and `turned`, before and after the Terminal's shortcut brought it.
    pub term_came: Option<[(Places, bool); 2]>,
    /// The section that the keyboard has gone to (`sections.rs`).
    pub ring: Option<Section>,
    /// The navigation, and the thread there that the arrow keys are at.
    pub nav: FocusHandle,
    pub nav_at: Option<ThreadId>,
    /// Dragging the top edge of the tools under the chat: (pointer y, height) at the start.
    grip: Option<(f32, f32)>,
}

impl Boards {
    pub(crate) fn new(cx: &mut App) -> Self {
        let focus = PanelTab::EVERY.map(|t| (t, cx.focus_handle()));
        Self {
            beside: None,
            below: None,
            panes: HashMap::new(),
            focus: focus.into(),
            dragged: None,
            asked: Vec::new(),
            narrow: false,
            turned: false,
            win_w: 0.,
            term_came: None,
            ring: None,
            nav: cx.focus_handle(),
            nav_at: None,
            grip: None,
        }
    }

    /// Has the keyboard while nothing in `tool` has it: a click beside its text boxes.
    pub(crate) fn focus(&self, tool: PanelTab) -> &FocusHandle {
        &self.focus[&tool]
    }

    /// A tool's tab is being dragged.
    pub(crate) fn drags(&self) -> bool {
        self.dragged.is_some()
    }

    fn board(&self, strip: Strip) -> Option<&Board> {
        match strip {
            Strip::Dock => self.beside.as_ref(),
            Strip::Below => self.below.as_ref(),
            Strip::Tabs | Strip::Own(_) => None,
        }
    }

    fn board_mut(&mut self, strip: Strip) -> &mut Option<Board> {
        match strip {
            Strip::Below => &mut self.below,
            _ => &mut self.beside,
        }
    }
}

/// The view of one tool. All it shows is the app's; drawn again when the app changes, and alone
/// when only it has news.
pub(crate) struct ToolPane {
    app: Entity<BunshnApp>,
    tool: PanelTab,
    focus: FocusHandle,
    /// It has something to show. Kept here, as the dock asks for it while the app is at work.
    shown: bool,
    /// How wide it was drawn last.
    width: f32,
}

impl BasePanel for ToolPane {
    fn panel_name(&self) -> &'static str {
        "tool"
    }

    fn visible(&self, _: &App) -> bool {
        self.shown
    }

    fn zoomable(&self, _: &App) -> bool {
        false
    }
}

impl EventEmitter<PanelEvent> for ToolPane {}

impl Focusable for ToolPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ToolPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (tool, width, view) = (self.tool, self.width, cx.entity());
        let measure = canvas(
            move |bounds, window, cx| {
                let width = bounds.size.width.as_f32();
                if view.read(cx).width != width {
                    window.defer(cx, move |_, cx| {
                        view.update(cx, |pane, cx| {
                            pane.width = width;
                            cx.notify();
                        })
                    });
                }
            },
            |_, _, _, _| {},
        );
        let body = self
            .app
            .update(cx, |app, cx| app.render_tool(tool, width, window, cx));
        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .child(measure.absolute().size_full())
            .child(body)
    }
}

/// How the groups of the tools look. What is in a row of tabs is the app's.
#[derive(Clone)]
struct ToolSkin {
    app: Entity<BunshnApp>,
    strip: Strip,
}

impl ToolSkin {
    /// The tools of a group that have something to show, and the one in sight.
    fn tools(group: &TabGroupContext, cx: &App) -> (Vec<PanelTab>, Option<PanelTab>) {
        let tool = |p: &Arc<dyn BasePanelView>| {
            let pane = p.view().downcast::<ToolPane>().ok()?;
            Some(pane.read(cx).tool)
        };
        let shown = group.panels().iter().filter(|p| p.visible(cx));
        (
            shown.filter_map(tool).collect(),
            group.active_panel().and_then(tool),
        )
    }
}

impl DockAreaRenderer for ToolSkin {
    fn tab_group_renderer(&self) -> Rc<dyn TabGroupRenderer> {
        Rc::new(self.clone())
    }
}

impl TabGroupRenderer for ToolSkin {
    fn frame(&self, group: &TabGroupContext, _: &mut Window, cx: &mut App) -> Stateful<Div> {
        let pal = palette(cx);
        let (_, front) = Self::tools(group, cx);
        let ring = front.is_some() && self.app.read(cx).ring_on(front.map(Section::Tool));
        div()
            .id("tool-group")
            .relative()
            .bg(pal.background)
            .when(ring, |d| d.child(crate::sections::ring(&pal)))
    }

    fn render_tab_bar(&self, group: &TabGroupContext, _: &mut Window, cx: &mut App) -> AnyElement {
        let (tools, front) = Self::tools(group, cx);
        let Some(front) = front else {
            return Empty.into_any_element();
        };
        let strip = self.strip;
        self.app
            .update(cx, |app, cx| app.render_group_bar(strip, &tools, front, cx))
    }

    fn render_active_panel(
        &self,
        panel: AnyView,
        _: &TabGroupContext,
        _: &mut Window,
        _: &mut App,
    ) -> AnyElement {
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(panel.cached(StyleRefinement::default().absolute().size_full()))
            .into_any_element()
    }

    fn render_drop_indicator(
        &self,
        indicator: DropIndicator,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        // A sub-thread's panel stays in its own tool.
        self.app.read(cx).boards.dragged?;
        let (pal, to) = (palette(cx), indicator.to());
        Some(
            div()
                .absolute()
                .left(to.origin().x)
                .top(to.origin().y)
                .w(to.size().width)
                .h(to.size().height)
                .bg(pal.primary.opacity(0.15))
                .border_2()
                .border_color(pal.primary)
                .into_any_element(),
        )
    }
}

/// What follows the pointer while a tab is dragged.
struct Ghost(PanelTab);

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = palette(cx);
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
            .child(icon(self.0.glyph()).with_size(component::Size::Size(px(glyph::MD))))
            .child(self.0.label())
    }
}

impl BunshnApp {
    /// `tool` has something to show, or the user opened it all the same. Without, it has no tab.
    pub(crate) fn fills(&self, tool: PanelTab) -> bool {
        match tool {
            PanelTab::Preview => self.preview || self.boards.asked.contains(&tool),
            PanelTab::Thread => self.has_threads() || self.boards.asked.contains(&tool),
            PanelTab::Handoff => self.takeover_shown(),
            PanelTab::Log => self.pull.log.is_some(),
            // In the chat's margin it is no tool; its window shows it always.
            PanelTab::Side => {
                let place = self.settings.places.place(tool);
                let out = place.is_some_and(|s| !s.is_main());
                let asked = self.settings.side_open && self.selected.is_some();
                out || asked && self.side.margin.is_none()
            }
            _ => true,
        }
    }

    /// The groups of `strip` without the tools that have nothing to show.
    pub(crate) fn seen_tree(&self, strip: Strip) -> Option<Node<PanelTab>> {
        let tree = self.settings.places.tree(strip)?;
        tree.keep(&|t| self.fills(*t))
    }

    /// The tools beside the chat are on screen, or else those under it.
    pub(crate) fn side_seen(&self, strip: Strip) -> bool {
        let places = &self.settings.places;
        let beside = || {
            let turned = !self.boards.narrow || self.boards.turned;
            places.dock_open() && turned && self.seen_tree(Strip::Dock).is_some()
        };
        let alone = || (self.settings.panel_max || self.boards.narrow) && beside();
        self.view == View::Chat
            && match strip {
                Strip::Dock => beside(),
                Strip::Below => {
                    places.is_shown(strip)
                        && self.draft.is_none()
                        && self.selected.is_some()
                        && self.seen_tree(strip).is_some()
                        && !alone()
                }
                Strip::Tabs | Strip::Own(_) => true,
            }
    }

    /// The tools in front of the groups of `strip`. One with nothing to show gives way to the
    /// first that has.
    pub(crate) fn front_tools(&self, strip: Strip) -> Vec<PanelTab> {
        let front = |all: &[PanelTab], front: PanelTab| {
            let first = || all.iter().copied().find(|t| self.fills(*t));
            Some(front).filter(|t| self.fills(*t)).or_else(first)
        };
        let places = &self.settings.places;
        match places.tree(strip) {
            Some(tree) => (tree.groups().into_iter())
                .filter_map(|(all, ix)| front(all, all[ix]))
                .collect(),
            None if strip.is_main() => Vec::new(),
            None => vec![places.front(strip)],
        }
    }

    /// The view of `tool`, made once.
    pub(crate) fn pane(&mut self, tool: PanelTab, cx: &mut Context<Self>) -> Entity<ToolPane> {
        let (shown, focus) = (self.fills(tool), self.boards.focus(tool).clone());
        let app = cx.entity();
        let pane = self.boards.panes.entry(tool).or_insert_with(|| {
            cx.new(|cx| {
                cx.observe(&app, |_, _, cx| cx.notify()).detach();
                ToolPane {
                    app,
                    tool,
                    focus,
                    shown,
                    width: 0.,
                }
            })
        });
        pane.update(cx, |pane, cx| {
            if pane.shown != shown {
                pane.shown = shown;
                cx.notify();
            }
        });
        pane.clone()
    }

    /// The groups of `strip` in the dock, brought in line with `Places` first.
    pub(crate) fn render_board(
        &mut self,
        strip: Strip,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tree = self.settings.places.tree(strip)?.clone();
        let app = cx.entity();
        for tool in tree.panes() {
            self.pane(tool, cx);
        }
        if self.boards.board(strip).is_none() {
            let skin = Rc::new(ToolSkin {
                app: app.clone(),
                strip,
            });
            let area = cx.new(|cx| DockArea::new("tools", None, window, cx).with_renderer(skin));
            cx.subscribe_at(
                &area,
                window,
                move |app, _, ev: &DockEvent, window, cx| match ev {
                    DockEvent::LayoutChanged => app.board_changed(strip, cx),
                    DockEvent::DragDrop { item, target } => {
                        if let Some(tool) = item.value().downcast_ref::<PanelTab>() {
                            app.tool_dropped(strip, *tool, target, window, cx);
                        }
                    }
                },
            )
            .detach();
            *self.boards.board_mut(strip) = Some(Board { area, drawn: None });
        }
        let Boards { panes, .. } = &self.boards;
        let board = self.boards.board(strip)?;
        let (area, drawn) = (board.area.clone(), board.drawn.as_ref());
        if drawn != Some(&tree) {
            let old = drawn.filter(|d| d.frontless() == tree.frontless());
            match old {
                // Only other tabs are in front: nothing is made anew for that.
                Some(old) => {
                    let pairs = old.groups().into_iter().zip(tree.groups());
                    let fronts: Vec<_> = pairs
                        .filter(|(a, b)| a.1 != b.1)
                        .map(|(_, (all, front))| panes[&all[front]].entity_id())
                        .collect();
                    area.update(cx, |area, cx| {
                        for id in fronts {
                            area.select_panel(PanelId::from(id), window, cx);
                        }
                    });
                }
                None => {
                    let view = |t: &PanelTab| {
                        let pane = panes.get(t)?.clone();
                        Some(Arc::new(pane) as Arc<dyn BasePanelView>)
                    };
                    let layout = layout_of(Some(&tree), &view, cx);
                    area.update(cx, |area, cx| area.set_center(layout, window, cx));
                }
            }
            if let Some(board) = self.boards.board_mut(strip) {
                board.drawn = Some(tree);
            }
        }
        Some(area.into_any_element())
    }

    /// The tools under the chat, at the height the user gave them.
    pub(crate) fn render_below(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.side_seen(Strip::Below) {
            return None;
        }
        let board = self.render_board(Strip::Below, window, cx)?;
        let window_h = window.viewport_size().height.as_f32();
        let max_h = below_max(window_h);
        let height = below_height(self.settings.terminal_height, window_h);
        // The top edge drags the height; moves are followed window-wide while dragging.
        let dragging = self.boards.grip.is_some();
        let app = cx.entity().downgrade();
        let grip = div()
            .id("below-grip")
            .debug_selector(|| "below-grip".into())
            .absolute()
            .top(px(-3.))
            .left_0()
            .right_0()
            .h(px(6.))
            .cursor_row_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |app, ev: &MouseDownEvent, _, cx| {
                    app.boards.grip = Some((ev.position.y.as_f32(), height));
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    if !dragging {
                        return;
                    }
                    let a = app.clone();
                    window.on_mouse_event(move |ev: &MouseMoveEvent, _, _, cx| {
                        a.update(cx, |app, cx| {
                            if let Some((y0, h0)) = app.boards.grip {
                                let h = (h0 + y0 - ev.position.y.as_f32()).clamp(BELOW_MIN, max_h);
                                app.settings.terminal_height = h;
                                cx.notify();
                            }
                        })
                        .ok();
                    });
                    let a = app.clone();
                    window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| {
                        a.update(cx, |app, cx| {
                            if app.boards.grip.take().is_some() {
                                app.save_settings();
                                cx.notify();
                            }
                        })
                        .ok();
                    });
                },
            ));
        let section = div().relative().flex_none().h(px(height));
        Some(section.child(board).child(grip).into_any_element())
    }

    /// The user dragged a divider between two groups.
    fn board_changed(&mut self, strip: Strip, cx: &mut Context<Self>) {
        let Some(board) = self.boards.board(strip) else {
            return;
        };
        let panes = &self.boards.panes;
        let tool = |id: PanelId| {
            let mut all = panes.iter();
            all.find(|(_, p)| PanelId::from(p.entity_id()) == id)
                .map(|(t, _)| *t)
        };
        let Some(now) = read(board.area.read(cx), &tool) else {
            return;
        };
        let places = &mut self.settings.places;
        // An answer to an older arrangement says nothing of this one.
        if board.drawn.as_ref() != places.tree(strip)
            || places.tree(strip).map(Node::shape) != Some(now.shape())
        {
            return;
        }
        places.take_sizes(strip, &now);
        let tree = places.tree(strip).cloned();
        if let Some(board) = self.boards.board_mut(strip)
            && board.drawn != tree
        {
            board.drawn = tree;
            self.write_settings();
            cx.notify();
        }
    }

    /// A tab was dropped on a group: into it, or at its edge for a new one.
    fn tool_dropped(
        &mut self,
        strip: Strip,
        tool: PanelTab,
        target: &DropTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(board) = self.boards.board(strip) else {
            return;
        };
        let area = board.area.read(cx);
        let its = |t: &PanelTab| {
            let pane = self.boards.panes.get(t);
            pane.is_some_and(|p| group_of(area, p.entity_id()) == Some(target.node()))
        };
        let all = self.settings.places.tabs(strip);
        let Some(of) = all.into_iter().find(its) else {
            return;
        };
        let to = match target.placement() {
            None => Spot::With(of),
            Some(Placement::Left) => Spot::Split(Edge::Left, of),
            Some(Placement::Right) => Spot::Split(Edge::Right, of),
            Some(Placement::Top) => Spot::Split(Edge::Above, of),
            Some(Placement::Bottom) => Spot::Split(Edge::Under, of),
        };
        self.send_tool(tool, to, window, cx);
    }

    /// While a tab is dragged: it is known here, and a sub-thread's panels take nothing in.
    pub(crate) fn sync_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !cx.has_active_drag() {
            self.boards.dragged = None;
        }
        self.lock_panes(self.boards.dragged.is_some(), window, cx);
    }

    /// The tab begins to be dragged.
    pub(crate) fn drag_tab<E: StatefulInteractiveElement>(
        &self,
        tab: E,
        tool: PanelTab,
        cx: &mut Context<Self>,
    ) -> E {
        let app = cx.entity();
        tab.on_drag(AnyDrag::new(tool), move |_, _, _, cx| {
            cx.stop_propagation();
            app.update(cx, |app, cx| {
                app.boards.dragged = Some(tool);
                cx.notify();
            });
            cx.new(|_| Ghost(tool))
        })
    }

    /// The pointer let go of a tab outside the window: the tool gets a window of its own.
    pub(crate) fn dropped_outside(
        &mut self,
        ev: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inside = Bounds::new(Point::default(), window.viewport_size());
        let Some(tool) = self.boards.dragged.filter(|_| cx.has_active_drag()) else {
            return;
        };
        if !inside.contains(&ev.position) && Places::can_leave(tool) {
            self.send_tool(tool, Spot::Window, window, cx);
        }
    }

    /// While a tab is dragged, where a side of the chat that has no tools takes it.
    pub(crate) fn render_drop_places(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.boards.dragged.is_none() || self.selected.is_none() {
            return Vec::new();
        }
        let pal = palette(cx);
        let place = |id: &'static str, to: Spot, label: &'static str, cx: &mut Context<Self>| {
            let on = pal.background.blend(pal.primary.opacity(0.25));
            div()
                .id(id)
                .debug_selector(move || id.into())
                .absolute()
                .flex()
                .items_center()
                .justify_center()
                .border_2()
                .border_dashed()
                .border_color(pal.primary)
                .rounded(px(8.))
                .bg(pal.background.opacity(0.95))
                .text_color(pal.primary)
                .text_size(px(text::MD))
                .child(label)
                .drag_over::<AnyDrag>(move |s, _, _, _| s.bg(on))
                .on_drop(cx.listener(move |app, item: &AnyDrag, window, cx| {
                    if let Some(tool) = item.value().downcast_ref::<PanelTab>() {
                        app.send_tool(*tool, to, window, cx);
                    }
                }))
        };
        let mut all = Vec::new();
        if !self.side_seen(Strip::Below) {
            let d = place("drop-below", Spot::Below, "Below the chat", cx);
            let d = d.left(px(8.)).right(px(8.)).bottom(px(8.)).h(px(96.));
            all.push(d.into_any_element());
        }
        if !self.side_seen(Strip::Dock) && !self.boards.narrow {
            let d = place("drop-beside", Spot::Beside, "Beside the chat", cx);
            let d = d.top(px(60.)).right(px(8.)).bottom(px(120.)).w(px(140.));
            all.push(d.into_any_element());
        }
        all
    }

    /// The row above a group: its tabs, "+", and at the top right what is for all of them.
    fn render_group_bar(
        &self,
        strip: Strip,
        tools: &[PanelTab],
        front: PanelTab,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let tree = self.seen_tree(strip).filter(|_| strip == Strip::Dock);
        let has = |group: &[PanelTab]| group.contains(&front);
        let top = tree
            .as_ref()
            .is_some_and(|t| t.top().iter().any(|g| has(g)));
        let first = tree.as_ref().is_some_and(|t| has(t.top()[0]));
        let corner = tree.as_ref().is_some_and(|t| has(t.corner()));
        let (max, narrow) = (self.settings.panel_max, self.boards.narrow);
        let alone = max || narrow;
        let width = self
            .boards
            .panes
            .get(&front)
            .map_or(0., |p| p.read(cx).width);
        let compact = width < PANEL_LABELS;
        let tabs = self.render_tabs(strip, tools, front, compact, cx);
        let right = match corner {
            true => chrome::reserved_right() + 8.,
            false => 8.,
        };
        let of = front;
        let fill = if top {
            // Alone, this row is the only place to drag the window by.
            chrome::drag_region(div()).when(alone, |d| d.min_w(px(40.)))
        } else {
            div()
        };
        div()
            .id("group-bar")
            .flex()
            .items_center()
            .flex_none()
            // Same height as the chat header; the caption buttons keep their corner.
            .h(px(if top { layout::TOPBAR } else { 36. }))
            .pl_2()
            .pr(px(right))
            .border_b_1()
            .border_color(pal.border)
            .when(strip == Strip::Below, |d| d.border_t_1())
            .drag_over::<AnyDrag>(move |s, _, _, _| s.bg(pal.primary.opacity(0.15)))
            .on_drop(cx.listener(move |app, item: &AnyDrag, window, cx| {
                if let Some(tool) = item.value().downcast_ref::<PanelTab>() {
                    app.send_tool(*tool, Spot::With(of), window, cx);
                }
            }))
            // With the sidebar hidden, this is the leftmost header.
            .when(first && alone && !self.sidebar_shown, |d| {
                d.child(self.render_sidebar_toggle(cx))
            })
            // Clip the tabs before they reach the buttons.
            .child(
                div()
                    .flex()
                    .h_full()
                    .min_w_0()
                    .overflow_hidden()
                    .child(tabs),
            )
            .child(self.render_tools_menu(Some(front), cx))
            .child(fill.flex_1().h_full())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .h_full()
                    .when(Places::can_leave(front), |d| {
                        d.child(self.render_move_button(front, cx))
                    })
                    .when(corner && !narrow, |d| {
                        d.child(
                            Button::new("max-panel")
                                .icon(icon(if max { "minimize-2" } else { "maximize-2" }))
                                .ghost()
                                .selected(max)
                                .tooltip(if max {
                                    "Restore panel"
                                } else {
                                    "Maximise panel"
                                })
                                .on_click(cx.listener(|app, _, _, cx| {
                                    app.settings.panel_max = !app.settings.panel_max;
                                    app.save_settings();
                                    cx.notify();
                                })),
                        )
                    })
                    .when(corner, |d| d.child(self.render_panel_toggle(cx))),
            )
            .into_any_element()
    }

    /// What `tool` shows beside or under the chat.
    fn render_tool(
        &mut self,
        tool: PanelTab,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ready(tool, window, cx);
        // Not measured yet.
        let width = if width > 0. { width } else { self.panel_w };
        let thread = self.selected_thread().cloned();
        let body = self.render_tab_body(tool, thread.as_ref(), width, window, cx);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |app, _, window, cx| app.click_tool(tool, window, cx)),
            )
            .child(body)
            .into_any_element()
    }

    /// A press in `tool` gives it the keyboard, unless something inside took it already: children
    /// see the press first.
    pub(crate) fn click_tool(&self, tool: PanelTab, window: &mut Window, cx: &mut App) {
        let focus = self.boards.focus(tool);
        if !focus.contains_focused(window, cx) {
            window.focus(focus, cx);
        }
    }

    /// The user wants to see `tool`: what would hide it there gives way.
    pub(crate) fn turn_to(&mut self, tool: PanelTab) {
        match self.settings.places.place(tool) {
            Some(Strip::Dock) => self.boards.turned = true,
            Some(Strip::Below) => self.turn_to_chat(),
            _ => {}
        }
    }

    /// The chat is not there behind a maximised panel, or behind the tools in a narrow window.
    pub(crate) fn turn_to_chat(&mut self) {
        self.boards.turned = false;
        if std::mem::take(&mut self.settings.panel_max) {
            self.save_settings();
        }
    }

    /// Only the view of `tool` has news, wherever it stands.
    pub(crate) fn draw_tool(&self, tool: PanelTab, cx: &mut Context<Self>) {
        let strip = self.settings.places.place(tool);
        match self.boards.panes.get(&tool) {
            Some(pane) if strip.is_none_or(Strip::is_main) => pane.update(cx, |_, cx| cx.notify()),
            _ => match self.window_of(tool, cx).filter(|w| *w != self.main) {
                // It may be the one at work now.
                Some(w) if w.update(cx, |_, window, _| window.refresh()).is_ok() => {}
                _ => cx.notify(),
            },
        }
    }
}
