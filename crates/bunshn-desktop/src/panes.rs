//! The panels of the Threads tab: the open chat's sub-threads, several at once, in the toolkit's
//! dock. Where each goes is `places_grid.rs`; this keeps that tree and the dock alike, saves it per
//! chat, and draws each panel as a view of its own.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bunshn_client::workers::{Of, Turn, Worker, is_worker, sub_thread};
use bunshn_protocol::{ChildOf, MessageTo, Thread, ThreadId};
use gpui_kit::component::{
    Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    dock::{
        BasePanel, BasePanelView, DockArea, DockAreaRenderer, DockEvent, DockPlacement, DragPanel,
        DropIndicator, InsertTarget, NodeId, PanelEvent, PanelId, TabGroupContext,
        TabGroupRenderer,
    },
    menu::{DropdownMenu as _, PopupMenuItem},
    notification::Notification,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::ask::Cards;
use crate::msgbox::Seat;
use crate::places_grid::{LEAST, Node, grid};
use crate::settings::{ChatDetail, PanelTab};
use crate::sidebar::{Filter, icon};
use crate::tab_list::TabOf;
use crate::tab_row::tab_row;
use crate::theme::{palette, text};
use crate::timeline::TlRow;
use crate::turns::Laid;
use crate::windows::KeepWindow as _;
use crate::{BunshnApp, board, helpers, menus, tabs};

/// The shortest gap between draws for streamed text, all panels and the chat together.
const TEXT_FRAME: Duration = Duration::from_millis(66);
/// How many chats keep their arrangement.
const KEPT: usize = 30;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Key {
    Thread(ThreadId),
    /// A harness's own sub-agent, by the number it was opened with.
    Agent(u64),
}

impl Key {
    /// For the ids of what is drawn for it.
    pub(crate) fn name(&self) -> SharedString {
        match self {
            Self::Thread(id) => id.0.clone().into(),
            Self::Agent(n) => format!("agent-{n}").into(),
        }
    }
}

/// The arrangement of one chat, as the settings keep it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Saved {
    pub chat: ThreadId,
    pub arranged: bool,
    /// The open panels, in the order they opened.
    pub open: Vec<ThreadId>,
    /// The direct sub-threads there were: a later one is new.
    pub seen: Vec<ThreadId>,
    /// Read apart, so that one that cannot be read is dropped alone.
    pub tree: serde_json::Value,
}

/// One open panel.
pub(crate) struct Open {
    pub key: Key,
    pub thread: ThreadId,
    pub view: Entity<ThreadPane>,
    /// Apart from the view, which cannot be read while it draws.
    focus: FocusHandle,
    pub list: ListState,
    /// Its rows as the list has them, and what they point at.
    pub rows: Vec<TlRow>,
    pub laid: Laid,
    /// Its agent is at work.
    pub working: bool,
    /// An agent gave no reply: its steps show whatever is chosen.
    pub steps_only: bool,
    /// The requests in it.
    pub cards: Rc<RefCell<Cards>>,
    pub agent: Option<helpers::Pane>,
    /// An agent's steps changed while it was out of sight.
    pub stale: bool,
    /// How wide it was drawn last.
    pub width: f32,
}

impl Open {
    pub(crate) fn clear_rows(&mut self) {
        self.rows.clear();
        self.list.reset(0);
    }
}

#[derive(Default)]
struct TextDraw {
    at: Option<Instant>,
    pending: bool,
    chat: bool,
    panes: HashSet<Key>,
}

/// What the menu of the Threads tab lists: each row with its depth, then the finished ones.
#[derive(Default)]
pub(crate) struct MenuRows<'a> {
    pub shown: Vec<(usize, &'a Thread)>,
    pub finished: Vec<&'a Thread>,
    pub needs: usize,
    pub working: usize,
}

/// A row of the menu with those under it: its depth, where it sorts, and the rows.
type Tree<'a> = (usize, (u8, Reverse<i64>), Vec<(usize, &'a Thread)>);

/// "+" says what is active, what needs the user before what works.
fn active(needs: usize, working: usize) -> Option<String> {
    match (needs, working) {
        (0, 0) => None,
        (0, n) => Some(format!("{n} working")),
        (1, _) => Some("1 needs you".into()),
        (n, _) => Some(format!("{n} need you")),
    }
}

#[derive(Default)]
pub(crate) struct Panes {
    dock: Option<Entity<DockArea>>,
    /// In the order they opened.
    pub open: Vec<Open>,
    /// Whose panels these are.
    pub(crate) chat: Option<ThreadId>,
    tree: Option<Node<Key>>,
    /// The user has dragged, split or resized: their arrangement is left alone.
    arranged: bool,
    /// The panel used last.
    pub last: Option<Key>,
    /// The room the dock was drawn in.
    size: Option<(f32, f32)>,
    /// One panel fills a room too small for the arrangement.
    crammed: bool,
    /// The panel to enlarge, or none, once this update is over (`set_large`).
    large: Option<Option<Key>>,
    /// Nothing can be dropped here (`lock_panes`).
    locked: bool,
    /// The panels in sight when last looked.
    seen: Vec<Key>,
    text: TextDraw,
}

impl Panes {
    pub(crate) fn get(&self, key: &Key) -> Option<&Open> {
        self.open.iter().find(|p| p.key == *key)
    }

    pub(crate) fn get_mut(&mut self, key: &Key) -> Option<&mut Open> {
        self.open.iter_mut().find(|p| p.key == *key)
    }

    pub(crate) fn of(&self, thread: &ThreadId) -> Option<&Open> {
        self.get(&Key::Thread(thread.clone()))
    }

    pub(crate) fn has(&self, thread: &ThreadId) -> bool {
        self.of(thread).is_some()
    }

    /// The one panel shown in a room too small for them all.
    fn alone(&self) -> Option<&Open> {
        let used = self.last.as_ref().and_then(|k| self.get(k));
        used.or_else(|| self.open.first()).filter(|_| self.crammed)
    }
}

/// The view of one panel. All it shows is the app's; drawn again when the app changes or its own
/// text grows.
pub(crate) struct ThreadPane {
    app: Entity<BunshnApp>,
    key: Key,
    focus: FocusHandle,
}

impl BasePanel for ThreadPane {
    fn panel_name(&self) -> &'static str {
        "thread"
    }
}

/// How the groups of the panels look: as those of the tools (`tabs.rs`).
#[derive(Clone)]
struct PaneSkin(Entity<BunshnApp>);

impl DockAreaRenderer for PaneSkin {
    fn tab_group_renderer(&self) -> Rc<dyn TabGroupRenderer> {
        Rc::new(self.clone())
    }
}

impl TabGroupRenderer for PaneSkin {
    fn frame(&self, _: &TabGroupContext, _: &mut Window, cx: &mut App) -> Stateful<Div> {
        let pal = palette(cx);
        div().id("thread-group").relative().bg(pal.background)
    }

    fn render_tab_bar(&self, group: &TabGroupContext, _: &mut Window, cx: &mut App) -> AnyElement {
        let key = |p: &Arc<dyn BasePanelView>| {
            let pane = p.view().downcast::<ThreadPane>().ok()?;
            Some(pane.read(cx).key.clone())
        };
        let keys: Vec<Key> = group.panels().iter().filter_map(key).collect();
        self.0.update(cx, |app, cx| {
            app.render_pane_row(&keys, group.active_ix(), Some(group), cx)
        })
    }

    fn render_active_panel(
        &self,
        panel: AnyView,
        _: &TabGroupContext,
        _: &mut Window,
        _: &mut App,
    ) -> AnyElement {
        board::fill(panel)
    }

