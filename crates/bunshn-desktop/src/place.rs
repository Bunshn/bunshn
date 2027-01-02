//! Where each tool is: in the groups beside the chat or under it, in a window, or closed. Only the
//! rules, no drawing: every other module asks here.

use std::collections::HashMap;

use bunshn_client::layout::Edge;
use serde::{Deserialize, Serialize};

use crate::places_grid::Node;
use crate::settings::PanelTab;

/// Where tools open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Opens {
    #[default]
    Dock,
    /// All in one window, with tabs.
    Tabs,
    /// Each in a window of its own.
    Windows,
}

impl Opens {
    pub const ALL: [Self; 3] = [Self::Dock, Self::Tabs, Self::Windows];

    fn is_dock(&self) -> bool {
        *self == Self::Dock
    }
}

/// What tools stand in. All but the first two are windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Strip {
    /// The groups beside the chat.
    Dock,
    /// The groups under the chat.
    Below,
    /// The window with tabs.
    Tabs,
    /// The window of one tool.
    Own(PanelTab),
}

impl Strip {
    /// Not a window.
    pub fn is_main(self) -> bool {
        matches!(self, Self::Dock | Self::Below)
    }
}

/// Where the user or an agent moves a tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spot {
    Beside,
    Below,
    Window,
    /// A tab in the group of this tool.
    With(PanelTab),
    /// A new group at the edge of this tool's.
    Split(Edge, PanelTab),
}

/// What is in front of a strip once a tool has left it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Left {
    /// The same as before: the tool was behind.
    Same,
    /// This one now.
    Front(PanelTab),
    /// It was the last: the strip is off the screen.
    Nothing,
}

/// One row of tabs, in order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Tabs {
    #[serde(rename = "panel_tab")]
    front: PanelTab,
    #[serde(rename = "panel_tabs")]
    all: Vec<PanelTab>,
}

impl Default for Tabs {
    fn default() -> Self {
        Self::of(&[])
    }
}

impl Tabs {
    /// With the first in front.
    fn of(all: &[PanelTab]) -> Self {
        Self {
            front: all.first().copied().unwrap_or_default(),
            all: all.to_vec(),
        }
    }

    fn add(&mut self, tool: PanelTab) {
        if self.all.is_empty() {
            self.front = tool;
        }
        if !self.all.contains(&tool) {
            self.all.push(tool);
        }
    }

    fn bring(&mut self, tool: PanelTab) {
        self.add(tool);
        self.front = tool;
    }

    /// The one on screen: a front tab that closed as the last one is not.
    fn shown(&self) -> PanelTab {
        let there = self.all.contains(&self.front).then_some(self.front);
        there.or(self.all.first().copied()).unwrap_or_default()
    }

    /// The one before a front tab that goes takes its place, or else the one after it.
    fn next_after(&self, tool: PanelTab) -> Option<PanelTab> {
        let i = self.all.iter().position(|&t| t == tool)?;
        let next = if i == 0 { 1 } else { i - 1 };
        let next = self.all.get(next).copied();
        next.filter(|_| self.front == tool)
    }

    fn remove(&mut self, tool: PanelTab) -> Option<Left> {
        let i = self.all.iter().position(|&t| t == tool)?;
        let next = self.next_after(tool);
        self.all.remove(i);
        Some(match next {
            Some(next) => {
                self.front = next;
                Left::Front(next)
            }
            None if self.all.is_empty() => Left::Nothing,
            None => Left::Same,
        })
    }
}

/// The groups on one side of the chat.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
struct Area {
    /// On screen. Hidden, it keeps its tools.
    open: bool,
    /// The tool used last.
    last: PanelTab,
    tree: Option<Node<PanelTab>>,
}

impl Area {
    fn all(&self) -> Vec<PanelTab> {
        self.tree.as_ref().map(Node::panes).unwrap_or_default()
    }

    fn has(&self, tool: PanelTab) -> bool {
        self.tree.as_ref().is_some_and(|t| t.group(&tool).is_some())
    }

    /// The tool in front of each group.
    fn fronts(&self) -> Vec<PanelTab> {
        let groups = self.tree.iter().flat_map(Node::groups);
        groups.map(|(all, front)| all[front]).collect()
    }

    /// The front of the group used last. An empty one stands for the first tool of the menu.
    fn shown(&self) -> PanelTab {
        let group = self.tree.as_ref().and_then(|t| t.group(&self.last));
        let front = group.map(|(all, front)| all[front]);
        front.or(self.fronts().first().copied()).unwrap_or_default()
    }

    fn add(&mut self, tool: PanelTab) {
        let with = self.shown();
        match &mut self.tree {
            Some(tree) if tree.group(&tool).is_none() => {
                tree.join(&with, tool, false);
            }
            Some(_) => {}
            None => {
                self.tree = Some(Node::one(tool));
                self.last = tool;
            }
        }
    }

    fn bring(&mut self, tool: PanelTab) {
        self.add(tool);
        if let Some(tree) = &mut self.tree {
            tree.bring(&tool);
        }
        self.last = tool;
    }

    /// The one before a front tab that goes takes its place, or else the one after it.
    fn next_after(&self, tool: PanelTab) -> Option<PanelTab> {
        let (all, front) = self.tree.as_ref()?.group(&tool)?;
        let i = all.iter().position(|&t| t == tool)?;
        let next = all.get(if i == 0 { 1 } else { i - 1 }).copied();
        next.filter(|_| front == i)
    }

    fn remove(&mut self, tool: PanelTab) -> Option<Left> {
        let next = self.next_after(tool);
        let tree = self.tree.as_mut().filter(|t| t.group(&tool).is_some())?;
        if let Some(next) = next {
            tree.bring(&next);
        }
        self.tree = tree.without(&tool);
        if self.last == tool {
            self.last = next.unwrap_or_else(|| self.shown());
        }
        Some(match next {
            _ if self.tree.is_none() => Left::Nothing,
            Some(next) => Left::Front(next),
            None => Left::Same,
        })
    }
}

/// How often each tool was opened, closed or moved: an undo leaves alone what somebody has changed
/// since. Two arrangements are the same whatever it says.
#[derive(Debug, Clone, Default)]
struct Moved(HashMap<PanelTab, u64>);

impl PartialEq for Moved {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// What [`Places::as_before`] changed: where the Terminal was, and the chat's panel.
#[derive(Debug, Clone, Copy)]
pub struct Before {
    /// Where it was open, if not under the chat already.
    was: Option<Strip>,
    under: bool,
    side_stays: bool,
}

/// Where every open tool is. A tool is in one place only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "Saved", into = "Saved")]
pub struct Places {
    dock: Area,
    below: Area,
    opens: Opens,
    /// The window with tabs, while it is there.
    tabs: Option<Tabs>,
    /// The tools with a window of their own.
    own: Vec<PanelTab>,
    /// The tools that open under the chat, where they were last.
    under: Vec<PanelTab>,
    /// The chat's panel stands among the tools, as the Session tab did, also where the chat's
    /// margin has room: from "As before" until the user closes its tab.
    pub side_stays: bool,
    moved: Moved,
}

impl Default for Places {
    fn default() -> Self {
        Saved::default().into()
    }
}

/// The file. The first six are what it always had, and all that an older version reads: one row of
/// tabs, without the Terminal. `groups` has the rest, and is there only when there is more.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    details_open: bool,
    #[serde(flatten)]
    dock: Tabs,
    #[serde(rename = "tools_open_in", skip_serializing_if = "Opens::is_dock")]
    opens: Opens,
    #[serde(rename = "tools_window", skip_serializing_if = "Option::is_none")]
    tabs: Option<Tabs>,
    #[serde(rename = "own_windows", skip_serializing_if = "Vec::is_empty")]
    own: Vec<PanelTab>,
    /// Read apart, so that one that cannot be read costs only itself.
    #[serde(
        rename = "tool_groups",
        skip_serializing_if = "serde_json::Value::is_null"
    )]
    groups: serde_json::Value,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    side_stays: bool,
}

#[derive(Serialize, Deserialize)]
struct Groups {
    beside: Area,
    below: Area,
    window: Option<Tabs>,
    own: Vec<PanelTab>,
    under: Vec<PanelTab>,
}

