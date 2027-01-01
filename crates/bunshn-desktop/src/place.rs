//! Where each tool is: in the dock beside the chat, in a window, or closed. Only the rules, no
//! drawing: every other module asks here.

use serde::{Deserialize, Serialize};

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

/// A row of tabs, one of them in front. All but the dock are windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strip {
    Dock,
    /// The window with tabs.
    Tabs,
    /// The window of one tool.
    Own(PanelTab),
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

/// The tabs of the dock, or of the window with tabs, in order.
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
        Self::of(&[PanelTab::default()])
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

/// Where every open tool is. A tool is in one place only.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Places {
    /// The dock is on screen. Hidden, it keeps its tabs.
    #[serde(rename = "details_open")]
    dock_open: bool,
    #[serde(flatten)]
    dock: Tabs,
    #[serde(rename = "tools_open_in", skip_serializing_if = "Opens::is_dock")]
    opens: Opens,
    /// The window with tabs, while it is there.
    #[serde(rename = "tools_window", skip_serializing_if = "Option::is_none")]
    tabs: Option<Tabs>,
    /// The tools with a window of their own.
    #[serde(rename = "own_windows", skip_serializing_if = "Vec::is_empty")]
    own: Vec<PanelTab>,
}

impl Places {
    /// The dock is open with `tabs`, the first in front.
    #[cfg(test)]
    pub fn docked(tabs: &[PanelTab]) -> Self {
        Self {
            dock_open: true,
            dock: Tabs::of(tabs),
            ..Self::default()
        }
    }

    /// After a start: tools that show something of one session are gone, the front tab is always
    /// in the strip, and each tool is in one place, whatever the file says.
    pub fn restore(&mut self) {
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
        let Tabs { front, all } = &mut self.dock;
        all.retain(|t| !gone(*t) && !out.contains(t));
        all.dedup();
        let moved = out.contains(front);
        if all.is_empty() && (moved || !self.dock_open) {
            // The last one closed, or went out.
            self.dock_open = false;
            return;
        }
        if gone(*front) || moved {
            *front = all.first().copied().unwrap_or_default();
        }
        let front = *front;
        self.dock.add(front);
    }

    /// The strip that `tool` is in, also a hidden dock. None: it is closed.
    pub fn place(&self, tool: PanelTab) -> Option<Strip> {
        let has = |tabs: &Tabs| tabs.all.contains(&tool);
        if self.own.contains(&tool) {
            Some(Strip::Own(tool))
        } else if self.tabs.as_ref().is_some_and(has) {
            Some(Strip::Tabs)
        } else {
            has(&self.dock).then_some(Strip::Dock)
        }
    }

    pub fn tabs(&self, strip: Strip) -> &[PanelTab] {
        match strip {
            Strip::Dock => &self.dock.all,
            Strip::Tabs => self.tabs.as_ref().map_or(&[], |t| &t.all),
            Strip::Own(tool) => {
                let own = self.own.iter().find(|t| **t == tool);
                own.map_or(&[], std::slice::from_ref)
            }
        }
    }

    /// The tab in front. A dock without tabs shows the Session tab.
    pub fn front(&self, strip: Strip) -> PanelTab {
        match strip {
            Strip::Dock => self.dock.shown(),
            Strip::Tabs => self.tabs.as_ref().map(Tabs::shown).unwrap_or_default(),
            Strip::Own(tool) => tool,
        }
    }

    pub fn dock_open(&self) -> bool {
        self.dock_open
    }

    /// Hiding the dock closes none of its tools.
    pub fn show_dock(&mut self, open: bool) {
        self.dock_open = open;
    }

    /// `tool` is in front of its strip, and that strip is not hidden.
    pub fn on_show(&self, tool: PanelTab) -> bool {
        self.in_sight(tool, true)
    }

    /// The same, where the dock may be out of sight together with the `chat`.
    pub fn in_sight(&self, tool: PanelTab, chat: bool) -> bool {
        self.own.contains(&tool)
            || self.tabs.as_ref().is_some_and(|t| t.front == tool)
            || chat && self.dock_open && self.dock.shown() == tool
    }