    fn render_drop_indicator(
        &self,
        indicator: DropIndicator,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        Some(tabs::drop_place(indicator, &palette(cx)))
    }
}

impl EventEmitter<PanelEvent> for ThreadPane {}

impl Focusable for ThreadPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ThreadPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        tests::drawn(&self.key);
        let (key, focus) = (self.key.clone(), self.focus.clone());
        self.app
            .update(cx, |app, cx| app.render_pane(&key, &focus, window, cx))
    }
}

impl BunshnApp {
    /// The sub-threads below the open chat at any depth, each with how deep it is, a thread
    /// before those under it. A thread with a row of its own in the navigation is none of them.
    pub(crate) fn threads_below(&self) -> Vec<(usize, &Thread)> {
        let open = self.selected.as_ref();
        open.map_or_else(Vec::new, |id| self.nav().below(id))
    }

    /// What the Sub-threads tool lists and keeps tabs of: [`Self::threads_below`], and the threads
    /// with rows of their own that the open chat started.
    pub(crate) fn threads_listed(&self) -> Vec<(usize, &Thread)> {
        let open = self.selected.as_ref();
        open.map_or_else(Vec::new, |id| self.nav().tool(id))
    }

    /// The helpers below the open chat that can be read: whose they are, their call and title.
    pub(crate) fn helpers_here(&self) -> Vec<(ThreadId, String, String)> {
        let of = |w: &Worker| match &w.of {
            Of::Helper(call) if self.helpers.opens(&w.under, call) => {
                Some((w.under.clone(), call.clone(), w.title.clone()))
            }
            _ => None,
        };
        self.work.rows.iter().filter_map(|(_, w)| of(w)).collect()
    }

    /// How a sub-thread stands.
    pub(crate) fn thread_worker(&self, t: &Thread) -> Worker {
        let tl = self.kids.tl.get(&t.id);
        let turn: Turn = self.latest_turn(t, tl);
        sub_thread(t, t.title.clone(), Vec::new(), turn, (0, 0))
    }

    /// A panel behind another tab has news: its thread waits for the user, or ended unread.
    pub(crate) fn pane_dot(&self, key: &Key) -> bool {
        let Key::Thread(id) = key else {
            return false;
        };
        let t = self.threads.iter().find(|t| t.id == *id);
        t.is_some_and(|t| t.unread_at.is_some() || Filter::NeedsYou.matches(t))
    }

    /// The state mark and name on a panel's tab.
    pub(crate) fn pane_heading(&self, key: &Key, cx: &App) -> (Option<AnyElement>, SharedString) {
        let pal = palette(cx);
        match key {
            Key::Thread(id) => {
                let Some(t) = self.threads.iter().find(|t| t.id == *id) else {
                    return (None, SharedString::default());
                };
                let state = self.thread_worker(t).state;
                let mark = crate::workers::state_mark(state, t.unread_at.is_none(), &pal);
                (Some(mark), t.title.clone().into())
            }
            Key::Agent(n) => {
                let state = self.helper_state(*n).map(|w| w.state);
                let mark = state.map(|s| crate::workers::state_mark(s, true, &pal));
                let agent = self.panes().get(key).and_then(|p| p.agent.as_ref());
                (mark, agent.map(|a| a.title.clone()).unwrap_or_default())
            }
        }
    }

    pub(crate) fn panes(&self) -> &Panes {
        &self.kids.panes
    }

    /// The panels the user can see now.
    pub(crate) fn panes_in_sight(&self, cx: &App) -> Vec<Key> {
        let panes = &self.kids.panes;
        let Some(tree) = &panes.tree else {
            return Vec::new();
        };
        // A new thread's draft has no panels of the chat that was open.
        if panes.chat != self.selected || !self.in_sight(PanelTab::Thread) {
            return Vec::new();
        }
        if let Some(one) = panes.alone() {
            return vec![one.key.clone()];
        }
        let fronts: Vec<Key> = tree
            .groups()
            .into_iter()
            .map(|(p, front)| p[front].clone())
            .collect();
        let zoomed = self.zoomed(cx).and_then(|node| {
            let of = |key: &Key| self.group_of(key, cx);
            fronts.iter().find(|k| of(k) == Some(node)).cloned()
        });
        match zoomed {
            Some(one) => vec![one],
            None => fronts,
        }
    }

    pub(crate) fn pane_in_sight(&self, key: &Key, cx: &App) -> bool {
        self.panes_in_sight(cx).contains(key)
    }

    /// The panel that has the keyboard: its box, its queued-message editor, its comment, or
    /// anything in it.
    pub(crate) fn keyboard_pane(&self, window: &Window, cx: &App) -> Option<Key> {
        let has = |p: &Open| {
            if p.focus.contains_focused(window, cx) {
                return true;
            }
            let Key::Thread(id) = &p.key else {
                return false;
            };
            let held = |i: FocusHandle| i.is_focused(window);
            let to = MessageTo::Thread(id.clone());
            (self.kids.boxes.get(id)).is_some_and(|b| held(b.input.focus_handle(cx)))
                || (self.flow.editing.as_ref())
                    .is_some_and(|(q, i)| q.thread_id == *id && held(i.focus_handle(cx)))
                || self.commenting_on(&to, window, cx)
        };
        let open = self.kids.panes.open.iter();
        let found = open.filter(|p| has(p)).map(|p| p.key.clone()).next();
        found.filter(|k| self.pane_in_sight(k, cx))
    }