impl From<Saved> for Places {
    fn from(s: Saved) -> Self {
        let groups = match serde_json::from_value::<Groups>(s.groups) {
            Ok(groups) => groups,
            Err(_) => Groups {
                beside: Area {
                    open: s.details_open,
                    last: s.dock.front,
                    tree: (!s.dock.all.is_empty()).then(|| {
                        let front = s.dock.all.iter().position(|t| *t == s.dock.front);
                        Node::Tabs {
                            panes: s.dock.all,
                            front: front.unwrap_or(0),
                        }
                    }),
                },
                below: Area::default(),
                window: s.tabs,
                own: s.own,
                under: Vec::new(),
            },
        };
        Self {
            dock: groups.beside,
            below: groups.below,
            opens: s.opens,
            tabs: groups.window,
            own: groups.own,
            under: groups.under,
            side_stays: s.side_stays,
            moved: Moved::default(),
        }
    }
}

impl From<Places> for Saved {
    fn from(p: Places) -> Self {
        let old = |t: &PanelTab| *t != PanelTab::Terminal;
        let plain = match &p.dock.tree {
            Some(Node::Split { .. }) => false,
            Some(Node::Tabs { panes, .. }) => panes.iter().all(old),
            None => true,
        } && p.below.tree.is_none()
            && p.under.is_empty()
            && p.tabs.iter().flat_map(|t| &t.all).chain(&p.own).all(old);
        let all = |tools: &[PanelTab]| tools.iter().copied().filter(old).collect::<Vec<_>>();
        let tabs = |front: PanelTab, tools: &[PanelTab]| {
            let all = all(tools);
            let there = old(&front).then_some(front);
            let front = there.or(all.first().copied()).unwrap_or_default();
            Tabs { front, all }
        };
        let last = match &p.dock.tree {
            Some(_) => p.dock.shown(),
            None => p.dock.last,
        };
        let dock = tabs(last, &p.dock.all());
        let window = p.tabs.as_ref().map(|t| tabs(t.front, &t.all));
        Self {
            details_open: p.dock.open && (plain || !dock.all.is_empty()),
            dock,
            opens: p.opens,
            tabs: window.filter(|t| !t.all.is_empty()),
            own: all(&p.own),
            side_stays: p.side_stays,
            groups: match plain {
                true => serde_json::Value::Null,
                false => serde_json::to_value(Groups {
                    beside: p.dock,
                    below: p.below,
                    window: p.tabs,
                    own: p.own,
                    under: p.under,
                })
                .unwrap_or_default(),
            },
        }
    }
}

impl Places {
    /// The dock is open with `tabs`, the first in front.
    #[cfg(test)]
    pub fn docked(tabs: &[PanelTab]) -> Self {
        let mut p = Self::default();
        p.dock.tree = (!tabs.is_empty()).then(|| Node::Tabs {
            panes: tabs.to_vec(),
            front: 0,
        });
        p.dock.last = tabs.first().copied().unwrap_or_default();
        p.dock.open = true;
        p
    }

    fn area(&self, strip: Strip) -> Option<&Area> {
        match strip {
            Strip::Dock => Some(&self.dock),
            Strip::Below => Some(&self.below),
            Strip::Tabs | Strip::Own(_) => None,
        }
    }

    fn area_mut(&mut self, strip: Strip) -> Option<&mut Area> {
        match strip {
            Strip::Dock => Some(&mut self.dock),
            Strip::Below => Some(&mut self.below),
            Strip::Tabs | Strip::Own(_) => None,
        }
    }

    /// After a start: tools that show something of one session are gone, and each tool is in one
    /// place, whatever the file says.
    /// True if the Code tab was open, which is a list of Files now.
    pub fn restore(&mut self) -> bool {
        self.tidy();
        self.code_to_files()
    }

    fn code_to_files(&mut self) -> bool {
        use PanelTab::{Code, Files};
        let now = |t: &PanelTab| if *t == Code { Files } else { *t };
        let was = self.place(Code);
        let shown = was.is_some() && self.on_show(Code);
        if was.is_some() && self.place(Files).is_some() {
            self.close(Code);
            if let Some(strip) = self.place(Files).filter(|_| shown) {
                self.put(Files, strip);
            }
        }
        for area in [&mut self.dock, &mut self.below] {
            area.last = now(&area.last);
            area.tree = area.tree.as_ref().map(|t| t.map(&now));
        }
        if let Some(tabs) = &mut self.tabs {
            tabs.front = now(&tabs.front);
            tabs.all = tabs.all.iter().map(now).collect();
        }
        self.own = self.own.iter().map(now).collect();
        if self.under.contains(&Code) {
            self.under.retain(|t| !matches!(t, Code | Files));
            if was == Some(Strip::Below) && self.place(Files) == Some(Strip::Below) {
                self.under.push(Files);
            }
        }
        was.is_some()
    }

    fn tidy(&mut self) {
        let gone = |t: PanelTab| {
            use PanelTab::{Activity, Automations, Handoff, Log, Preview};
            // Automations and Observability have pages now; a file from before may still name
            // their tabs.
            matches!(t, Preview | Handoff | Log | Automations | Activity)
        };
        let mut out: Vec<PanelTab> = Vec::new();
        let mut keep = |t: &PanelTab| {
            let new = Self::can_leave(*t) && !out.contains(t);
            new.then(|| out.push(*t)).is_some()
        };
        self.own.retain(&mut keep);
        if let Some(tabs) = &mut self.tabs {
            tabs.all.retain(&mut keep);
            tabs.front = tabs.shown();
        }
        self.tabs.take_if(|t| t.all.is_empty());
        let there = std::cell::RefCell::new(out);
        let once = |t: &PanelTab| {
            let mut there = there.borrow_mut();
            let new = !gone(*t) && !there.contains(t);
            new.then(|| there.push(*t)).is_some()
        };
        let moved = there.borrow().contains(&self.dock.last);
        for area in [&mut self.dock, &mut self.below] {
            area.tree = area.tree.take().filter(Node::sound);
            area.tree = area.tree.take().and_then(|t| t.keep(&once));
        }
        self.below.open &= self.below.tree.is_some();
        if self.dock.tree.is_none() && (moved || !self.dock.open) {
            // The last one closed, or went out.
            self.dock.open = false;
            return;
        }
        let elsewhere = self.below.has(self.dock.last);
        if gone(self.dock.last) || moved || elsewhere {
            self.dock.last = self.dock.all().first().copied().unwrap_or_default();
        }
        // The one used last is always in the strip.
        if !self.dock.has(self.dock.last) && !self.below.has(self.dock.last) {
            self.dock.bring(self.dock.last);
        }
    }

    /// The strip that `tool` is in, also a hidden one. None: it is closed.
    pub fn place(&self, tool: PanelTab) -> Option<Strip> {
        if self.own.contains(&tool) {
            Some(Strip::Own(tool))
        } else if self.tabs.as_ref().is_some_and(|t| t.all.contains(&tool)) {
            Some(Strip::Tabs)
        } else if self.below.has(tool) {
            Some(Strip::Below)
        } else {
            self.dock.has(tool).then_some(Strip::Dock)
        }
    }

    /// `tool` is beside the chat or under it, maybe hidden.
    pub fn is_docked(&self, tool: PanelTab) -> bool {
        self.place(tool).is_some_and(Strip::is_main)
    }

    pub fn tabs(&self, strip: Strip) -> Vec<PanelTab> {
        match strip {
            Strip::Dock => self.dock.all(),
            Strip::Below => self.below.all(),
            Strip::Tabs => self.tabs.as_ref().map_or(Vec::new(), |t| t.all.clone()),
            Strip::Own(tool) => self.own.iter().filter(|t| **t == tool).copied().collect(),
        }
    }

    /// The groups of a strip that is no window.
    pub fn tree(&self, strip: Strip) -> Option<&Node<PanelTab>> {
        self.area(strip)?.tree.as_ref()
    }

    /// The tab in front; of several groups, that of the one used last. A dock without tabs has
    /// the first tool of the menu.
    pub fn front(&self, strip: Strip) -> PanelTab {
        match strip {
            Strip::Dock => self.dock.shown(),
            Strip::Below => self.below.shown(),
            Strip::Tabs => self.tabs.as_ref().map(Tabs::shown).unwrap_or_default(),
            Strip::Own(tool) => tool,
        }
    }

