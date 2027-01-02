//! F6 and the keyboard: from section to section, the chat, each group of tools and the navigation,
//! with a ring where the keyboard has gone. Inside the sub-threads' tool it goes from panel to
//! panel first (`panes.rs`).

use gpui_kit::*;

use crate::place::Strip;
use crate::settings::PanelTab;
use crate::theme::Palette;
use crate::{BunshnApp, View};

/// A part of the window that F6 stops at. A group of tools goes by the one in front.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Section {
    Chat,
    Tool(PanelTab),
    Nav,
}

/// Around a section. It takes no room and no clicks.
pub(crate) fn ring(pal: &Palette) -> impl IntoElement + use<> {
    deferred(
        div()
            .debug_selector(|| "ring".into())
            .absolute()
            .inset_0()
            .border_2()
            .border_color(pal.primary),
    )
}

impl BunshnApp {
    pub(crate) fn ring_on(&self, section: Option<Section>) -> bool {
        section.is_some() && self.boards.ring == section
    }

    fn sections(&self) -> Vec<Section> {
        let mut all = Vec::new();
        if !self.settings.panel_max || !self.side_seen(Strip::Dock) {
            all.push(Section::Chat);
            if self.side.margin.is_some() {
                all.push(Section::Tool(PanelTab::Side));
            }
        }
        if self.side_seen(Strip::Below) {
            all.extend(
                self.front_tools(Strip::Below)
                    .into_iter()
                    .map(Section::Tool),
            );
        }
        // In a narrow window they may be behind the chat: F6 turns to them.
        if self.settings.places.dock_open() {
            all.extend(self.front_tools(Strip::Dock).into_iter().map(Section::Tool));
        }
        if self.sidebar_shown {
            all.push(Section::Nav);
        }
        all
    }

    /// The tool that has the keyboard in this window.
    pub(crate) fn keyboard_tool(&self, window: &Window, cx: &App) -> Option<PanelTab> {
        let mut all = PanelTab::EVERY.into_iter();
        let has = |t: &PanelTab| self.boards.focus(*t).contains_focused(window, cx);
        all.find(has).or_else(|| {
            let pane = self.keyboard_pane(window, cx);
            pane.map(|_| PanelTab::Thread)
        })
    }

    fn section_now(&self, window: &Window, cx: &App) -> Section {
        if self.boards.nav.contains_focused(window, cx) {
            return Section::Nav;
        }
        (self.keyboard_tool(window, cx)).map_or(Section::Chat, Section::Tool)
    }

    /// The ring goes as soon as the keyboard is elsewhere. And a tool that is out of sight now has
    /// no keyboard: the window takes it back.
    pub(crate) fn sync_ring(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tool) = self.keyboard_tool(window, cx)
            && !self.in_sight(tool)
        {
            window.focus(&self.focus, cx);
        }
        let now = self.section_now(window, cx);
        self.boards.ring.take_if(|at| *at != now);
    }

    /// F6 and Shift+F6.
    pub(crate) fn step_section(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.view != View::Chat {
            return;
        }
        let all = self.sections();
        let now = self.section_now(window, cx);
        if now == Section::Tool(PanelTab::Thread) && self.step_pane(forward, window, cx) {
            return;
        }
        let at = all.iter().position(|s| *s == now);
        let next = match (at, forward) {
            (Some(at), true) => (at + 1) % all.len(),
            (Some(at), false) => (at + all.len() - 1) % all.len(),
            (None, _) => 0,
        };
        let Some(&to) = all.get(next) else {
            return;
        };
        self.boards.ring = Some(to);
        match to {
            Section::Chat => {
                self.boards.turned = false;
                self.input.clone().update(cx, |i, cx| i.focus(window, cx));
            }
            Section::Nav => {
                self.boards.nav_at = self.selected.clone();
                window.focus(&self.boards.nav, cx);
            }
            Section::Tool(tool) => {
                let beside = self.settings.places.place(tool) == Some(Strip::Dock);
                self.boards.turned = beside && self.fills(tool);
                let focus = match tool {
                    PanelTab::Terminal => self.term_focus.clone(),
                    _ => self.boards.focus(tool).clone(),
                };
                if tool != PanelTab::Thread || !self.step_pane(forward, window, cx) {
                    window.focus(&focus, cx);
                }
            }
        }
        cx.notify();
    }

    /// Up, Down and Enter in the navigation.
    pub(crate) fn nav_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.boards.nav.is_focused(window) || ev.keystroke.modifiers.modified() {
            return;
        }
        let all = self.nav_threads(cx);
        let now = self.boards.nav_at.as_ref();
        let at = now.and_then(|id| all.iter().position(|(_, t)| t == id));
        let to = match ev.keystroke.key.as_str() {
            "down" => at.map_or(0, |i| (i + 1).min(all.len().saturating_sub(1))),
            "up" => at.map_or(0, |i| i.saturating_sub(1)),
            "enter" => {
                if let Some((_, id)) = at.map(|i| all[i].clone()) {
                    self.open_thread(id, window, cx);
                }
                return cx.stop_propagation();
            }
            _ => return,
        };
        cx.stop_propagation();
        if let Some((row, id)) = all.get(to) {
            self.side_list.scroll_to_reveal_item(*row);
            self.boards.nav_at = Some(id.clone());
            cx.notify();
        }
    }
}