    fn dock(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<DockArea> {
        if let Some(dock) = &self.kids.panes.dock {
            return dock.clone();
        }
        let skin = Rc::new(PaneSkin(cx.entity()));
        let dock = cx.new(|cx| DockArea::new("threads", None, window, cx).with_renderer(skin));
        cx.subscribe_at(&dock, window, |app, _, ev: &DockEvent, window, cx| {
            if let DockEvent::LayoutChanged = ev {
                app.dock_changed(window, cx);
            }
        })
        .detach();
        self.kids.panes.dock = Some(dock.clone());
        dock
    }

    /// A panel for `key`, not placed yet.
    fn new_pane(
        &mut self,
        key: Key,
        thread: ThreadId,
        agent: Option<helpers::Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Key::Thread(id) = &key {
            self.make_box(id, window, cx);
        }
        let app = cx.entity();
        let its = key.clone();
        let focus = cx.focus_handle();
        let view = cx.new(|cx| {
            cx.observe(&app, |_, _, cx| cx.notify()).detach();
            ThreadPane {
                app: app.clone(),
                key: its,
                focus: focus.clone(),
            }
        });
        let list = ListState::new(0, ListAlignment::Top, px(600.));
        list.set_follow_mode(FollowMode::Tail);
        self.kids.panes.open.push(Open {
            key,
            thread,
            view,
            focus,
            list,
            rows: Vec::new(),
            laid: Laid::default(),
            working: false,
            steps_only: false,
            cards: Default::default(),
            agent,
            stale: false,
            width: 0.,
        });
    }

    /// The room for the panels, or what it is expected to be.
    fn pane_room(&self, window: &Window) -> (f32, f32) {
        self.kids.panes.size.unwrap_or_else(|| {
            let height = window.viewport_size().height.as_f32() - 90.;
            (self.settings.panel_width, height)
        })
    }

    fn over(&self, key: &Key) -> bool {
        match key {
            Key::Thread(id) => (self.threads.iter())
                .find(|t| t.id == *id)
                .is_some_and(|t| self.thread_worker(t).state.over()),
            Key::Agent(n) => self.helper_state(*n).is_some_and(|w| w.state.over()),
        }
    }

    /// How the open panels stand that nobody arranged: as tabs, or in the even grid, each group
    /// keeping the panel it showed.
    fn even(&self, window: &Window) -> Option<Node<Key>> {
        let (w, h) = self.pane_room(window);
        let keys: Vec<Key> = self.kids.panes.open.iter().map(|p| p.key.clone()).collect();
        if !self.settings.panels_beside {
            let front = self.front_of(&keys);
            return (!keys.is_empty()).then_some(Node::Tabs { panes: keys, front });
        }
        let mut tree = grid(&keys, w, h, &|k| self.over(k))?;
        if let Some(old) = &self.kids.panes.tree {
            for (panes, front) in old.groups() {
                tree.bring(&panes[front]);
            }
        }
        Some(tree)
    }

    /// Which of `keys` is in front as tabs: the one that was, or its neighbour if it is closed.
    /// Of several in sight, the one used last.
    fn front_of(&self, keys: &[Key]) -> usize {
        let panes = &self.kids.panes;
        let groups = panes.tree.as_ref().map(Node::groups).unwrap_or_default();
        let used = |(group, front): &&(&[Key], usize)| Some(&group[*front]) == panes.last.as_ref();
        let Some((group, front)) = groups.iter().find(used).or(groups.first()) else {
            return 0;
        };
        let (before, after) = group.split_at(*front);
        let mut near = after.iter().chain(before.iter().rev());
        near.find_map(|k| keys.iter().position(|o| o == k))
            .unwrap_or(0)
    }

    /// Draw `tree` on the dock. A panel that was enlarged stays so.
    fn set_tree(&mut self, tree: Option<Node<Key>>, window: &mut Window, cx: &mut Context<Self>) {
        if self.same_tabs(tree.as_ref(), window, cx) {
            self.kids.panes.tree = tree;
            return cx.notify();
        }
        let dock = self.dock(window, cx);
        let zoomed = self.zoomed(cx);
        let large = zoomed.and_then(|node| {
            let open = self.kids.panes.open.iter();
            let mut keys = open.map(|p| &p.key);
            keys.find(|k| self.group_of(k, cx) == Some(node)).cloned()
        });
        let view = |key: &Key| {
            let p = self.kids.panes.get(key)?;
            let view: Arc<dyn BasePanelView> = Arc::new(p.view.clone());
            Some(view)
        };
        let layout = board::layout_of(tree.as_ref(), &view, cx);
        dock.update(cx, |area, cx| {
            area.set_zoomed_out(window, cx);
            area.set_center(layout, window, cx);
        });
        self.kids.panes.tree = tree;
        if large.is_some() {
            self.set_large(large, window, cx);
        }
        cx.notify();
    }

    /// The dock shows one group of tabs and so does `tree`, with some gone or more at the end: the
    /// group stays, and with it its open menu and which of its tabs show. False if the dock has to
    /// be made anew.
    fn same_tabs(
        &self,
        tree: Option<&Node<Key>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (Some(Node::Tabs { panes, front }), Some(dock)) = (tree, &self.kids.panes.dock) else {
            return false;
        };
        let views = panes.iter().filter_map(|k| self.kids.panes.get(k));
        let views: Vec<Entity<ThreadPane>> = views.map(|p| p.view.clone()).collect();
        let id = |v: &Entity<ThreadPane>| PanelId::from(v.entity_id());
        let Some(Node::Tabs { panes: there, .. }) = board::read(dock.read(cx), &Some) else {
            return false;
        };
        let want: Vec<PanelId> = views.iter().map(id).collect();
        let (stay, gone): (Vec<_>, Vec<_>) = there.into_iter().partition(|p| want.contains(p));
        if stay.is_empty() || !want.starts_with(&stay) {
            return false;
        }
        let Some(front) = want.get(*front).copied() else {
            return false;
        };
        dock.update(cx, |area, cx| {
            for id in gone {
                let view = area.panel(id).and_then(|p| p.view().downcast().ok());
                if let Some(view) = view {
                    area.remove_panel::<ThreadPane>(view, window, cx);
                }
            }
            for view in &views[stay.len()..] {
                area.add_panel(view.clone(), DockPlacement::Center, None, window, cx);
            }
            area.select_panel(front, window, cx);
        });
        true
    }

    /// The dock's group of `key`.
    fn group_of(&self, key: &Key, cx: &App) -> Option<NodeId> {
        let view = &self.kids.panes.get(key)?.view;
        let area = self.kids.panes.dock.as_ref()?.read(cx);
        board::group_of(area, view.entity_id())
    }

    fn read_dock(&self, cx: &App) -> Option<Node<Key>> {
        let area = self.kids.panes.dock.as_ref()?.read(cx);
        board::read(area, &|id| {
            let mut open = self.kids.panes.open.iter();
            open.find(|p| PanelId::from(p.view.entity_id()) == id)
                .map(|p| p.key.clone())
        })
    }

    /// The user did something to the dock: a drag, a resize, a tab, the dock's own "Close".
    fn dock_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.read_dock(cx);
        let was = self.kids.panes.tree.clone();
        if now == was {
            return;
        }
        let there = now.as_ref().map(Node::panes).unwrap_or_default();
        // The dock's own "Close" does not know of a recording.
        if self
            .kids
            .panes
            .open
            .iter()
            .any(|p| !there.contains(&p.key) && self.records_in(&p.key))
        {
            self.set_tree(was, window, cx);
            return self.say_dictating(window, cx);
        }
        let before = self.kids.panes.open.len();
        self.kids.panes.open.retain(|p| there.contains(&p.key));
        self.kids.panes.tree = now.clone();
        if before > self.kids.panes.open.len() {
            // The keyboard does not go to another thread's box.
            if self.keyboard_pane(window, cx).is_some() || window.focused(cx).is_none() {
                self.focus_chat_box(window, cx);
            }
            self.after_close(window, cx);
            return;
        }
        if let (Some(now), Some(was)) = (&now, &was)
            && now.shape() != was.shape()
        {
            let tabs = self.arranges(false);
            self.kids.panes.arranged = true;
            let (w, h) = self.pane_room(window);
            if let Some((moved, beside)) = now.crowded(was, w, h)
                && let Some(node) = self.group_of(&beside, cx)
                && let Some(view) = self.kids.panes.get(&moved).map(|p| p.view.entity_id())
            {
                // No room for two there: a tab instead.
                let dock = self.dock(window, cx);
                dock.update(cx, |area, cx| {
                    let target = InsertTarget::Tabs {
                        node,
                        ix: None,
                        activate: true,
                    };
                    area.move_panel(PanelId::from(view), target, window, cx);
                });
                self.kids.panes.tree = self.read_dock(cx);
            }
            // In another order they are still tabs.
            let panes = &mut self.kids.panes;
            if let (true, Some(Node::Tabs { panes: order, .. })) = (tabs, &panes.tree) {
                let at = |p: &Open| order.iter().position(|k| *k == p.key);
                panes.open.sort_by_key(at);
                panes.arranged = false;
            }
        } else if let (Some(now), Some(was)) = (&self.kids.panes.tree, &was)
            && sizes_differ(now, was)
        {
            self.kids.panes.arranged = true;
            let (w, h) = self.pane_room(window);
            if let Some(kept) = now.clamped(w, h) {
                self.set_tree(Some(kept), window, cx);
            }
        }
        self.cram(window, cx);
        self.save_panes();
        self.load_kids(cx);
        cx.notify();
    }