    pub fn dock_open(&self) -> bool {
        self.dock.open
    }

    /// Hiding the dock closes none of its tools.
    pub fn show_dock(&mut self, open: bool) {
        self.dock.open = open;
    }

    /// The same for either side of the chat.
    pub fn is_shown(&self, strip: Strip) -> bool {
        self.area(strip).is_none_or(|a| a.open)
    }

    pub fn show(&mut self, strip: Strip, open: bool) {
        if let Some(area) = self.area_mut(strip) {
            area.open = open;
        }
    }

    /// `tool` is in front of its group, and that is not hidden.
    pub fn on_show(&self, tool: PanelTab) -> bool {
        self.in_sight(tool, true)
    }

    /// The same, where the groups may be out of sight together with the `chat`.
    pub fn in_sight(&self, tool: PanelTab, chat: bool) -> bool {
        let front = |a: &Area| a.open && a.fronts().contains(&tool);
        self.own.contains(&tool)
            || self.tabs.as_ref().is_some_and(|t| t.front == tool)
            || chat && (front(&self.dock) || front(&self.below))
            // An empty dock has the first tool of the menu.
            || chat && self.dock.open && self.dock.tree.is_none() && tool == PanelTab::default()
    }

    /// Any tool is on show.
    #[cfg(test)]
    pub fn any_on_show(&self) -> bool {
        self.dock.open || self.below.open || self.tabs.is_some() || !self.own.is_empty()
    }

    /// `tool` has a tab or a window that the user can see. Hidden ones do not count.
    pub fn is_open(&self, tool: PanelTab) -> bool {
        self.place(tool).is_some_and(|s| self.is_shown(s))
    }

    /// A tab for `tool` beside the chat, if it has none: nothing comes to the front and a hidden
    /// panel stays hidden.
    pub fn add(&mut self, tool: PanelTab) {
        if self.place(tool).is_none() {
            self.dock.add(tool);
        }
    }

    /// A group's front tab had nothing to show and another stood in: that one stays, whatever the
    /// front tab has from now on.
    pub fn stay_off(&mut self, tool: PanelTab) {
        let Some(strip) = self.place(tool).filter(|s| s.is_main()) else {
            return;
        };
        let area = self.area_mut(strip).expect("no window");
        match area.next_after(tool) {
            Some(next) => {
                if let Some(tree) = &mut area.tree {
                    tree.bring(&next);
                }
                if area.last == tool {
                    area.last = next;
                }
            }
            // Alone in its group: what the user sees of a hidden group does not come by itself.
            None if area.fronts().contains(&tool) => {
                if area.all().len() == 1 {
                    area.open = false;
                } else {
                    area.remove(tool);
                    let with = area.shown();
                    if let Some(tree) = &mut area.tree {
                        tree.join(&with, tool, false);
                    }
                }
            }
            None => {}
        }
    }

    /// The old places, where the new layout can have them: the Terminal under the chat, and
    /// the chat's panel among the tools, where the Session tab was. The tools beside the chat came
    /// along as they were.
    pub fn as_before(&mut self) -> Before {
        use PanelTab::Terminal;
        let before = Before {
            was: self.place(Terminal).filter(|s| *s != Strip::Below),
            under: self.under.contains(&Terminal),
            side_stays: self.side_stays,
        };
        if before.was.is_some() {
            // It may always go there.
            let _ = self.arrange(Terminal, Spot::Below);
        } else if !before.under {
            self.under.push(Terminal);
        }
        self.side_stays = true;
        before
    }

    /// Takes [`Self::as_before`] back. What the user moved since stays.
    pub fn back_from(&mut self, before: Before) {
        use PanelTab::Terminal;
        self.side_stays &= before.side_stays;
        let moved_it = before.was.is_some() || !before.under;
        let below = moved_it && self.place(Terminal) == Some(Strip::Below);
        if !before.under {
            self.under.retain(|t| *t != Terminal);
        }
        if below {
            let back = match before.was {
                Some(Strip::Tabs | Strip::Own(_)) => Spot::Window,
                None if self.opens != Opens::Dock => Spot::Window,
                _ => Spot::Beside,
            };
            let _ = self.arrange(Terminal, back);
        }
    }

    /// Bring `tool` to the front where it is. Closed, it opens where the setting says.
    pub fn open(&mut self, tool: PanelTab) -> Strip {
        let to = self.goes_to(tool);
        self.put(tool, to);
        to
    }

    /// Open the chat's panel as a tool: beside the chat at first in a group of its own, above the
    /// others.
    pub fn open_side(&mut self) {
        let side = PanelTab::Side;
        if self.place(side).is_some() || self.goes_to(side) != Strip::Dock || !self.join_side() {
            self.open(side);
        }
    }

    /// Put the chat's panel above the other tools beside the chat, if there are any.
    pub fn join_side(&mut self) -> bool {
        let of = self.dock.shown();
        self.arrange(PanelTab::Side, Spot::Split(Edge::Above, of))
            .is_ok()
    }

    /// The strip that `tool` is in, or that it would open in.
    pub fn goes_to(&self, tool: PanelTab) -> Strip {
        match self.place(tool) {
            Some(here) => here,
            // Where it was last says more than where tools open.
            None if self.under.contains(&tool) => Strip::Below,
            None if self.opens != Opens::Dock && Self::can_leave(tool) => self.window_for(tool),
            None => Strip::Dock,
        }
    }

    /// `tool` may open without the user's asking: nothing is on show, or the chat's panel alone. A
    /// new window comes only while Bunshn is `in_front`, or it would cover another program. What
    /// stands under the chat takes no room from it.
    pub fn may_bring(&self, tool: PanelTab, in_front: bool) -> bool {
        let dock = self.dock.open.then(|| match self.dock.fronts() {
            fronts if fronts.is_empty() => vec![PanelTab::Side],
            fronts => fronts,
        });
        let windows = self.windows().into_iter().map(|s| self.front(s));
        let mut on_show = dock.into_iter().flatten().chain(windows);
        let free = on_show.all(|t| t == PanelTab::Side);
        let to = self.goes_to(tool);
        free && (in_front || to.is_main() || self.windows().contains(&to))
    }

    /// The tab that comes to the front of its group when `tool`, now in front, leaves it. Bring it
    /// there before `tool` leaves: it is not on show until then, so nothing in it counts as read.
    pub fn next_after(&self, tool: PanelTab) -> Option<PanelTab> {
        match self.place(tool)? {
            Strip::Tabs => self.tabs.as_ref()?.next_after(tool),
            strip => self.area(strip)?.next_after(tool),
        }
    }

    /// Close `tool` wherever it is: the strip it was in, and what is there now. A strip without
    /// tools is off the screen.
    pub fn close(&mut self, tool: PanelTab) -> Option<(Strip, Left)> {
        let from = self.place(tool)?;
        let left = match from {
            Strip::Tabs => self.tabs.as_mut()?.remove(tool)?,
            Strip::Own(_) => {
                self.own.retain(|&t| t != tool);
                Left::Nothing
            }
            Strip::Dock | Strip::Below => self.area_mut(from)?.remove(tool)?,
        };
        if left == Left::Nothing {
            match from {
                Strip::Tabs => self.tabs = None,
                _ => self.show(from, false),
            }
        }
        self.touch(tool);
        Some((from, left))
    }

    fn touch(&mut self, tool: PanelTab) {
        *self.moved.0.entry(tool).or_default() += 1;
    }

    fn touched(&self, tool: PanelTab) -> u64 {
        self.moved.0.get(&tool).copied().unwrap_or(0)
    }

    fn put(&mut self, tool: PanelTab, to: Strip) {
        if self.place(tool).is_none() {
            self.touch(tool);
        }
        match to {
            Strip::Dock | Strip::Below => {
                let area = self.area_mut(to).expect("no window");
                area.bring(tool);
                area.open = true;
                self.under.retain(|t| *t != tool);
                if to == Strip::Below {
                    self.under.push(tool);
                }
            }
            Strip::Tabs => self.tabs.get_or_insert_with(|| Tabs::of(&[])).bring(tool),
            Strip::Own(_) => {
                if !self.own.contains(&tool) {
                    self.own.push(tool);
                }
            }
        }
    }