    /// Any tool is on show.
    pub fn any_on_show(&self) -> bool {
        self.dock_open || self.tabs.is_some() || !self.own.is_empty()
    }

    /// `tool` has a tab or a window that the user can see. A hidden dock's do not count.
    pub fn is_open(&self, tool: PanelTab) -> bool {
        match self.place(tool) {
            Some(Strip::Dock) => self.dock_open,
            place => place.is_some(),
        }
    }

    /// A tab for `tool` beside the chat, if it has none: nothing comes to the front and a hidden
    /// panel stays hidden.
    pub fn add(&mut self, tool: PanelTab) {
        if self.place(tool).is_none() {
            self.dock.add(tool);
        }
    }

    /// The dock's front tab had nothing to show and the Session tab stood in: that one stays,
    /// whatever the front tab has from now on.
    pub fn stay_off(&mut self, tool: PanelTab) {
        if self.dock.front == tool {
            self.dock.add(PanelTab::Context);
            self.dock.front = PanelTab::Context;
        }
    }

    /// Bring `tool` to the front where it is. Closed, it opens where the setting says.
    pub fn open(&mut self, tool: PanelTab) -> Strip {
        let to = self.goes_to(tool);
        self.put(tool, to);
        to
    }

    /// The strip that `tool` is in, or that it would open in.
    pub fn goes_to(&self, tool: PanelTab) -> Strip {
        match self.place(tool) {
            Some(here) => here,
            None if self.opens == Opens::Dock || !Self::can_leave(tool) => Strip::Dock,
            None => self.window_for(tool),
        }
    }

    /// `tool` may open without the user's asking: nothing is on show, or the Session tab alone. A
    /// new window comes only while Bunshn is `in_front`, or it would cover another program.
    pub fn may_bring(&self, tool: PanelTab, in_front: bool) -> bool {
        let dock = self.dock_open.then_some(Strip::Dock);
        let mut on_show = dock.into_iter().chain(self.windows());
        let free = on_show.all(|s| self.front(s) == PanelTab::Context);
        let to = self.goes_to(tool);
        free && (in_front || to == Strip::Dock || self.windows().contains(&to))
    }

    /// The tab that comes to the front of its strip when `tool`, now in front, leaves it. Bring it
    /// there before `tool` leaves: it is not on show until then, so nothing in it counts as read.
    pub fn next_after(&self, tool: PanelTab) -> Option<PanelTab> {
        match self.place(tool)? {
            Strip::Dock => self.dock.next_after(tool),
            Strip::Tabs => self.tabs.as_ref()?.next_after(tool),
            Strip::Own(_) => None,
        }
    }

    /// Close `tool` wherever it is: the strip it was in, and what is there now. A strip without
    /// tools is off the screen.
    pub fn close(&mut self, tool: PanelTab) -> Option<(Strip, Left)> {
        let from = self.place(tool)?;
        let left = match from {
            Strip::Dock => self.dock.remove(tool)?,
            Strip::Tabs => self.tabs.as_mut()?.remove(tool)?,
            Strip::Own(_) => {
                self.own.retain(|&t| t != tool);
                Left::Nothing
            }
        };
        match from {
            Strip::Dock if left == Left::Nothing => self.dock_open = false,
            Strip::Tabs if left == Left::Nothing => self.tabs = None,
            _ => {}
        }
        Some((from, left))
    }