    /// Where the arrangement has no room, the panel used last is drawn by itself, without the
    /// dock. (Not the dock's own "enlarge": in a tiny room that never finished a frame.)
    fn cram(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (w, h) = self.pane_room(window);
        let panes = &self.kids.panes;
        // Narrower than a panel can be, or than what the user arranged.
        let tight = panes.tree.as_ref().is_some_and(|t| {
            (panes.arranged && !t.fits(w, h)) || (w < LEAST.0 && t.groups().len() > 1)
        });
        if tight != panes.crammed {
            self.kids.panes.crammed = tight;
            self.load_kids(cx);
            cx.notify();
        }
    }

    /// The dock was drawn in a room of this size.
    fn pane_room_is(&mut self, size: (f32, f32), window: &mut Window, cx: &mut Context<Self>) {
        if self.kids.panes.size == Some(size) {
            return;
        }
        self.kids.panes.size = Some(size);
        if !self.kids.panes.arranged {
            let tree = self.even(window);
            let shape = |t: &Option<Node<Key>>| t.as_ref().map(Node::shape);
            if shape(&tree) != shape(&self.kids.panes.tree) {
                self.set_tree(tree, window, cx);
            }
        }
        self.cram(window, cx);
        cx.notify();
    }

    /// Put a panel that was just made where the rules say.
    fn place_pane(&mut self, key: &Key, window: &mut Window, cx: &mut Context<Self>) {
        let (w, h) = self.pane_room(window);
        let tree = match (&self.kids.panes.tree, self.kids.panes.arranged) {
            (Some(tree), true) => {
                let mut tree = tree.clone();
                tree.place(key.clone(), w, h, &|k| self.over(k));
                Some(tree)
            }
            _ => self.even(window),
        };
        self.set_tree(tree, window, cx);
    }

    /// The panel of `key` comes to the front of its group, and no other stays enlarged over it.
    fn front_pane(&mut self, key: &Key, window: &mut Window, cx: &mut Context<Self>) {
        self.kids.panes.last = Some(key.clone());
        let (Some(dock), Some(view)) = (
            self.kids.panes.dock.clone(),
            self.kids.panes.get(key).map(|p| p.view.entity_id()),
        ) else {
            return;
        };
        dock.update(cx, |area, cx| {
            area.select_panel(PanelId::from(view), window, cx)
        });
        if let Some(tree) = &mut self.kids.panes.tree {
            tree.bring(key);
        }
        let zoomed = self.zoomed(cx);
        if zoomed.is_some() && zoomed != self.group_of(key, cx) {
            self.set_large(Some(key.clone()), window, cx);
        }
    }

    /// The group that fills the dock, or is about to.
    fn zoomed(&self, cx: &App) -> Option<NodeId> {
        match &self.kids.panes.large {
            Some(large) => large.as_ref().and_then(|k| self.group_of(k, cx)),
            None => self.kids.panes.dock.as_ref()?.read(cx).zoomed_group(),
        }
    }

    /// Enlarge the group of `key`, or none. Only ever once an update: a zoom only queues an
    /// event that the dock answers by zooming again, so two changes in one update undo each
    /// other forever and the app hangs.
    fn set_large(&mut self, key: Option<Key>, window: &mut Window, cx: &mut Context<Self>) {
        if self.kids.panes.large.replace(key).is_some() {
            return;
        }
        let app = cx.entity();
        window.defer(cx, move |window, cx| {
            app.update(cx, |app, cx| {
                let Some(key) = app.kids.panes.large.take() else {
                    return;
                };
                let node = key.and_then(|k| app.group_of(&k, cx));
                let Some(dock) = app.kids.panes.dock.clone() else {
                    return;
                };
                dock.update(cx, |area, cx| match node {
                    _ if area.zoomed_group() == node => {}
                    Some(node) => area.set_zoomed_in(node, window, cx),
                    None => area.set_zoomed_out(window, cx),
                });
                cx.notify();
            });
        });
    }

    /// The user asks for a sub-thread's panel: open it, or bring it to the front.
    pub(crate) fn show_pane(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_panes(window, cx);
        let key = Key::Thread(id.clone());
        if self.kids.panes.get(&key).is_none() {
            self.new_pane(key.clone(), id, None, window, cx);
            self.place_pane(&key, window, cx);
            self.save_panes();
        }
        self.front_pane(&key, window, cx);
        self.set_panel_tab(PanelTab::Thread, window, cx);
        self.load_kids(cx);
    }

    /// The same for an agent's read-only panel.
    pub(crate) fn show_agent_pane(
        &mut self,
        thread: ThreadId,
        agent: helpers::Pane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_panes(window, cx);
        let key = Key::Agent(agent.n);
        self.new_pane(key.clone(), thread, Some(agent), window, cx);
        self.place_pane(&key, window, cx);
        self.show_agent_front(key, window, cx);
    }

    pub(crate) fn show_agent_front(
        &mut self,
        key: Key,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.front_pane(&key, window, cx);
        self.set_panel_tab(PanelTab::Thread, window, cx);
    }

    /// A thread started by the open chat opens its panel by itself. No tab is switched, no
    /// hidden panel opened and the keyboard stays where it is: a dot says that it is there.
    pub(crate) fn open_by_itself(
        &mut self,
        id: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let its = self.threads_below().iter().any(|(_, t)| t.id == id);
        if self.kids.panes.chat != self.selected || self.kids.panes.has(&id) || !its {
            return;
        }
        let key = Key::Thread(id.clone());
        self.new_pane(key.clone(), id, None, window, cx);
        self.place_pane(&key, window, cx);
        self.settings.places.add(PanelTab::Thread);
        self.offer_tab(PanelTab::Thread, None, cx);
        self.save_panes();
    }

    /// Close a panel. The thread goes on as it was.
    pub(crate) fn close_pane(&mut self, key: &Key, window: &mut Window, cx: &mut Context<Self>) {
        if self.records_in(key) {
            return self.say_dictating(window, cx);
        }
        self.drop_pane(key, window, cx);
    }

    fn records_in(&self, key: &Key) -> bool {
        matches!(key, Key::Thread(id)
            if self.dictating() && self.dictation.seat == Seat::Panel(id.clone()))
    }

    fn say_dictating(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let note = Notification::info("Finish dictating to close this box");
        window.push_notification(note.id::<crate::dictate::Dictation>(), cx);
    }

    fn focus_chat_box(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.input.clone();
        input.update(cx, |i, cx| i.focus(window, cx));
    }

    fn drop_pane(&mut self, key: &Key, window: &mut Window, cx: &mut Context<Self>) {
        let had_keys = self.keyboard_pane(window, cx).as_ref() == Some(key);
        let Some(at) = self.kids.panes.open.iter().position(|p| p.key == *key) else {
            return;
        };
        let view = self.kids.panes.open.remove(at).view;
        if self.kids.panes.arranged
            && let Some(dock) = self.kids.panes.dock.clone()
        {
            dock.update(cx, |area, cx| area.remove_panel(view, window, cx));
            self.kids.panes.tree = self.read_dock(cx);
        }
        if had_keys {
            self.focus_chat_box(window, cx);
        }
        self.after_close(window, cx);
    }