    /// The window that `tool` goes to. With the dock as the setting, it is one of its own.
    fn window_for(&self, tool: PanelTab) -> Strip {
        match self.opens {
            Opens::Tabs => Strip::Tabs,
            Opens::Dock | Opens::Windows => Strip::Own(tool),
        }
    }
}

/// What opens, moves and closes windows and groups.
impl Places {
    /// `tool` may be in a window. The others stay docked in every mode.
    pub fn can_leave(tool: PanelTab) -> bool {
        // Code only in a file from before, until `restore` has read it.
        use PanelTab::{Code, Diff, Files, Scratch, Side, Terminal};
        matches!(tool, Side | Scratch | Diff | Files | Code | Terminal)
    }

    pub fn opens(&self) -> Opens {
        self.opens
    }

    /// The windows there have to be.
    pub fn windows(&self) -> Vec<Strip> {
        let tabs = self.tabs.is_some().then_some(Strip::Tabs);
        let own = self.own.iter().map(|&t| Strip::Own(t));
        tabs.into_iter().chain(own).collect()
    }

    /// Put `tool` there and in front, opening it if it is closed. Every way to move one is this:
    /// drag, command, button and agent. The error says why it cannot go there; then nothing moved.
    pub fn arrange(&mut self, tool: PanelTab, to: Spot) -> Result<(), &'static str> {
        let strip = match to {
            Spot::Beside => Strip::Dock,
            Spot::Below => Strip::Below,
            Spot::Window if !Self::can_leave(tool) => {
                return Err("it cannot have a window of its own");
            }
            Spot::Window => match self.place(tool) {
                Some(s) if !s.is_main() => s,
                _ => self.window_for(tool),
            },
            Spot::With(of) | Spot::Split(_, of) => match self.place(of) {
                None => return Err("the other tool is closed"),
                Some(Strip::Own(_)) => return Err("the other tool has a window of its own"),
                Some(Strip::Tabs) if matches!(to, Spot::Split(..)) => {
                    return Err("the other tool is in a window");
                }
                Some(Strip::Tabs) if !Self::can_leave(tool) => {
                    return Err("it cannot go into a window");
                }
                Some(strip) => strip,
            },
        };
        // The tool that the group is known by once this one has left it.
        let of = match to {
            Spot::With(of) | Spot::Split(_, of) if strip.is_main() => {
                let (all, _) = self.tree(strip).and_then(|t| t.group(&of)).expect("there");
                all.iter().copied().find(|t| *t != tool)
            }
            _ => None,
        };
        let stays = match to {
            Spot::Beside | Spot::Below | Spot::Window => self.place(tool) == Some(strip),
            // Onto its own group, or to the edge of one that it is alone in.
            Spot::With(x) if strip.is_main() => {
                let group = self.tree(strip).and_then(|t| t.group(&x));
                group.is_some_and(|(all, _)| all.contains(&tool))
            }
            Spot::With(_) => self.place(tool) == Some(strip),
            Spot::Split(..) => of.is_none(),
        };
        if stays {
            self.put(tool, strip);
            return Ok(());
        }
        self.close(tool);
        if let (Some(of), Some(area)) = (of, self.area_mut(strip)) {
            let tree = area.tree.as_mut().expect("the other tool");
            match to {
                Spot::Split(edge, _) => {
                    let across = matches!(edge, Edge::Left | Edge::Right);
                    let first = matches!(edge, Edge::Left | Edge::Above);
                    tree.halve(&of, across, first, &tool);
                }
                _ => {
                    tree.join(&of, tool, true);
                }
            }
        }
        self.put(tool, strip);
        Ok(())
    }

    /// The user dragged a divider: the sizes of what is drawn.
    pub fn take_sizes(&mut self, strip: Strip, drawn: &Node<PanelTab>) {
        if let Some(tree) = self.area_mut(strip).and_then(|a| a.tree.as_mut()) {
            tree.take_sizes(drawn);
        }
    }

    /// Take back what made `before` into `after`. What was opened, moved or closed since stays as
    /// it is now. Gives the tools that went back.
    pub fn back(&mut self, before: &Self, after: &Self) -> Vec<PanelTab> {
        let mut changed: Vec<PanelTab> = after.moved.0.keys().copied().collect();
        changed.retain(|t| after.touched(*t) != before.touched(*t));
        changed.retain(|t| self.touched(*t) == after.touched(*t));
        // Always in the same order.
        changed.sort_by_key(|t| *t as u8);
        if self == after {
            let moved = std::mem::take(&mut self.moved);
            *self = Self {
                moved,
                ..before.clone()
            };
        } else {
            for &tool in &changed {
                self.put_back(tool, before);
            }
            for strip in [Strip::Dock, Strip::Below] {
                let (was, then) = (before.front(strip), after.front(strip));
                let same = self.front(strip) == then && was != then;
                if same && self.place(was) == Some(strip) {
                    self.area_mut(strip).expect("no window").bring(was);
                }
                // Shown by the change, and it has nothing new since.
                let old = self
                    .tabs(strip)
                    .iter()
                    .all(|t| before.tabs(strip).contains(t));
                if !before.is_shown(strip) && after.is_shown(strip) && old {
                    self.show(strip, false);
                }
            }
        }
        for &tool in &changed {
            self.touch(tool);
        }
        changed
    }

    /// `tool` goes back where `before` has it, as near as the others now allow.
    fn put_back(&mut self, tool: PanelTab, before: &Self) {
        self.close(tool);
        let Some(strip) = before.place(tool) else {
            return;
        };
        let was = before.area(strip).and_then(|a| a.tree.as_ref());
        let (Some(was), Some(area)) = (was, self.area_mut(strip)) else {
            return self.put(tool, strip);
        };
        let want = was.keep(&|t| *t == tool || area.has(*t)).expect("the tool");
        let (mates, _) = want.group(&tool).expect("the tool");
        let mate = mates.iter().copied().find(|t| *t != tool);
        match &mut area.tree {
            Some(now) if want.without(&tool).map(|t| t.shape()) == Some(now.shape()) => {
                let mut want = want.clone();
                for front in now.groups().into_iter().map(|(all, front)| all[front]) {
                    want.bring(&front);
                }
                *now = want;
            }
            Some(now) if let Some(mate) = mate => {
                now.join(&mate, tool, false);
            }
            _ => area.add(tool),
        }
        area.open |= before.is_shown(strip);
        self.touch(tool);
    }

    /// Where `tool` goes from its window.
    pub fn home(&self, tool: PanelTab) -> Spot {
        match self.under.contains(&tool) {
            true => Spot::Below,
            false => Spot::Beside,
        }
    }

    /// Out of the dock to its window. Gives that, and what the dock has in front.
    #[cfg(test)]
    pub fn take_out(&mut self, tool: PanelTab) -> Option<(Strip, Left)> {
        let from = self.place(tool).filter(|s| s.is_main())?;
        let left = self.leave(tool, from, Spot::Window)?;
        Some((self.place(tool)?, left))
    }

    /// From its window to the front of the dock. Gives what the window has in front.
    #[cfg(test)]
    pub fn take_back(&mut self, tool: PanelTab) -> Option<Left> {
        let from = self.place(tool).filter(|s| !s.is_main())?;
        self.leave(tool, from, Spot::Beside)
    }

    #[cfg(test)]
    fn leave(&mut self, tool: PanelTab, from: Strip, to: Spot) -> Option<Left> {
        let was = self.front(from);
        self.arrange(tool, to).ok()?;
        Some(match self.front(from) {
            _ if self.tabs(from).is_empty() => Left::Nothing,
            now if now == was => Left::Same,
            now => Left::Front(now),
        })
    }

    /// The user closed a window: all its tools close.
    pub fn close_window(&mut self, window: Strip) -> Vec<PanelTab> {
        if window.is_main() {
            return Vec::new();
        }
        let tools = self.tabs(window);
        for &tool in &tools {
            self.close(tool);
        }
        tools
    }

    /// Another setting: every open tool moves to where it says. The tabs of a hidden dock are not
    /// open: they close, rather than turn into windows. Gives those that closed.
    pub fn set_opens(&mut self, opens: Opens) -> Vec<PanelTab> {
        let mut closed = Vec::new();
        if self.opens == opens {
            return closed;
        }
        self.opens = opens;
        let strips = [Strip::Dock, Strip::Below]
            .into_iter()
            .chain(self.windows());
        let strips: Vec<_> = strips.filter(|s| !self.tabs(*s).is_empty()).collect();
        // What is in front of the first strip on screen stays in front.
        let front = strips.iter().find(|s| self.is_shown(**s));
        let front = front.map(|s| self.front(*s));
        let hidden: Vec<_> = (strips.iter().copied())
            .filter(|s| !self.is_shown(*s))
            .collect();
        for strip in strips {
            for tool in self.tabs(strip) {
                let stays = strip.is_main() && (opens == Opens::Dock || !Self::can_leave(tool));
                if stays {
                    continue;
                }
                self.close(tool);
                if hidden.contains(&strip) {
                    closed.push(tool);
                } else {
                    self.open(tool);
                }
            }
        }
        if let Some(front) = front {
            self.open(front);
        }
        closed
    }
}