    fn put(&mut self, tool: PanelTab, to: Strip) {
        match to {
            Strip::Dock => {
                self.dock.bring(tool);
                self.dock_open = true;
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

/// What opens, moves and closes windows.
impl Places {
    /// `tool` may be in a window. The others stay docked in every mode.
    pub fn can_leave(tool: PanelTab) -> bool {
        use PanelTab::{Code, Context, Diff, Files, Scratch};
        matches!(tool, Context | Scratch | Diff | Files | Code)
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

    /// Out: `tool` goes from the dock to its window. Gives that, and what the dock has in front.
    pub fn take_out(&mut self, tool: PanelTab) -> Option<(Strip, Left)> {
        if self.place(tool) != Some(Strip::Dock) || !Self::can_leave(tool) {
            return None;
        }
        let (_, left) = self.close(tool)?;
        let to = self.window_for(tool);
        self.put(tool, to);
        Some((to, left))
    }

    /// Back: `tool` goes from its window to the front of the dock. Gives what the window has in
    /// front.
    pub fn take_back(&mut self, tool: PanelTab) -> Option<Left> {
        if self.place(tool)? == Strip::Dock {
            return None;
        }
        let (_, left) = self.close(tool)?;
        self.put(tool, Strip::Dock);
        Some(left)
    }

    /// The user closed a window: all its tools close.
    pub fn close_window(&mut self, window: Strip) -> Vec<PanelTab> {
        if window == Strip::Dock {
            return Vec::new();
        }
        let tools = self.tabs(window).to_vec();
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
        let strips = [Strip::Dock].into_iter().chain(self.windows());
        let strips: Vec<_> = strips.filter(|s| !self.tabs(*s).is_empty()).collect();
        // What is in front of the first strip on screen stays in front.
        let front = strips.iter().find(|s| **s != Strip::Dock || self.dock_open);
        let front = front.map(|s| self.front(*s));
        let hidden = !self.dock_open;
        for strip in strips {
            for tool in self.tabs(strip).to_vec() {
                let stays =
                    strip == Strip::Dock && (opens == Opens::Dock || !Self::can_leave(tool));
                if stays {
                    continue;
                }
                self.close(tool);
                if strip == Strip::Dock && hidden {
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
    use super::PanelTab::{Context, Diff, Files, Log, Preview, Scratch};
    use super::*;

    /// The dock is open with `tabs`, the first in front; without any it is hidden.
    fn dock(opens: Opens, tabs: &[PanelTab]) -> Places {
        Places {
            opens,
            dock_open: !tabs.is_empty(),
            ..Places::docked(tabs)
        }
    }

    /// Each strip on show with its tabs, the front one in brackets.
    fn seen(p: &Places) -> String {
        let strips = p.dock_open().then_some(Strip::Dock).into_iter();
        let strips = strips.chain(p.windows()).map(|strip| {
            let tabs = p.tabs(strip).iter().map(|&t| match t == p.front(strip) {
                true => format!("[{t:?}]"),
                false => format!("{t:?}"),
            });
            let name = match strip {
                Strip::Dock => "dock",
                Strip::Tabs => "tabs",
                Strip::Own(_) => "own",
            };
            format!("{name} {}", tabs.collect::<Vec<_>>().join(" "))
        });
        strips.collect::<Vec<_>>().join(", ")
    }

    // ---- where a tool opens ---------------------------------------------------------------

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
            p.close(Context);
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
        // Closed, or with the Session tab in front.
        assert_eq!(may(&dock(Opens::Dock, &[])), [true, true]);
        assert_eq!(may(&dock(Opens::Dock, &[Context])), [true, true]);
        assert_eq!(may(&dock(Opens::Dock, &[Context, Diff])), [true, true]);
        // A hidden dock shows nothing, whatever its tabs.
        let mut hidden = dock(Opens::Dock, &[Diff, Files]);
        hidden.show_dock(false);
        assert_eq!(may(&hidden), [true, true]);
        // Another tool, or the tool itself with what the user has there.
        assert_eq!(may(&dock(Opens::Dock, &[Diff, Context])), [false, false]);
        assert_eq!(may(&dock(Opens::Dock, &[Files])), [false, false]);
        // One in a window counts too.
        let mut out = dock(Opens::Dock, &[Context, Diff]);
        out.take_out(Diff);
        assert_eq!(may(&out), [false, false]);
        // A new window only while Bunshn is in front.
        for opens in [Opens::Tabs, Opens::Windows] {
            assert_eq!(may(&dock(opens, &[])), [true, false], "{opens:?}");
        }
        let mut tabs = dock(Opens::Tabs, &[]);
        tabs.open(Context);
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
        let mut p = dock(Opens::Dock, &[Context, Diff, Files]);
        // One behind leaves the front as it is.
        assert_eq!(p.take_out(Files).unwrap().1, Left::Same);
        p.open(Diff);
        // The one before it comes to the front, as when a tab is closed.
        assert_eq!(p.take_out(Diff).unwrap().1, Left::Front(Context));
        assert_eq!(seen(&p), "dock [Context], own [Files], own [Diff]");
        // The last one: the chat gets the room.
        assert_eq!(p.take_out(Context).unwrap().1, Left::Nothing);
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
            for tool in [Context, Diff, Files] {
                p.open(tool);
            }
            p.open(Diff);
            assert_eq!(p.close(Files).unwrap().1, Left::Same);
            assert_eq!(p.close(Diff).unwrap().1, Left::Front(Context));
            p.open(Files);
            p.open(Context);
            assert_eq!(p.close(Context).unwrap().1, Left::Front(Files));
        }
    }

    #[test]
    fn the_next_tab_is_known_before_the_front_one_closes() {
        let mut p = dock(Opens::Dock, &[Context, Diff, Files]);
        assert_eq!(p.next_after(Context), Some(Diff));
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
        // An empty dock draws the Session tab.
        let mut p = closed();
        p.show_dock(true);
        assert_eq!([Files, Context].map(|t| p.on_show(t)), [false, true]);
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
        let mut p = dock(Opens::Tabs, &[Context]);
        p.open(Diff);
        p.open(Files);
        assert_eq!(p.close_window(Strip::Tabs), [Diff, Files]);
        assert_eq!(seen(&p), "dock [Context]");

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
        let mut p = dock(Opens::Dock, &[Context, Diff, Files]);
        p.open(Diff);
        p.take_out(Files);
        p.set_opens(Opens::Tabs);
        assert_eq!(seen(&p), "tabs Context [Diff] Files");
        p.set_opens(Opens::Windows);
        assert_eq!(seen(&p), "own [Context], own [Diff], own [Files]");
        p.set_opens(Opens::Tabs);
        assert_eq!(seen(&p), "tabs [Context] Diff Files");
        p.open(Files);
        p.take_back(Diff);
        p.set_opens(Opens::Dock);
        assert_eq!(seen(&p), "dock [Diff] Context Files");
        // Without a dock, the front of the window stays in front.
        p.set_opens(Opens::Tabs);
        p.open(Files);
        p.set_opens(Opens::Dock);
        assert_eq!(seen(&p), "dock Diff Context [Files]");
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
        assert_eq!(
            (p.tabs(Strip::Dock), p.dock_open()),
            (&[Context][..], false)
        );
    }

    #[test]
    fn tools_of_one_session_are_not_restored() {
        let restored = |tabs: &[PanelTab]| {
            let mut p = Places::docked(tabs);
            p.restore();
            seen(&p)
        };
        assert_eq!(restored(&[Preview, Diff, Log, Files]), "dock [Diff] Files");
        assert_eq!(restored(&[Log]), "dock [Context]");
        // The front tab is always in the strip.
        let file = r#"{"details_open":true,"panel_tab":"files","panel_tabs":["diff"]}"#;
        let mut p: Places = serde_json::from_str(file).unwrap();
        p.restore();
        assert_eq!(seen(&p), "dock Diff [Files]");
    }

    #[test]
    fn windows_are_there_again_after_a_start() {
        let again = |p: &Places| {
            let mut p: Places = serde_json::from_str(&serde_json::to_string(p).unwrap()).unwrap();
            p.restore();
            p
        };
        let mut p = dock(Opens::Tabs, &[Files]);
        for tool in [Diff, Scratch, Context] {
            p.open(tool);
        }
        p.open(Scratch);
        assert_eq!(
            seen(&again(&p)),
            "dock [Files], tabs Diff [Scratch] Context"
        );
        assert_eq!(again(&p), p);
        // The last one of the dock went out: the dock stays closed and empty.
        let mut p = dock(Opens::Dock, &[Diff]);
        p.take_out(Diff);
        let p = again(&p);
        assert_eq!(
            (seen(&p).as_str(), p.tabs(Strip::Dock)),
            ("own [Diff]", &[][..])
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
}