    /// The others share the room of a panel that went.
    fn after_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.kids.panes.open.is_empty() {
            self.kids.panes.arranged = false;
        }
        if !self.kids.panes.arranged {
            let tree = self.even(window);
            self.set_tree(tree, window, cx);
        }
        self.cram(window, cx);
        self.save_panes();
        self.load_kids(cx);
        cx.notify();
    }

    /// Whether the open chat stands this way, and nobody arranged it otherwise.
    fn arranges(&self, beside: bool) -> bool {
        !self.kids.panes.arranged && self.settings.panels_beside == beside
    }

    /// "As tabs" or "Side by side": this chat now, and from now on each that the user has not
    /// arranged.
    pub(crate) fn arrange_panes(
        &mut self,
        beside: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.panels_beside = beside;
        self.kids.panes.arranged = false;
        let tree = self.even(window);
        self.set_tree(tree, window, cx);
        // Else one that is enlarged would hide it.
        self.set_large(None, window, cx);
        self.cram(window, cx);
        self.save_panes();
        self.load_kids(cx);
    }

    /// While `locked`, nothing that is dragged can be dropped among the panels.
    pub(crate) fn lock_panes(&mut self, locked: bool, window: &mut Window, cx: &mut App) {
        let panes = &mut self.kids.panes;
        if panes.locked != locked
            && let Some(dock) = &panes.dock
        {
            panes.locked = locked;
            dock.update(cx, |area, cx| area.set_locked(locked, window, cx));
        }
    }

    /// F6 and Shift+F6 inside the tool: the next panel's box. False after the last one.
    pub(crate) fn step_pane(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tree) =
            (self.kids.panes.tree.as_ref()).filter(|_| self.in_sight(PanelTab::Thread))
        else {
            return false;
        };
        let all = tree.panes();
        let now = self.keyboard_pane(window, cx);
        let at = now.and_then(|k| all.iter().position(|p| *p == k));
        let next = match (at, forward) {
            (None, true) => Some(0),
            (None, false) => all.len().checked_sub(1),
            (Some(i), true) => Some(i + 1),
            (Some(i), false) => i.checked_sub(1),
        };
        let Some(key) = next.and_then(|i| all.get(i)).cloned() else {
            return false;
        };
        self.front_pane(&key, window, cx);
        self.focus_pane(&key, window, cx);
        cx.notify();
        true
    }

    pub(crate) fn focus_pane(&mut self, key: &Key, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.kids.panes.get(key) else {
            return;
        };
        let own = p.focus.clone();
        match key {
            Key::Thread(id) if let Some(b) = self.kids.boxes.get(id) => {
                let input = b.input.clone();
                input.update(cx, |i, cx| i.focus(window, cx));
            }
            _ => window.focus(&own, cx),
        }
    }

    /// The panel of the agent `from` shows `agent` now, a step of its own.
    pub(crate) fn helper_in_place(
        &mut self,
        from: u64,
        mut agent: helpers::Pane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (old, new) = (Key::Agent(from), Key::Agent(agent.n));
        let Some(p) = self.kids.panes.get_mut(&old) else {
            return;
        };
        if let Some(up) = p.agent.take() {
            agent.follows(up);
        }
        p.agent = Some(agent);
        p.key = new.clone();
        p.clear_rows();
        p.list.set_follow_mode(FollowMode::Tail);
        p.view.update(cx, |view, cx| {
            view.key = new.clone();
            cx.notify();
        });
        let renamed = |k: &Key| if *k == old { new.clone() } else { k.clone() };
        self.kids.panes.tree = self.kids.panes.tree.as_ref().map(|t| t.map(&renamed));
        self.show_agent_front(new.clone(), window, cx);
    }

    /// Shift+Escape: the panel with the keyboard fills the dock, or goes back.
    pub(crate) fn enlarge_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.keyboard_pane(window, cx);
        self.enlarge(key, window, cx);
    }

    /// The panel of `key` fills the dock; if one does, it goes back.
    fn enlarge(&mut self, key: Option<Key>, window: &mut Window, cx: &mut Context<Self>) {
        if self.zoomed(cx).is_some() {
            self.set_large(None, window, cx);
        } else if key.is_some() {
            self.kids.panes.last = key.clone();
            self.set_large(key, window, cx);
        }
        self.load_kids(cx);
        cx.notify();
    }

    fn save_panes(&mut self) {
        let Some(chat) = self.kids.panes.chat.clone() else {
            return;
        };
        let thread = |k: &Key| match k {
            Key::Thread(id) => Some(id.clone()),
            Key::Agent(_) => None,
        };
        let panes = &self.kids.panes;
        let open: Vec<ThreadId> = panes.open.iter().filter_map(|p| thread(&p.key)).collect();
        let tree = panes.tree.as_ref();
        let tree = tree.and_then(|t| t.keep(&|k| matches!(k, Key::Thread(_))));
        let tree = tree.map(|t| t.map(&|k| thread(k).expect("kept")));
        let arranged = panes.arranged;
        let seen = (self.threads.iter())
            .filter(|t| t.parent_id.as_ref() == Some(&chat))
            .map(|t| t.id.clone())
            .collect();
        let saved = Saved {
            chat: chat.clone(),
            arranged,
            open,
            seen,
            tree: serde_json::to_value(tree).unwrap_or_default(),
        };
        let all = &mut self.settings.thread_panels;
        all.retain(|s| s.chat != chat);
        all.insert(0, saved);
        all.truncate(KEPT);
        self.write_settings();
    }

    /// The panels are those of the open chat, and of threads that are still there.
    pub(crate) fn ensure_panes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.panes_stale() {
            self.restore_panes(window, cx);
        }
    }

    fn panes_stale(&self) -> bool {
        // Until the server said what threads there are.
        let known = self.selected_thread().is_some();
        known && self.kids.panes.chat != self.selected
    }

    fn gone_panes(&self) -> Vec<Key> {
        let there = |id: &ThreadId| self.threads.iter().any(|t| t.id == *id && !t.archived);
        let open = self.kids.panes.open.iter();
        open.filter(|p| !there(&p.thread))
            .map(|p| p.key.clone())
            .collect()
    }

    /// From a render: what has to change of the panels is done after it.
    pub(crate) fn sync_panes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let seen = self.panes_in_sight(cx);
        let load = seen != self.kids.panes.seen;
        let came: Vec<u64> = (seen.iter())
            .filter(|k| !self.kids.panes.seen.contains(k))
            .filter_map(|k| match k {
                Key::Agent(n) => Some(*n),
                Key::Thread(_) => None,
            })
            .collect();
        self.kids.panes.seen = seen;
        if load || self.panes_stale() || !self.gone_panes().is_empty() {
            cx.defer_at(window, move |app, window, cx| {
                app.ensure_panes(window, cx);
                for key in app.gone_panes() {
                    // Its thread is gone, and a recording for it with it.
                    if app.records_in(&key) {
                        app.drop_dictation(cx);
                        app.dictation.seat = Seat::Main;
                    }
                    app.drop_pane(&key, window, cx);
                }
                if load {
                    app.load_kids(cx);
                }
                for n in came {
                    app.helper_seen(n, cx);
                }
            });
        }
        for key in self.kids.panes.seen.clone() {
            if let Key::Thread(id) = key {
                self.sync_box(&Seat::Panel(id), window, cx);
            }
        }
    }

    fn restore_panes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.selected.clone() else {
            return;
        };
        let size = self.kids.panes.size;
        let (dock, locked) = (self.kids.panes.dock.take(), self.kids.panes.locked);
        let text = std::mem::take(&mut self.kids.panes.text);
        self.kids.panes = Panes {
            dock,
            size,
            text,
            locked,
            chat: Some(chat.clone()),
            ..Panes::default()
        };
        let ids = |of: Vec<(usize, &Thread)>| -> Vec<ThreadId> {
            of.into_iter().map(|(_, t)| t.id.clone()).collect()
        };
        let (below, listed) = (ids(self.threads_below()), ids(self.threads_listed()));
        // Those that open by themselves.
        let mut direct: Vec<&Thread> = (self.kid_threads().into_iter())
            .filter(|t| is_worker(t) && below.contains(&t.id))
            .collect();
        direct.sort_by_key(|t| t.created_at);
        let busy = |t: &&Thread| t.status != bunshn_protocol::ThreadStatus::Idle;
        let saved = self.settings.thread_panels.iter().find(|s| s.chat == chat);
        let (open, tree, arranged): (Vec<ThreadId>, Option<Node<ThreadId>>, bool) = match saved {
            Some(s) => {
                let mut open = s.open.clone();
                open.retain(|id| listed.contains(id));
                // Started while the chat was not on screen.
                let new = direct.iter().filter(|t| busy(t) && !s.seen.contains(&t.id));
                open.extend(new.map(|t| t.id.clone()));
                let tree = serde_json::from_value(s.tree.clone()).ok().flatten();
                (open, tree, s.arranged)
            }
            None => {
                let (w, h) = self.pane_room(window);
                let room = ((w / LEAST.0) as usize).max(1) * ((h / LEAST.1) as usize).max(1);
                // Behind a tab there is room for any.
                let room = if self.settings.panels_beside {
                    room
                } else {
                    usize::MAX
                };
                let open = direct.iter().copied().filter(busy).take(room);
                (open.map(|t| t.id.clone()).collect(), None, false)
            }
        };
        for id in &open {
            self.new_pane(Key::Thread(id.clone()), id.clone(), None, window, cx);
        }
        let tree = tree.and_then(|t| {
            let kept = t.keep(&|id| open.contains(id))?;
            Some(kept.map(&|id| Key::Thread(id.clone())))
        });
        match tree {
            Some(mut tree) if arranged => {
                self.kids.panes.arranged = true;
                // Those that the saved tree does not have.
                let has = tree.panes();
                let (w, h) = self.pane_room(window);
                for id in &open {
                    let key = Key::Thread(id.clone());
                    if !has.contains(&key) {
                        tree.place(key, w, h, &|k| self.over(k));
                    }
                }
                self.set_tree(Some(tree), window, cx);
            }
            tree => {
                // It still says which was in front.
                self.kids.panes.tree = tree;
                let tree = self.even(window);
                self.set_tree(tree, window, cx);
            }
        }
        self.cram(window, cx);
        if !self.kids.panes.open.is_empty() {
            self.settings.places.add(PanelTab::Thread);
        }
        // Also kept: that this chat was the last used.
        let kept = self.settings.thread_panels.iter().any(|s| s.chat == chat);
        if kept || !self.kids.panes.open.is_empty() {
            self.save_panes();
        }
    }

    /// Streamed text for the chat (`None`) or a panel: drawn at once after a quiet spell, else
    /// with what else comes within the frame.
    pub(crate) fn draw_text(&mut self, of: Option<Key>, cx: &mut Context<Self>) {
        let text = &mut self.kids.panes.text;
        match of {
            Some(key) => {
                text.panes.insert(key);
            }
            None => text.chat = true,
        }
        if text.pending {
            return;
        }
        let wait = text
            .at
            .map_or(Duration::ZERO, |at| TEXT_FRAME.saturating_sub(at.elapsed()));
        if wait.is_zero() {
            return self.flush_text(cx);
        }
        text.pending = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |app, cx| {
                app.kids.panes.text.pending = false;
                app.flush_text(cx);
            })
            .ok();
        })
        .detach();
    }

    fn flush_text(&mut self, cx: &mut Context<Self>) {
        let text = &mut self.kids.panes.text;
        text.at = Some(Instant::now());
        let chat = std::mem::take(&mut text.chat);
        let keys = std::mem::take(&mut text.panes);
        if chat {
            self.draw_chat(cx);
        }
        for p in self
            .kids
            .panes
            .open
            .iter()
            .filter(|p| keys.contains(&p.key))
        {
            p.view.update(cx, |_, cx| cx.notify());
        }
    }

    /// Each second: the time in a panel whose agent is at work goes on.
    pub(crate) fn count_panes(&self, cx: &mut Context<Self>) {
        for key in self.panes_in_sight(cx) {
            let counts = |p: &&Open| {
                let chat = || self.pane_chat(p);
                p.working || chat().is_some_and(|c| self.pane_helps(&c))
            };
            if let Some(p) = self.kids.panes.get(&key).filter(counts) {
                p.view.update(cx, |_, cx| cx.notify());
            }
        }
    }

    /// The Threads tab: the panels, each group with its row of tabs.
    pub(crate) fn render_threads_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let hears = cx.entity();
        let room = canvas(
            move |bounds, window, cx| {
                let size = (bounds.size.width.as_f32(), bounds.size.height.as_f32());
                let app = hears.clone();
                window.defer(cx, move |window, cx| {
                    app.update(cx, |app, cx| app.pane_room_is(size, window, cx));
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let empty = self.kids.panes.open.is_empty();
        // Without the dock: one that stands alone, or what stands there for none.
        let bare = |row: AnyElement, below: AnyElement| {
            let below = div().flex_1().min_h_0().child(below);
            let all = div().flex().flex_col().size_full().child(row).child(below);
            all.into_any_element()
        };
        let body = match &self.kids.panes.dock {
            Some(_) if let Some(one) = self.kids.panes.alone() => {
                let (keys, front) = self.row_of_pane(&one.key).unwrap_or_default();
                let row = self.render_pane_row(&keys, front, None, cx);
                bare(row, one.view.clone().into_any_element())
            }
            Some(dock) if !empty => dock.clone().into_any_element(),
            _ => {
                let none = div()
                    .p_4()
                    .text_size(px(text::MD))
                    .text_color(pal.muted_fg)
                    .child("No thread is open.");
                let row = self.render_pane_row(&[], 0, None, cx);
                bare(row, none.into_any_element())
            }
        };
        div()
            .relative()
            .size_full()
            .child(room)
            .child(body)
            .into_any_element()
    }

    /// The tabs of the row that has `key`, and which is in front. Of one that stands alone, where
    /// the arrangement has no room, all that are open.
    pub(crate) fn row_of_pane(&self, key: &Key) -> Option<(Vec<Key>, usize)> {
        let panes = &self.kids.panes;
        let tree = panes.tree.as_ref()?;
        let Some(one) = panes.alone() else {
            let (group, front) = tree.group(key)?;
            return Some((group.to_vec(), front));
        };
        let all = tree.panes();
        let front = all.iter().position(|k| *k == one.key)?;
        all.contains(key).then_some((all, front))
    }

    /// The user picks the tab of `key` in the list of its row. The keyboard stays where it is.
    pub(crate) fn pick_pane(&mut self, key: &Key, window: &mut Window, cx: &mut Context<Self>) {
        self.front_pane(key, window, cx);
        self.save_panes();
        self.load_kids(cx);
        cx.notify();
    }

    /// The row above a group of panels, or above one that stands alone: the tabs, "+", and at the
    /// right what is for the one in front.
    fn render_pane_row(
        &self,
        keys: &[Key],
        front: usize,
        group: Option<&TabGroupContext>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (pal, app) = (palette(cx), cx.entity());
        let mut all = Vec::new();
        for (ix, key) in keys.iter().enumerate() {
            let (mark, name) = self.pane_heading(key, cx);
            let its = tabs::Tab {
                id: key.name(),
                name: name.clone(),
                mark,
                named: true,
                on: ix == front,
                dot: ix != front && self.pane_dot(key),
                unsent: matches!(key, Key::Thread(id) if self.has_unsent(id, cx)),
                compact: false,
            };
            let of = its.of(false);
            let (picks, closes, used) = (group.cloned(), key.clone(), key.clone());
            let mut tab = tabs::tab(
                its,
                move |app, window, cx| match &picks {
                    Some(group) => {
                        app.kids.panes.last = Some(used.clone());
                        group.select_tab(ix, window, cx);
                    }
                    None => app.pick_pane(&used, window, cx),
                },
                move |app, window, cx| app.close_pane(&closes, window, cx),
                &pal,
                cx,
            );
            let drag = group.filter(|g| g.is_draggable());
            if let Some(drag) = drag.and_then(|g| g.drag_panel(ix, cx)) {
                let (app, key) = (app.clone(), key.clone());
                tab = tab.on_drag(drag, move |_, _, _, cx| {
                    cx.stop_propagation();
                    let (app, key, name) = (app.clone(), key.clone(), name.clone());
                    cx.new(|_| tabs::Ghost {
                        name,
                        mark: Box::new(move |cx| app.read(cx).pane_heading(&key, cx).0),
                    })
                });
            }
            if let Some(group) = group.filter(|g| g.is_droppable()).cloned() {
                tab = tab
                    .drag_over::<DragPanel>(move |s, _, _, _| s.bg(tabs::taking(&pal)))
                    .on_drop(move |drag: &DragPanel, window, cx| {
                        cx.stop_propagation();
                        group.drop_panel(drag.clone(), Some(ix), true, window, cx);
                    });
            }
            all.push((of, tab));
        }
        let tree = self.kids.panes.tree.as_ref();
        let large = group.is_some_and(|g| g.is_zoomed());
        // Said once: above the first panel, or the one that fills the room.
        let first = group.is_none()
            || large
            || tree.and_then(|t| t.panes().into_iter().next()).as_ref() == keys.first();
        let rows = self.menu_rows();
        let says = active(rows.needs, rows.working).filter(|_| first);
        let (menu, here) = (app.clone(), keys.to_vec());
        let plus = tabs::plus("threads-menu", "Open a thread")
            .when_some(says, |b, says| b.label(says))
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |m, window, cx| {
                Self::threads_menu(&menu, &here, m, window, cx)
            });
        let used = keys.get(front);
        // With nothing beside it, it fills the room already.
        let more_groups = tree.is_some_and(|t| t.groups().len() > 1);
        let enlarge = used.filter(|_| group.is_some() && (large || more_groups));
        let enlarge = enlarge.cloned().map(|key| {
            tabs::enlarge("max-pane", large).on_click(
                cx.listener(move |app, _, window, cx| app.enlarge(Some(key.clone()), window, cx)),
            )
        });
        let more = used.and_then(|key| match key {
            Key::Thread(id) => Some(id.clone()),
            Key::Agent(_) => None,
        });
        let more = more.map(|id| {
            Button::new("pane-more")
                .debug_selector(|| "pane-more".into())
                .icon(icon("ellipsis"))
                .ghost()
                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                    menus::panel_menu(&app, &id, menu, cx)
                })
        });
        let plus = div().flex_none().child(plus);
        let strip = match used {
            Some(key) => {
                let others = self.more_tabs(TabOf::Pane(key.clone()), cx);
                tab_row(all, plus, others).into_any_element()
            }
            None => plus.into_any_element(),
        };
        tabs::row("pane-row", &pal)
            .when_some(group.filter(|g| g.is_droppable()).cloned(), |d, group| {
                d.drag_over::<DragPanel>(move |s, _, _, _| s.bg(tabs::taking(&pal)))
                    .on_drop(move |drag: &DragPanel, window, cx| {
                        // One of its own goes to the end: the dock leaves it without a place.
                        let own = drag.source() == group.node();
                        let end = own.then(|| group.panels().len() - 1);
                        group.drop_panel(drag.clone(), end, true, window, cx);
                    })
            })
            .child(strip)
            .child(div().flex_1())
            .child(tabs::right().children(enlarge).children(more))
            .into_any_element()
    }

    /// "+" of a row: the threads but for those of its tabs, which are `here`.
    fn threads_menu(
        app: &Entity<Self>,
        here: &[Key],
        menu: gpui_kit::component::menu::PopupMenu,
        window: &mut Window,
        cx: &mut Context<gpui_kit::component::menu::PopupMenu>,
    ) -> gpui_kit::component::menu::PopupMenu {
        let its = app.read(cx);
        let now = crate::timeline::now_ms();
        let rows = its.menu_rows();
        let helpers = its.helpers_here();
        let (its_chat, held) = (its.selected.clone(), its.dictating_main());
        let mut menu = menu.min_w(px(260.)).max_h(px(480.)).scrollable(true);
        if rows.shown.is_empty() {
            menu = menu.item(PopupMenuItem::label("Nothing working or recently finished"));
        }
        // Of those above a thread, which are left out: it does not stand in under another.
        let mut above: Vec<bool> = Vec::new();
        for (depth, t) in rows.shown {
            above.truncate(depth);
            let depth = above.iter().filter(|out| !**out).count();
            above.push(here.contains(&Key::Thread(t.id.clone())));
            if above.last() == Some(&false) {
                menu = menu.item(its.menu_row(app, depth, t, now, cx));
            }
        }
        if !rows.finished.is_empty() {
            let label = format!("Finished ({})", rows.finished.len());
            let app = app.clone();
            menu = menu.submenu(label, window, cx, move |mut menu, _, cx| {
                menu = menu.min_w(px(260.)).max_h(px(480.)).scrollable(true);
                let its = app.read(cx);
                for t in its.menu_rows().finished {
                    menu = menu.item(its.menu_row(&app, 0, t, now, cx));
                }
                menu
            });
        }
        if !helpers.is_empty() {
            let (label, app) = (format!("Helpers ({})", helpers.len()), app.clone());
            menu = menu.submenu(label, window, cx, move |mut menu, _, _| {
                menu = menu.min_w(px(260.)).max_h(px(480.)).scrollable(true);
                for (under, call, title) in helpers.clone() {
                    let app = app.clone();
                    let item = PopupMenuItem::new(title).on_click(move |_, window, cx| {
                        app.update(cx, |app, cx| {
                            app.open_helper(under.clone(), call.clone(), window, cx)
                        });
                    });
                    menu = menu.item(item);
                }
                menu
            });
        }
        let way = |label: &'static str, beside: bool| {
            let now = app.read(cx).arranges(beside);
            let app = app.clone();
            PopupMenuItem::new(label)
                .checked(now)
                .on_click(move |_, window, cx| {
                    app.update(cx, |app, cx| app.arrange_panes(beside, window, cx));
                })
        };
        if let Some(id) = its_chat {
            let new = menus::entry(
                app,
                "New sub-thread",
                "list-tree",
                move |app, window, cx| {
                    app.child_draft(ChildOf::Spawn(id.clone()), None, window, cx)
                },
            );
            menu = menu.separator().item(new.disabled(held));
        }
        menu.separator()
            .item(way("As tabs", false))
            .item(way("Side by side", true))
    }

    /// The menu's rows: threads that need the user, then working ones, then the rest with the
    /// newest activity first, each with those under it. Of the finished ones only the last 5 and
    /// those with a panel show; the settled and the older ones are behind one row.
    pub(crate) fn menu_rows(&self) -> MenuRows<'_> {
        let below = self.threads_listed();
        let mut idle: Vec<&Thread> = (below.iter().map(|(_, t)| *t))
            .filter(|t| Filter::Idle.matches(t))
            .collect();
        idle.sort_by_key(|t| Reverse(t.updated_at));
        let recent: HashSet<&ThreadId> = idle.iter().take(5).map(|t| &t.id).collect();
        let mut rows = MenuRows::default();
        // From the last up, so that what is under a thread is done before it.
        let mut trees: Vec<Tree> = Vec::new();
        for (depth, t) in below.into_iter().rev() {
            let from = trees
                .iter()
                .rposition(|x| x.0 <= depth)
                .map_or(0, |i| i + 1);
            let mut under = trees.split_off(from);
            under.sort_by_key(|x| x.1);
            let rank = if Filter::NeedsYou.matches(t) {
                rows.needs += 1;
                0
            } else if Filter::Working.matches(t) {
                rows.working += 1;
                1
            } else {
                2
            };
            let keep = rank < 2 || recent.contains(&t.id) || self.kids.panes.has(&t.id);
            if !keep && under.is_empty() {
                rows.finished.push(t);
                continue;
            }
            let own = (rank, Reverse(t.updated_at));
            let place = under.iter().map(|x| x.1).fold(own, Ord::min);
            let mut tree = vec![(depth, t)];
            tree.extend(under.into_iter().flat_map(|x| x.2));
            trees.push((depth, place, tree));
        }
        trees.sort_by_key(|x| x.1);
        rows.shown = trees.into_iter().flat_map(|x| x.2).collect();
        rows.finished.sort_by_key(|t| Reverse(t.updated_at));
        rows
    }

    fn menu_row(
        &self,
        app: &Entity<Self>,
        depth: usize,
        t: &Thread,
        now: i64,
        cx: &App,
    ) -> PopupMenuItem {
        let w = self.thread_worker(t);
        let (title, time, read) = (t.title.clone(), w.time(now), t.unread_at.is_none());
        let (state, id, app) = (w.state, t.id.clone(), app.clone());
        let shown = self.kids.panes.has(&t.id);
        let unsent = self.has_unsent(&t.id, cx);
        PopupMenuItem::element(move |_, cx| {
            let pal = palette(cx);
            div()
                .flex()
                .flex_1()
                .items_center()
                .gap(px(8.))
                .pl(px(depth as f32 * 14.))
                .child(crate::workers::state_mark(state, read, &pal))
                .child(div().max_w(px(240.)).truncate().child(title.clone()))
                .children(unsent.then(|| {
                    icon("pencil")
                        .with_size(gpui_kit::component::Size::Size(px(crate::theme::glyph::SM)))
                        .text_color(pal.muted_fg)
                }))
                .child(div().flex_1())
                .child(
                    div()
                        .text_size(px(text::SM))
                        .text_color(pal.muted_fg)
                        .child(time.clone()),
                )
        })
        .checked(shown)
        .on_click(move |_, window, cx| {
            app.update(cx, |app, cx| app.open_kid_panel(id.clone(), window, cx));
        })
    }

    /// A panel: its thread's chat, then a box to message it. Of an agent, its steps alone.
    fn render_pane(
        &mut self,
        key: &Key,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.sync_pane(key);
        let Some(p) = self.kids.panes.get(key) else {
            return div().into_any_element();
        };
        let (thread, list) = (p.thread.clone(), p.list.clone());
        let cards = p.cards.clone();
        let width = match p.width {
            0. => self.panel_w,
            w => w,
        };
        let pal = palette(cx);
        let agent = p.agent.as_ref();
        let earlier = match agent {
            Some(a) if a.open.cut => Some("Earlier steps are not kept"),
            // Else it looks as if the setting were not followed.
            Some(_) => (p.steps_only && self.settings.chat_detail != ChatDetail::ShowAll)
                .then_some("It gave no reply: these are its steps"),
            None => {
                let more = self.kids.tl.get(&thread).is_some_and(|tl| tl.more);
                more.then_some("Earlier messages are in the sub-thread")
            }
        };
        let read_only = agent.is_some();
        let seat = Seat::Panel(thread.clone());
        let to = MessageTo::Thread(thread.clone());
        let view = (!read_only).then(|| self.cview_of(&seat)).flatten();
        if view.is_some() {
            // One line, unless it is the one in use or holds something.
            let full = self.keyboard_pane(window, cx).as_ref() == Some(key)
                || self.pick.open.is_some() && self.pick.seat == seat
                || !self.typed(&to, cx).is_empty()
                || self.has_attached(&to)
                || !self.review.of(&to).is_empty()
                || self.dictating() && self.dictation.seat == seat;
            if let Some(b) = self.msg_box_mut(&seat) {
                b.slim = !full;
            }
        }
        let used = key.clone();
        let wide = key.clone();
        let hears = cx.entity();
        let measure = canvas(
            move |bounds, window, cx| {
                let width = bounds.size.width.as_f32();
                let (app, key) = (hears.clone(), wide.clone());
                window.defer(cx, move |_, cx| {
                    app.update(cx, |app, cx| {
                        if let Some(p) = app.kids.panes.get_mut(&key)
                            && p.width != width
                        {
                            p.width = width;
                            p.list.remeasure();
                            p.view.update(cx, |_, cx| cx.notify());
                        }
                    });
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let rows = key.clone();
        let waits = !read_only
            && (self.kids.tl.get(&thread)).is_some_and(|tl| tl.first_approval().is_some());
        let watch = self.watch_cards(&cards, &list, waits, cx);
        let signed_out = self.render_signed_out(&seat, cx);
        let composer = view.map(|v| self.render_composer(&v, &seat, width, cx));
        let editor = (!read_only)
            .then(|| self.render_comment_editor(&to, cx))
            .flatten();
        let id = crate::timeline::hash(&thread.0) as usize;
        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .track_focus(focus)
            .capture_any_mouse_down(cx.listener(move |app, _, _, _| {
                app.kids.panes.last = Some(used.clone());
            }))
            .child(measure)
            .when_some(earlier, |d, earlier| {
                d.child(
                    div()
                        .flex_none()
                        .px_4()
                        .pt_3()
                        .text_size(px(text::SM))
                        .text_color(pal.muted_fg)
                        .child(earlier),
                )
            })
            .child(
                div()
                    .id(("kid-chat", id))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    // What moves then moves as the user wants.
                    .on_scroll(move |_, _, _| cards.borrow_mut().scrolled = true)
                    .child(
                        gpui_kit::list(
                            list,
                            cx.processor(move |app: &mut Self, ix: usize, _, cx| {
                                app.render_kid_row(&rows, ix, cx)
                            }),
                        )
                        .flex_1()
                        .min_h_0()
                        .pt_4()
                        .pb_2(),
                    )
                    .child(watch),
            )
            // An agent takes no messages.
            .when(read_only, |d| {
                d.child(
                    div()
                        .debug_selector(|| "kid-read-only".into())
                        .flex_none()
                        .px_4()
                        .py_3()
                        .text_size(px(text::SM))
                        .text_color(pal.muted_fg)
                        .child("Read only"),
                )
            })
            .children(signed_out.map(|line| div().flex_none().px_3().child(line)))
            .when_some(composer, |d, composer| {
                d.child(
                    div()
                        // Its buttons and popups are not the other boxes'.
                        .id(("kid-composer", id))
                        .debug_selector(|| "kid-box".into())
                        .flex_none()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .p_3()
                        .children(editor)
                        .child(composer),
                )
            })
            .into_any_element()
    }
}

/// The user dragged a divider.
fn sizes_differ(a: &Node<Key>, b: &Node<Key>) -> bool {
    let (Node::Split { parts: a, .. }, Node::Split { parts: b, .. }) = (a, b) else {
        return false;
    };
    a.iter().zip(b).any(|((x, a), (y, b))| {
        let apart = match (x, y) {
            (Some(x), Some(y)) => (x - y).abs() > 1.,
            (x, y) => x.is_some() != y.is_some(),
        };
        apart || sizes_differ(a, b)
    })
}

#[cfg(test)]
mod tests;