#[cfg(test)]
mod tests {
    use super::PanelTab::{Diff, Files, Log, Preview, Scratch, Side, Terminal};
    use super::*;

    /// The dock is open with `tabs`, the first in front; without any it is hidden.
    fn dock(opens: Opens, tabs: &[PanelTab]) -> Places {
        let mut p = Places::docked(tabs);
        p.opens = opens;
        p.dock.open = !tabs.is_empty();
        p
    }

    /// Each strip on show with its tabs, the front one in brackets.
    fn seen(p: &Places) -> String {
        let strips = p.dock_open().then_some(Strip::Dock).into_iter();
        assert!(!p.is_shown(Strip::Below), "see `groups`");
        let strips = strips.chain(p.windows()).map(|strip| {
            let all = p.tabs(strip);
            let tabs = all.iter().map(|&t| match t == p.front(strip) {
                true => format!("[{t:?}]"),
                false => format!("{t:?}"),
            });
            let name = match strip {
                Strip::Dock => "dock",
                Strip::Tabs => "tabs",
                Strip::Own(_) => "own",
                Strip::Below => unreachable!(),
            };
            format!("{name} {}", tabs.collect::<Vec<_>>().join(" "))
        });
        strips.collect::<Vec<_>>().join(", ")
    }

    // ---- where a tool opens ---------------------------------------------------------------

    #[core::prelude::v1::test]
    fn as_before_puts_the_terminal_under_the_chat_and_can_be_taken_back() {
        use PanelTab::{Diff, Terminal};
        // Closed: it opens under the chat.
        let mut p = Places::docked(&[Diff]);
        let was = p.as_before();
        assert_eq!(p.goes_to(Terminal), Strip::Below);
        assert_eq!(p.place(Diff), Some(Strip::Dock));
        p.back_from(was);
        assert_eq!(p.goes_to(Terminal), Strip::Dock);
        // Opened under the chat since: that was "As before", and Undo takes it along.
        let was = p.as_before();
        p.open(Terminal);
        p.back_from(was);
        assert_eq!(p.place(Terminal), Some(Strip::Dock));
        p.close(Terminal);
        // Open beside the chat: it moves, and moves back.
        p.open(Terminal);
        let was = p.as_before();
        assert_eq!(p.place(Terminal), Some(Strip::Below));
        p.back_from(was);
        assert_eq!(p.place(Terminal), Some(Strip::Dock));
        // Tools that open in windows: the Terminal had its place under the chat all the same.
        let mut windows = Places::default();
        windows.set_opens(Opens::Windows);
        let was = windows.as_before();
        assert_eq!(windows.goes_to(Terminal), Strip::Below);
        windows.back_from(was);
        assert_eq!(windows.goes_to(Terminal), Strip::Own(Terminal));
        windows.open(Terminal);
        let was = windows.as_before();
        assert_eq!(windows.place(Terminal), Some(Strip::Below));
        windows.back_from(was);
        assert_eq!(windows.place(Terminal), Some(Strip::Own(Terminal)));
        // The chat's panel stands among the tools, also after a restart, until it is taken back.
        let was = p.as_before();
        let file = serde_json::to_string(&p).unwrap();
        assert!(serde_json::from_str::<Places>(&file).unwrap().side_stays);
        p.back_from(was);
        assert!(!p.side_stays);
        // Moved by the user since: it stays.
        let was = p.as_before();
        p.arrange(Terminal, Spot::Beside).unwrap();
        p.back_from(was);
        assert_eq!(p.place(Terminal), Some(Strip::Dock));
    }

    #[test]
    fn a_tool_opens_where_the_setting_says() {
        for (opens, both) in [
            (Opens::Dock, "dock Diff [Files]"),
            (Opens::Tabs, "tabs Diff [Files]"),
            (Opens::Windows, "own [Diff], own [Files]"),
        ] {
            let mut p = Places {
                opens,
                ..Places::default()
            };
            p.open(Diff);
            p.open(Files);
            assert_eq!(seen(&p), both);
        }
    }

    #[test]
    fn a_tool_that_cannot_leave_opens_in_the_dock_in_every_mode() {
        for opens in [Opens::Dock, Opens::Tabs, Opens::Windows] {
            for tool in [Preview, PanelTab::Thread, PanelTab::Handoff, Log] {
                let mut p = dock(opens, &[]);
                assert_eq!(p.open(tool), Strip::Dock);
                assert_eq!(p.take_out(tool), None, "{tool:?} stays");
                assert_eq!(p.place(tool), Some(Strip::Dock));
            }
        }
    }

    #[test]
    fn an_open_tool_comes_to_the_front_where_it_is() {
        // Taken out of the dock by hand, and brought into the dock by hand.
        let mut p = dock(Opens::Dock, &[Files, Diff]);
        p.take_out(Diff);
        assert_eq!(p.open(Diff), Strip::Own(Diff));
        assert_eq!(seen(&p), "dock [Files], own [Diff]");

        let mut p = dock(Opens::Tabs, &[]);
        p.open(Diff);
        p.open(Files);
        p.take_back(Files);
        p.open(Scratch);
        assert_eq!(p.open(Files), Strip::Dock);
        assert_eq!(p.open(Diff), Strip::Tabs);
        assert_eq!(seen(&p), "dock [Files], tabs [Diff] Scratch");
    }

    #[test]
    fn a_tool_is_on_show_only_in_front() {
        let mut p = dock(Opens::Dock, &[Diff, Files, Scratch]);
        p.take_out(Scratch);
        let shown = |p: &Places| [Diff, Files, Scratch].map(|t| p.on_show(t));
        assert_eq!(shown(&p), [true, false, true]);
        // The dock hides, and keeps its tabs. The window is not part of it.
        p.show_dock(false);
        assert_eq!(shown(&p), [false, false, true]);
        assert_eq!([Diff, Scratch].map(|t| p.is_open(t)), [false, true]);
        assert_eq!(p.place(Diff), Some(Strip::Dock));
        assert!(p.any_on_show());
        p.close(Scratch);
        assert!(!p.any_on_show());
    }

    #[test]
    fn only_the_dock_goes_with_the_chat() {
        let mut p = dock(Opens::Dock, &[Diff, Files]);
        p.take_out(Files);
        assert_eq!([Diff, Files].map(|t| p.in_sight(t, true)), [true, true]);
        assert_eq!([Diff, Files].map(|t| p.in_sight(t, false)), [false, true]);
    }

    #[test]
    fn a_document_opens_by_itself_only_where_nothing_else_is_on_show() {
        let may = |p: &Places| [true, false].map(|front| p.may_bring(Files, front));
        // Closed, or with the chat's panel in front.
        assert_eq!(may(&dock(Opens::Dock, &[])), [true, true]);
        assert_eq!(may(&dock(Opens::Dock, &[Side])), [true, true]);
        assert_eq!(may(&dock(Opens::Dock, &[Side, Diff])), [true, true]);
        // A hidden dock shows nothing, whatever its tabs.
        let mut hidden = dock(Opens::Dock, &[Diff, Files]);
        hidden.show_dock(false);
        assert_eq!(may(&hidden), [true, true]);
        // Another tool, or the tool itself with what the user has there.
        assert_eq!(may(&dock(Opens::Dock, &[Diff, Side])), [false, false]);
        assert_eq!(may(&dock(Opens::Dock, &[Files])), [false, false]);
        // One in a window counts too.
        let mut out = dock(Opens::Dock, &[Side, Diff]);
        out.take_out(Diff);
        assert_eq!(may(&out), [false, false]);
        // A new window only while Bunshn is in front.
        for opens in [Opens::Tabs, Opens::Windows] {
            assert_eq!(may(&dock(opens, &[])), [true, false], "{opens:?}");
        }
        let mut tabs = dock(Opens::Tabs, &[]);
        tabs.open(Side);
        assert_eq!(may(&tabs), [true, true], "the window is there");
        tabs.open(Diff);
        assert_eq!(may(&tabs), [false, false]);
    }

    // ---- out and back ---------------------------------------------------------------------

    #[test]
    fn out_goes_to_the_window_of_the_mode() {
        for (opens, to) in [
            (Opens::Dock, Strip::Own(Diff)),
            (Opens::Tabs, Strip::Tabs),
            (Opens::Windows, Strip::Own(Diff)),
        ] {
            let mut p = dock(opens, &[Diff, Files]);
            assert_eq!(p.take_out(Diff), Some((to, Left::Front(Files))));
            assert_eq!(p.place(Diff), Some(to));
            assert_eq!(p.take_out(Diff), None, "it is out");
        }
        assert_eq!(dock(Opens::Dock, &[Diff]).take_out(Files), None, "closed");
    }

    #[test]
    fn the_next_tab_takes_the_dock_slot() {
        let mut p = dock(Opens::Dock, &[Side, Diff, Files]);
        // One behind leaves the front as it is.
        assert_eq!(p.take_out(Files).unwrap().1, Left::Same);
        p.open(Diff);
        // The one before it comes to the front, as when a tab is closed.
        assert_eq!(p.take_out(Diff).unwrap().1, Left::Front(Side));
        assert_eq!(seen(&p), "dock [Side], own [Files], own [Diff]");
        // The last one: the chat gets the room.
        assert_eq!(p.take_out(Side).unwrap().1, Left::Nothing);
        assert!(!p.dock_open());
    }

    #[test]
    fn back_goes_in_front_beside_the_chat() {
        let mut p = dock(Opens::Tabs, &[Files]);
        p.open(Diff);
        p.open(Scratch);
        p.show_dock(false);
        assert_eq!(p.take_back(Scratch), Some(Left::Front(Diff)));
        assert_eq!(seen(&p), "dock Files [Scratch], tabs [Diff]");
        assert_eq!(p.take_back(Diff), Some(Left::Nothing));
        assert_eq!(seen(&p), "dock Files Scratch [Diff]");
        assert_eq!(p.take_back(Diff), None, "it is there");
        assert_eq!(p.take_back(Log), None, "closed");

        let mut p = dock(Opens::Windows, &[]);
        p.open(Diff);
        assert_eq!(p.take_back(Diff), Some(Left::Nothing));
        assert_eq!(seen(&p), "dock [Diff]");
    }

    // ---- closing --------------------------------------------------------------------------

    #[test]
    fn close_closes_the_tool_wherever_it_is() {
        for (opens, strip) in [
            (Opens::Dock, Strip::Dock),
            (Opens::Tabs, Strip::Tabs),
            (Opens::Windows, Strip::Own(Diff)),
        ] {
            let mut p = dock(opens, &[]);
            p.open(Diff);
            assert_eq!(p.close(Diff), Some((strip, Left::Nothing)));
            assert_eq!((p.place(Diff), p.on_show(Diff)), (None, false));
            assert_eq!(p.windows(), []);
            assert!(!p.dock_open());
            assert_eq!(p.close(Diff), None);
        }
    }

    #[test]
    fn a_moved_tool_opens_again_where_the_setting_says() {
        let mut p = dock(Opens::Dock, &[Files, Diff]);
        p.take_out(Diff);
        p.close(Diff);
        assert_eq!(p.open(Diff), Strip::Dock);

        let mut p = dock(Opens::Windows, &[]);
        p.open(Diff);
        p.take_back(Diff);
        p.close(Diff);
        assert_eq!(p.open(Diff), Strip::Own(Diff));
    }

    #[test]
    fn a_closed_front_tab_gives_way_to_the_one_before_it() {
        for opens in [Opens::Dock, Opens::Tabs] {
            let mut p = dock(opens, &[]);
            for tool in [Side, Diff, Files] {
                p.open(tool);
            }
            p.open(Diff);
            assert_eq!(p.close(Files).unwrap().1, Left::Same);
            assert_eq!(p.close(Diff).unwrap().1, Left::Front(Side));
            p.open(Files);
            p.open(Side);
            assert_eq!(p.close(Side).unwrap().1, Left::Front(Files));
        }
    }

    #[test]
    fn the_next_tab_is_known_before_the_front_one_closes() {
        let mut p = dock(Opens::Dock, &[Side, Diff, Files]);
        assert_eq!(p.next_after(Side), Some(Diff));
        assert_eq!(p.next_after(Files), None, "behind");
        p.open(Files);
        assert_eq!(p.next_after(Files), Some(Diff));
        assert_eq!(
            dock(Opens::Dock, &[Diff]).next_after(Diff),
            None,
            "the last"
        );
        let mut p = dock(Opens::Tabs, &[]);
        p.open(Diff);
        p.open(Files);
        assert_eq!(p.next_after(Files), Some(Diff));
    }

    #[test]
    fn a_tool_closed_last_is_nowhere() {
        let closed = || {
            let mut p = dock(Opens::Dock, &[Files]);
            p.close(Files);
            p
        };
        // An empty dock has the first of the menu.
        let mut p = closed();
        p.show_dock(true);
        assert_eq!([Files, Diff].map(|t| p.on_show(t)), [false, true]);
        // The next one takes its place.
        let mut p = closed();
        p.open(Scratch);
        assert_eq!(seen(&p), "dock [Scratch]");
        p.set_opens(Opens::Tabs);
        assert_eq!(seen(&p), "tabs [Scratch]");
        let mut p = closed();
        p.open(Scratch);
        assert_eq!(p.take_out(Scratch).unwrap().1, Left::Nothing);
        assert!(!p.dock_open());
    }

    #[test]
    fn a_closed_window_closes_all_its_tools() {
        let mut p = dock(Opens::Tabs, &[Side]);
        p.open(Diff);
        p.open(Files);
        assert_eq!(p.close_window(Strip::Tabs), [Diff, Files]);
        assert_eq!(seen(&p), "dock [Side]");

        let mut p = dock(Opens::Windows, &[]);
        p.open(Diff);
        p.open(Files);
        assert_eq!(p.close_window(Strip::Own(Diff)), [Diff]);
        assert_eq!(seen(&p), "own [Files]");
        // The dock hides, but is no window.
        assert_eq!(p.close_window(Strip::Dock), []);
    }

    // ---- changing the setting -------------------------------------------------------------

    #[test]
    fn a_new_setting_moves_every_open_tool() {
        let mut p = dock(Opens::Dock, &[Side, Diff, Files]);
        p.open(Diff);
        p.take_out(Files);
        p.set_opens(Opens::Tabs);
        assert_eq!(seen(&p), "tabs Side [Diff] Files");
        p.set_opens(Opens::Windows);
        assert_eq!(seen(&p), "own [Side], own [Diff], own [Files]");
        p.set_opens(Opens::Tabs);
        assert_eq!(seen(&p), "tabs [Side] Diff Files");
        p.open(Files);
        p.take_back(Diff);
        p.set_opens(Opens::Dock);
        assert_eq!(seen(&p), "dock [Diff] Side Files");
        // Without a dock, the front of the window stays in front.
        p.set_opens(Opens::Tabs);
        p.open(Files);
        p.set_opens(Opens::Dock);
        assert_eq!(seen(&p), "dock Diff Side [Files]");
    }

    #[test]
    fn what_cannot_leave_keeps_the_dock_open() {
        for opens in [Opens::Tabs, Opens::Windows] {
            let mut p = dock(Opens::Dock, &[Diff, Preview]);
            p.set_opens(opens);
            assert_eq!(p.place(Preview), Some(Strip::Dock));
            assert!(p.dock_open() && p.on_show(Preview) && p.on_show(Diff));
        }
    }

    #[test]
    fn a_hidden_dock_opens_no_windows() {
        for opens in [Opens::Tabs, Opens::Windows] {
            let mut p = dock(Opens::Dock, &[Diff, Files]);
            p.show_dock(false);
            assert_eq!(p.set_opens(opens), [Diff, Files], "closed");
            assert_eq!(seen(&p), "");
            // Its tools open where the setting says now.
            assert_ne!(p.open(Diff), Strip::Dock);
        }
    }

    #[test]
    fn a_setting_that_moves_the_tools_closes_none() {
        let mut p = dock(Opens::Dock, &[Diff, Preview]);
        assert_eq!(p.set_opens(Opens::Windows), []);
        assert_eq!(p.set_opens(Opens::Dock), []);
        // What cannot leave stays in a hidden dock.
        p.show_dock(false);
        assert_eq!(p.set_opens(Opens::Tabs), [Diff]);
        assert_eq!(p.place(Preview), Some(Strip::Dock));
    }

    #[test]
    fn the_same_setting_again_moves_nothing() {
        let mut p = dock(Opens::Dock, &[Diff, Files]);
        p.take_out(Diff);
        p.set_opens(Opens::Dock);
        assert_eq!(seen(&p), "dock [Files], own [Diff]");
    }

    // ---- what is saved --------------------------------------------------------------------

    #[test]
    fn an_older_file_loads_as_the_dock_with_its_tabs() {
        let old = r#"{"details_open":true,"panel_tab":"files","panel_tabs":["diff","files"]}"#;
        let p: Places = serde_json::from_str(old).unwrap();
        assert_eq!(p.opens(), Opens::Dock);
        assert_eq!(seen(&p), "dock Diff [Files]");
        assert_eq!(serde_json::to_string(&p).unwrap(), old);
        let p: Places = serde_json::from_str("{}").unwrap();
        assert_eq!(p, Places::default());
        assert_eq!((p.tabs(Strip::Dock), p.dock_open()), (vec![], false));
    }

    #[test]
    fn tools_of_one_session_are_not_restored() {
        let restored = |tabs: &[PanelTab]| {
            let mut p = Places::docked(tabs);
            p.restore();
            seen(&p)
        };
        assert_eq!(restored(&[Preview, Diff, Log, Files]), "dock [Diff] Files");
        assert_eq!(restored(&[Log]), "dock [Diff]");
        // The front tab is always in the strip.
        let file = r#"{"details_open":true,"panel_tab":"files","panel_tabs":["diff"]}"#;
        let mut p: Places = serde_json::from_str(file).unwrap();
        p.restore();
        assert_eq!(seen(&p), "dock Diff [Files]");
    }

    /// The Code tab is a list of Files now: who had it open has Files there.
    #[test]
    fn files_stands_where_code_was() {
        let cases = [
            (
                r#"{"details_open":true,"panel_tab":"code","panel_tabs":["diff","code"]}"#,
                "dock Diff [Files]",
            ),
            (
                r#"{"details_open":true,"panel_tab":"code","panel_tabs":["files","diff","code"]}"#,
                "dock [Files] Diff",
            ),
            (
                r#"{"details_open":true,"panel_tab":"diff","panel_tabs":["files","diff","code"]}"#,
                "dock Files [Diff]",
            ),
            (
                r#"{"details_open":true,"panel_tab":"diff","panel_tabs":["diff"],"own_windows":["code"]}"#,
                "dock [Diff], own [Files]",
            ),
            (
                r#"{"tools_open_in":"tabs","tools_window":{"panel_tab":"code","panel_tabs":["code","diff"]}}"#,
                "tabs [Files] Diff",
            ),
        ];
        for (file, want) in cases {
            let mut p: Places = serde_json::from_str(file).unwrap();
            assert!(p.restore(), "{file}");
            assert_eq!(seen(&p), want);
            assert!(!serde_json::to_string(&p).unwrap().contains("code"));
            assert!(!p.restore(), "only once");
        }
        let below = r#"{"tool_groups":{
            "beside":{"open":true,"last":"files","tree":{"Tabs":{"panes":["files"],"front":0}}},
            "below":{"open":true,"last":"code","tree":{"Tabs":{"panes":["code","terminal"],"front":0}}},
            "window":null,"own":[],"under":["code","terminal"]}}"#;
        let mut p: Places = serde_json::from_str(below).unwrap();
        assert!(p.restore());
        assert_eq!(groups(&p), both("Files", "Terminal"));
        // Closed, it was not open, and does not open.
        let mut p: Places =
            serde_json::from_str(r#"{"panel_tab":"code","panel_tabs":[]}"#).unwrap();
        assert!(!p.restore());
        assert!(!p.any_on_show());
    }

    #[test]
    fn windows_are_there_again_after_a_start() {
        let again = |p: &Places| {
            let mut p: Places = serde_json::from_str(&serde_json::to_string(p).unwrap()).unwrap();
            p.restore();
            p
        };
        let mut p = dock(Opens::Tabs, &[Files]);
        for tool in [Diff, Scratch, Side] {
            p.open(tool);
        }
        p.open(Scratch);
        assert_eq!(seen(&again(&p)), "dock [Files], tabs Diff [Scratch] Side");
        assert_eq!(again(&p), p);
        // The last one of the dock went out: the dock stays closed and empty.
        let mut p = dock(Opens::Dock, &[Diff]);
        p.take_out(Diff);
        let p = again(&p);
        assert_eq!(
            (seen(&p).as_str(), p.tabs(Strip::Dock)),
            ("own [Diff]", vec![])
        );
    }

    /// The file can be written by hand, or by another version.
    #[test]
    fn a_file_cannot_put_a_tool_in_two_places() {
        let file = r#"{"details_open":true,"panel_tab":"diff","panel_tabs":["diff"],
            "tools_window":{"panel_tab":"diff","panel_tabs":["diff","files","preview"]},
            "own_windows":["diff","diff","log"]}"#;
        let mut p: Places = serde_json::from_str(file).unwrap();
        p.restore();
        assert_eq!(seen(&p), "tabs [Files], own [Diff]");
    }

    // ---- groups ---------------------------------------------------------------------------

    /// A side as "Diff [Files] | Terminal": "|" is beside, "/" is above, and the front tab of a
    /// group is in brackets.
    fn side(p: &Places, strip: Strip) -> String {
        fn drawn(n: &Node<PanelTab>, inner: bool) -> String {
            match n {
                Node::Tabs { panes, front } => {
                    let name = |(i, t): (usize, &PanelTab)| match i == *front && panes.len() > 1 {
                        true => format!("[{t:?}]"),
                        false => format!("{t:?}"),
                    };
                    let all = panes.iter().enumerate().map(name);
                    all.collect::<Vec<_>>().join(" ")
                }
                Node::Split { across, parts } => {
                    let all = parts.iter().map(|(_, p)| drawn(p, true));
                    let by = if *across { " | " } else { " / " };
                    let all = all.collect::<Vec<_>>().join(by);
                    if inner { format!("({all})") } else { all }
                }
            }
        }
        match p.tree(strip) {
            Some(tree) if p.is_shown(strip) => drawn(tree, false),
            _ => String::new(),
        }
    }

    fn groups(p: &Places) -> (String, String) {
        (side(p, Strip::Dock), side(p, Strip::Below))
    }

    fn both(beside: &str, below: &str) -> (String, String) {
        (beside.into(), below.into())
    }

    #[test]
    fn a_tool_goes_into_a_group_to_an_edge_and_under_the_chat() {
        use Edge::{Above, Left, Right, Under};
        let mut p = Places::docked(&[Side, Diff, Files]);
        p.arrange(Terminal, Spot::Below).unwrap();
        assert_eq!(groups(&p), both("[Side] Diff Files", "Terminal"));
        p.arrange(Files, Spot::Split(Under, Diff)).unwrap();
        assert_eq!(side(&p, Strip::Dock), "[Side] Diff / Files");
        assert!([Side, Files, Terminal].iter().all(|t| p.on_show(*t)));
        assert!(!p.on_show(Diff));
        p.arrange(Diff, Spot::Split(Right, Terminal)).unwrap();
        assert_eq!(groups(&p), both("Side / Files", "Terminal | Diff"));
        p.arrange(Side, Spot::Split(Left, Files)).unwrap();
        assert_eq!(side(&p, Strip::Dock), "Side | Files");
        p.arrange(Terminal, Spot::With(Files)).unwrap();
        assert_eq!(groups(&p), both("Side | Files [Terminal]", "Diff"));
        // Out of its own group, and nothing where it is alone.
        p.arrange(Terminal, Spot::Split(Above, Terminal)).unwrap();
        assert_eq!(side(&p, Strip::Dock), "Side | (Terminal / Files)");
        p.arrange(Terminal, Spot::Split(Left, Terminal)).unwrap();
        assert_eq!(side(&p, Strip::Dock), "Side | (Terminal / Files)");
        // The last one under the chat leaves, and the group goes with it.
        p.arrange(Diff, Spot::Beside).unwrap();
        assert_eq!(groups(&p).1, "");
        assert!(!p.is_shown(Strip::Below));
    }

    #[test]
    fn what_cannot_be_moves_nothing() {
        let mut p = Places::docked(&[Diff, Files, Preview]);
        p.take_out(Files);
        let was = p.clone();
        for (tool, to) in [
            (Preview, Spot::Window),
            (Diff, Spot::With(Files)),
            (Diff, Spot::With(Scratch)),
            (Diff, Spot::Split(Edge::Left, Files)),
        ] {
            assert!(p.arrange(tool, to).is_err(), "{tool:?} {to:?}");
            assert_eq!(p, was);
        }
        // A tool in a window comes back into a group.
        p.arrange(Files, Spot::With(Diff)).unwrap();
        assert_eq!(side(&p, Strip::Dock), "Diff Preview [Files]");
        assert_eq!(p.windows(), []);
    }

    #[test]
    fn a_tool_opens_again_under_the_chat_if_it_was_there() {
        let mut p = Places::docked(&[Diff]);
        p.arrange(Terminal, Spot::Below).unwrap();
        p.close(Terminal);
        assert_eq!(p.open(Terminal), Strip::Below);
        p.arrange(Terminal, Spot::Beside).unwrap();
        p.close(Terminal);
        assert_eq!(p.open(Terminal), Strip::Dock);
    }

    #[test]
    fn the_chats_panel_gets_a_group_above_the_others_and_keeps_its_place() {
        let mut p = Places::docked(&[Diff, Files]);
        p.open_side();
        assert_eq!(side(&p, Strip::Dock), "Side / [Diff] Files");
        p.arrange(Side, Spot::With(Files)).unwrap();
        p.open(Files);
        p.open_side();
        assert_eq!(side(&p, Strip::Dock), "Diff Files [Side]");
        // Alone, and where tools open in windows.
        let mut p = dock(Opens::Dock, &[]);
        p.open_side();
        assert_eq!(side(&p, Strip::Dock), "Side");
        let mut p = dock(Opens::Windows, &[Preview]);
        p.open_side();
        assert_eq!(p.place(Side), Some(Strip::Own(Side)));
    }

    #[test]
    fn closing_leaves_the_other_groups() {
        let mut p = Places::docked(&[Diff, Files]);
        p.arrange(Files, Spot::Split(Edge::Under, Diff)).unwrap();
        assert_eq!(p.next_after(Files), None);
        assert_eq!(p.close(Files), Some((Strip::Dock, Left::Same)));
        assert_eq!((groups(&p), p.front(Strip::Dock)), (both("Diff", ""), Diff));
        assert!(p.dock_open());
    }

    #[test]
    fn groups_are_there_again_after_a_start_and_an_older_version_reads_its_part() {
        let mut p = Places::docked(&[Diff, Files]);
        p.arrange(Terminal, Spot::Below).unwrap();
        p.arrange(Files, Spot::Split(Edge::Under, Diff)).unwrap();
        let file = serde_json::to_string(&p).unwrap();
        let mut again: Places = serde_json::from_str(&file).unwrap();
        again.restore();
        assert_eq!(again, p);
        // It knows no Terminal, and would reset every setting over the word.
        let mut old: serde_json::Value = serde_json::from_str(&file).unwrap();
        old.as_object_mut().unwrap().remove("tool_groups");
        assert!(!old.to_string().contains("terminal"), "{old}");
        assert_eq!(
            old.to_string(),
            r#"{"details_open":true,"panel_tab":"files","panel_tabs":["diff","files"]}"#
        );
        // Groups that cannot be read cost only themselves.
        old["tool_groups"] = "groups of tomorrow".into();
        let p: Places = serde_json::from_value(old).unwrap();
        assert_eq!(seen(&p), "dock Diff [Files]");
        // By hand: an empty group, a tool twice.
        let file = r#"{"tool_groups":{"beside":{"open":true,"last":"diff","tree":
            {"Split":{"across":true,"parts":[[null,{"Tabs":{"panes":["diff"],"front":7}}],
            [null,{"Tabs":{"panes":["diff","files"],"front":0}}]]}}},
            "below":{"open":true,"last":"files","tree":{"Tabs":{"panes":[],"front":0}}},
            "window":null,"own":[],"under":[]}}"#;
        let mut p: Places = serde_json::from_str(file).unwrap();
        p.restore();
        assert_eq!(groups(&p), both("Diff | Files", ""));
    }

    #[test]
    fn a_tab_with_nothing_to_show_does_not_come_back_by_itself() {
        let mut p = Places::docked(&[PanelTab::Thread, Diff]);
        p.stay_off(PanelTab::Thread);
        assert!(p.on_show(Diff) && !p.on_show(PanelTab::Thread));
        // Alone beside the chat, its place hides.
        let mut p = Places::docked(&[PanelTab::Thread]);
        p.stay_off(PanelTab::Thread);
        assert!(!p.dock_open() && p.place(PanelTab::Thread).is_some());
        // Alone in one of two groups, it is a tab behind the other.
        let mut p = Places::docked(&[Diff]);
        p.arrange(PanelTab::Thread, Spot::Split(Edge::Under, Diff))
            .unwrap();
        p.stay_off(PanelTab::Thread);
        assert_eq!(side(&p, Strip::Dock), "[Diff] Thread");
    }

    #[test]
    fn undo_gives_back_the_same_arrangement() {
        for to in [
            Spot::Below,
            Spot::Split(Edge::Left, Diff),
            Spot::With(Scratch),
        ] {
            let mut p = Places::docked(&[Diff, Scratch, Terminal]);
            p.arrange(Scratch, Spot::Split(Edge::Under, Diff)).unwrap();
            let before = p.clone();
            p.arrange(Terminal, to).unwrap();
            p.close(Scratch);
            let after = p.clone();
            assert_eq!(p.back(&before, &after), [Scratch, Terminal]);
            assert_eq!(p, before, "{to:?}");
            // Once only.
            assert_eq!(p.back(&before, &after), []);
        }
    }

    #[test]
    fn undo_leaves_what_somebody_has_changed_since() {
        let mut p = Places::docked(&[Side, Diff, Terminal]);
        p.arrange(Diff, Spot::Split(Edge::Under, Side)).unwrap();
        let before = p.clone();
        p.arrange(Terminal, Spot::Below).unwrap();
        p.arrange(Diff, Spot::Below).unwrap();
        p.open(Files);
        let after = p.clone();
        assert_eq!(groups(&p), both("Side [Files]", "Terminal [Diff]"));
        // The user opens the scratchpad and puts Changes beside the chat again.
        p.open(Scratch);
        p.arrange(Diff, Spot::Beside).unwrap();
        assert_eq!(p.back(&before, &after), [Files, Terminal]);
        let (beside, below) = groups(&p);
        assert_eq!(below, "");
        assert_eq!(beside, "Side Scratch [Diff] Terminal");
    }

    #[test]
    fn undo_hides_what_the_change_showed() {
        let mut p = Places::docked(&[Diff, Files]);
        p.show_dock(false);
        let before = p.clone();
        p.open(Files);
        let after = p.clone();
        p.arrange(Terminal, Spot::Below).unwrap();
        p.back(&before, &after);
        assert_eq!(groups(&p), both("", "Terminal"));
        assert_eq!(p.front(Strip::Dock), Diff);
    }
}
