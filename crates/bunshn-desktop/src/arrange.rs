//! Where a tool goes, by drag, button, command or agent: all of them change `Places` here. An
//! agent's change is done at once, one line above the message box says what, and Undo takes back
//! what nobody has changed since. The server is told where the tools are, so that an agent can ask
//! and a new device starts with the arrangement used last.

use std::collections::HashSet;
use std::time::Duration;

use bunshn_client::layout::{Change, Edge, GroupBy, Setting, Step, To, Tool};
use bunshn_protocol::{Request, Response, ThreadId};
use gpui_kit::component::{
    Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    notification::Notification,
};
use gpui_kit::*;
use serde_json::{Value, json};

use crate::env::EnvId;
use crate::place::{Places, Spot, Strip};
use crate::places_grid::Node;
use crate::settings::{Group, PanelTab};
use crate::sidebar::icon;
use crate::theme::{glyph, palette, text};
use crate::{BunshnApp, PANEL_MIN, View, layout, windows};

/// How many changes of agents can be taken back, one after the other.
const KEPT: usize = 20;
/// Dragging a divider is one change.
const QUIET: Duration = Duration::from_millis(600);

/// What an agent changed.
struct Done {
    before: Places,
    after: Places,
    /// The width of the tools beside the chat, as it was and as it is.
    width: (f32, f32),
    /// Each setting as it was, and as it is.
    settings: Vec<(Setting, Setting)>,
}

/// What a change of the layout is known by.
#[derive(Clone, PartialEq)]
struct Look {
    places: Places,
    width: f32,
    height: f32,
    settings: [Setting; 3],
}

#[derive(Default)]
pub(crate) struct Arranged {
    done: Vec<Done>,
    /// What the last change was, above the message box.
    line: Option<SharedString>,
    /// The servers that want to know where the tools are.
    takes: HashSet<EnvId>,
    told: Option<Look>,
    waits: bool,
    /// The arrangement used last has been asked for: nothing is told until it is here.
    asking: bool,
}

impl Arranged {
    /// The user goes on: the last change is accepted as it is.
    pub(crate) fn said(&mut self) {
        self.line = None;
    }
}

fn of(tool: Tool) -> PanelTab {
    match tool {
        Tool::Changes => PanelTab::Diff,
        Tool::Files => PanelTab::Files,
        Tool::Terminal => PanelTab::Terminal,
        Tool::SubThreads => PanelTab::Thread,
        Tool::Scratchpad => PanelTab::Scratch,
        Tool::Preview => PanelTab::Preview,
        Tool::Code => PanelTab::Code,
    }
}

fn name(tool: PanelTab) -> Option<&'static str> {
    Tool::ALL
        .into_iter()
        .find(|t| of(*t) == tool)
        .map(Tool::name)
}

fn spot(to: To) -> Spot {
    match to {
        To::Beside => Spot::Beside,
        To::Below => Spot::Below,
        To::With(t) => Spot::With(of(t)),
        To::Split(edge, t) => Spot::Split(edge, of(t)),
    }
}

/// "moved Terminal below the chat".
fn told(step: &Step) -> String {
    let label = |t: &Tool| of(*t).label();
    match step {
        Step::Open(t) => format!("opened {}", label(t)),
        Step::Close(t) => format!("closed {}", label(t)),
        Step::Move(t, to) => {
            let to = match to {
                To::Beside => "beside the chat".to_owned(),
                To::Below => "below the chat".to_owned(),
                To::With(o) => format!("to the tabs of {}", label(o)),
                To::Split(Edge::Left, o) => format!("to the left of {}", label(o)),
                To::Split(Edge::Right, o) => format!("to the right of {}", label(o)),
                To::Split(Edge::Above, o) => format!("above {}", label(o)),
                To::Split(Edge::Under, o) => format!("under {}", label(o)),
            };
            format!("moved {} {to}", label(t))
        }
        Step::Set(Setting::SideBySide(true)) => "put changes side by side".into(),
        Step::Set(Setting::SideBySide(false)) => "put changes in one column".into(),
        Step::Set(Setting::WrapLines(true)) => "turned line wrapping on".into(),
        Step::Set(Setting::WrapLines(false)) => "turned line wrapping off".into(),
        Step::Set(Setting::GroupThreads(GroupBy::None)) => "put all threads in one list".into(),
        Step::Set(Setting::GroupThreads(by)) => format!("grouped threads by {}", by.name()),
    }
}

/// "The agent opened Files and moved Terminal below the chat."
fn sentence(who: &str, steps: &[Step]) -> String {
    let all: Vec<String> = steps.iter().map(told).collect();
    let all = match all.as_slice() {
        [.., _] if all.len() > 1 => {
            let (last, rest) = all.split_last().expect("two");
            format!("{} and {last}", rest.join(", "))
        }
        _ => all.concat(),
    };
    format!("{who} {all}.")
}

/// A tree for an agent to read.
fn groups(tree: &Node<PanelTab>) -> Value {
    match tree {
        Node::Tabs { panes, front } => json!({
            "tools": panes.iter().filter_map(|t| name(*t)).collect::<Vec<_>>(),
            "in_front": panes.get(*front).and_then(|t| name(*t)),
        }),
        Node::Split { across, parts } => {
            let all: Vec<Value> = parts.iter().map(|(_, p)| groups(p)).collect();
            match across {
                true => json!({ "left_to_right": all }),
                false => json!({ "top_to_bottom": all }),
            }
        }
    }
}

/// What `layout_read` gives an agent.
fn shows(look: &Look) -> Value {
    let p = &look.places;
    let side = |strip: Strip| {
        // The chat's own panel is no tool of theirs.
        let tree = p.tree(strip).and_then(|t| t.keep(&|t| name(*t).is_some()));
        json!({
            "on_screen": p.is_shown(strip) && tree.is_some(),
            "groups": tree.as_ref().map(groups),
        })
    };
    let windows: Vec<Value> = (p.windows().into_iter())
        .map(|w| json!(p.tabs(w).into_iter().filter_map(name).collect::<Vec<_>>()))
        .collect();
    let closed = Tool::ALL.iter().filter(|t| p.place(of(**t)).is_none());
    let settings: serde_json::Map<String, Value> = (look.settings.iter())
        .map(|s| s.told())
        .map(|(name, value)| (name.to_owned(), value))
        .collect();
    json!({
        "beside_the_chat": side(Strip::Dock),
        "below_the_chat": side(Strip::Below),
        "in_windows": windows,
        "closed": closed.map(|t| t.name()).collect::<Vec<_>>(),
        "settings": settings,
    })
}

impl BunshnApp {
    /// The user puts `tool` there, opening it if it is closed.
    pub(crate) fn send_tool(
        &mut self,
        tool: PanelTab,
        to: Spot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut after = self.settings.places.clone();
        if let Err(why) = after.arrange(tool, to) {
            let note = format!("{} stays where it is: {why}.", tool.label());
            return window.push_notification(Notification::info(note), cx);
        }
        // Before `tool` goes, as when a tab closes: picking marks as read what was on show.
        self.pick_next(tool, window, cx);
        if self.settings.places.arrange(tool, to).is_err() {
            return;
        }
        if self.settings.places.tree(Strip::Dock).is_none() {
            self.settings.panel_max = false;
        }
        self.settings.side_open |= tool == PanelTab::Side;
        self.make_room(tool);
        if self.settings.places.is_docked(tool) {
            self.view = View::Chat;
            self.turn_to(tool);
        }
        self.load_tool(tool, window, cx);
        self.save_settings();
        if !self.at_home(tool, window, cx) {
            self.raise_tool(tool, cx);
        }
        cx.notify();
    }

    /// Groups beside each other each have the least width of a panel.
    fn make_room(&mut self, tool: PanelTab) {
        let places = &self.settings.places;
        if places.place(tool) == Some(Strip::Dock) {
            let columns = places.tree(Strip::Dock).map_or(1, Node::columns);
            let least = PANEL_MIN * columns as f32;
            self.set_panel_width(self.settings.panel_width.max(least));
        }
    }

    fn set_panel_width(&mut self, w: f32) {
        if self.settings.panel_width != w {
            self.settings.panel_width = w;
            // What is drawn has sizes of its own: made anew, it takes this one.
            self.shells.retain(|key, _| !key.ends_with("-dock"));
        }
    }

    fn setting_now(&self, like: Setting) -> Setting {
        match like {
            Setting::SideBySide(_) => Setting::SideBySide(self.settings.diff_split),
            Setting::WrapLines(_) => Setting::WrapLines(self.settings.wrap_code),
            Setting::GroupThreads(_) => Setting::GroupThreads(match self.settings.group {
                Group::Inbox => GroupBy::State,
                Group::Projects => GroupBy::Project,
                Group::Environment => GroupBy::Computer,
                Group::None => GroupBy::None,
            }),
        }
    }

    fn set_setting(&mut self, to: Setting, window: &mut Window, cx: &mut Context<Self>) {
        match to {
            Setting::SideBySide(on) => {
                self.settings.diff_split = on;
                self.diff.layout(on);
            }
            Setting::WrapLines(on) => self.set_wrap(on, window, cx),
            Setting::GroupThreads(by) => {
                let group = match by {
                    GroupBy::State => Group::Inbox,
                    GroupBy::Project => Group::Projects,
                    GroupBy::Computer => Group::Environment,
                    GroupBy::None => Group::None,
                };
                self.set_group(group, window, cx);
            }
        }
    }

    /// An agent may make this of the places: it moves nothing that the user is in, and hides no
    /// question. If it may, the chat stays in sight when the places are `new`.
    fn agent_may(&mut self, new: &Places, window: &Window, cx: &App) -> Result<(), String> {
        let now = &self.settings.places;
        let typed = |t: PanelTab| {
            let here = self.boards.focus(t).contains_focused(window, cx)
                || t == PanelTab::Thread && self.keyboard_pane(window, cx).is_some();
            let out = now.place(t).is_some_and(|s| !s.is_main());
            here || out && self.window_of(t, cx) == windows::front(cx)
        };
        for tool in PanelTab::EVERY {
            let Some(place) = now.place(tool) else {
                continue;
            };
            let moved = new.place(tool) != Some(place);
            let hidden = now.on_show(tool) && !new.on_show(tool);
            if (moved || hidden) && typed(tool) {
                return Err(format!("the user is in {} now", tool.label()));
            }
            if moved && new.place(tool).is_none() && tool == PanelTab::Preview && self.preview {
                return Err("the page in Preview would be lost".into());
            }
            let asks = || (self.waiting_here().iter()).any(|id| self.kid_beside(id, cx));
            if hidden && tool == PanelTab::Thread && asks() {
                return Err("a sub-thread asks the user something there".into());
            }
        }
        if new == now {
            return Ok(());
        }
        if new.windows().iter().any(|w| !now.windows().contains(w)) {
            return Err("that would open a window, which only the user does".into());
        }
        // What the new places do to the rest of the window.
        let filled = self.settings.panel_max || self.boards.narrow;
        let chat = !(filled && self.side_seen(Strip::Dock));
        let typed = self.keyboard_tool(window, cx).filter(|t| self.in_sight(*t));
        let in_nav = self.sidebar_shown && self.boards.nav.contains_focused(window, cx);
        let asks = self.in_sight(PanelTab::Thread)
            && (self.waiting_here().iter()).any(|id| self.kid_beside(id, cx));
        let (max, narrow, turned) = (
            self.settings.panel_max,
            self.boards.narrow,
            self.boards.turned,
        );
        let was_open = now.dock_open();
        let old = std::mem::replace(&mut self.settings.places, new.clone());
        if chat {
            self.boards.turned = false;
            self.settings.panel_max &= was_open || !new.dock_open();
        }
        let win_w = window.viewport_size().width.as_f32();
        self.sync_narrow(win_w);
        let (side_w, open) = (self.sidebar_width(cx), self.settings.sidebar_open);
        let nav = layout::plan(win_w, side_w, open, self.dock_kind()).sidebar;
        let why = if let Some(tool) = typed.filter(|t| !self.in_sight(*t)) {
            Some(format!(
                "the user is in {} now, and there would be no room for it",
                tool.label()
            ))
        } else if in_nav && !nav {
            Some("the user is in the navigation now, and there would be no room for it".into())
        } else if asks && !self.in_sight(PanelTab::Thread) {
            Some("a sub-thread asks the user something, and there would be no room for it".into())
        } else {
            None
        };
        self.settings.places = old;
        let Some(why) = why else {
            return Ok(());
        };
        self.settings.panel_max = max;
        (self.boards.narrow, self.boards.turned) = (narrow, turned);
        Err(why)
    }

    /// What an agent asks for: all of it or nothing, and never a window or the keyboard.
    fn agent_arranges(
        &mut self,
        who: &str,
        steps: &[Step],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let before = self.settings.places.clone();
        let width = self.settings.panel_width;
        let mut after = before.clone();
        for (i, step) in steps.iter().enumerate() {
            let fails = |why: &str| format!("steps[{i}]: {why}. Nothing was changed.");
            match *step {
                Step::Open(t) => {
                    let strip = after.goes_to(of(t));
                    if after.place(of(t)).is_none() && !strip.is_main() {
                        return Err(fails(
                            "the user opens tools in windows, and only the user opens one; move \
                             it beside or below the chat",
                        ));
                    }
                    after.open(of(t));
                }
                Step::Move(t, to) => after.arrange(of(t), spot(to)).map_err(fails)?,
                Step::Close(t) => {
                    after.close(of(t));
                }
                Step::Set(_) => {}
            }
        }
        let refused = |why: String| format!("{why}. Nothing was changed.");
        self.agent_may(&after, window, cx).map_err(refused)?;
        self.put_places(after.clone(), window, cx);
        let mut settings = Vec::new();
        for step in steps {
            if let Step::Set(to) = *step {
                let was = self.setting_now(to);
                if was != to {
                    settings.push((was, to));
                    self.set_setting(to, window, cx);
                }
            }
        }
        if before == after && settings.is_empty() {
            return Ok("It was like this already.".into());
        }
        let said = sentence(who, steps);
        self.arranged.done.push(Done {
            before,
            after,
            width: (width, self.settings.panel_width),
            settings,
        });
        if self.arranged.done.len() > KEPT {
            self.arranged.done.remove(0);
        }
        if self.arranged.line.replace(said.clone().into()).is_none() {
            // What stands above the line goes up.
            self.moved(cx);
        }
        self.save_settings();
        cx.notify();
        Ok(format!("Done. The user reads: {said}"))
    }

    /// These places now, without the keyboard and without turning from the chat.
    pub(crate) fn put_places(&mut self, new: Places, window: &mut Window, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.settings.places, new);
        let sides = [Strip::Dock, Strip::Below];
        if sides
            .iter()
            .any(|s| old.is_shown(*s) != self.settings.places.is_shown(*s))
        {
            // What stands above the message box moves: a click on its way answers nothing.
            self.moved(cx);
        }
        for tool in PanelTab::EVERY {
            if old.place(tool).is_some() && self.settings.places.place(tool).is_none() {
                self.boards.asked.retain(|t| *t != tool);
            }
            let came = self.settings.places.on_show(tool) && !old.on_show(tool);
            if came && (tool != PanelTab::Side || self.fills(tool)) {
                self.make_room(tool);
                self.load_tool(tool, window, cx);
                if !self.in_sight(tool) {
                    self.offer_tab(tool, None, cx);
                }
            }
        }
        if self.settings.places.tree(Strip::Dock).is_none() {
            self.settings.panel_max = false;
            self.boards.turned = false;
        }
    }

    /// Undo, by the user or the agent: gives what there is to say.
    fn undo_arranged(
        &mut self,
        agent: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let Some(last) = self.arranged.done.last() else {
            return Err("there is no change to take back".into());
        };
        let mut places = self.settings.places.clone();
        let back = places.back(&last.before, &last.after);
        if agent {
            self.agent_may(&places, window, cx)?;
        }
        let changed = places != self.settings.places;
        let last = self.arranged.done.pop().expect("there");
        self.put_places(places, window, cx);
        if self.settings.panel_width == last.width.1 {
            self.set_panel_width(last.width.0);
        }
        let mut settings = 0;
        for (was, is) in last.settings.into_iter().rev() {
            if self.setting_now(is) == is {
                self.set_setting(was, window, cx);
                settings += 1;
            }
        }
        if self.arranged.line.take().is_some() && agent {
            self.moved(cx);
        }
        self.save_settings();
        cx.notify();
        Ok(if changed || settings > 0 {
            let all: Vec<_> = back.iter().map(|t| t.label()).collect();
            match all.is_empty() {
                true => "Taken back.".into(),
                false => format!("Taken back: {}.", all.join(", ")),
            }
        } else {
            "The user has changed all of it since: nothing was taken back.".into()
        })
    }

    /// `EphemeralEvent::ArrangeLayout`.
    pub(crate) fn arrange_asked(
        &mut self,
        env: &EnvId,
        ask: u64,
        thread_id: &ThreadId,
        change: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = match Change::read(change) {
            Ok(Change::Steps(steps)) => {
                let other = self.selected.as_ref() != Some(thread_id);
                let its = (self.threads.iter()).find(|t| other && t.id == *thread_id);
                let who = match its {
                    Some(t) => format!("The agent of \u{201c}{}\u{201d}", t.title),
                    None => "The agent".to_owned(),
                };
                self.agent_arranges(&who, &steps, window, cx)
            }
            Ok(Change::Undo) => self.undo_arranged(true, window, cx),
            Err(e) => Err(e),
        };
        if result.is_ok() {
            // `layout_read` right after it is not to give what was.
            self.tell_layout(Some(env), cx);
        }
        if let Some(e) = self.env(env) {
            e.dispatch(Request::LayoutDone { ask, result });
        }
    }

    /// One line above the message box: what an agent changed, until the user goes on.
    pub(crate) fn render_arranged(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let said = self.arranged.line.clone()?;
        let pal = palette(cx);
        Some(
            div()
                .id("arranged")
                .debug_selector(|| "arranged".into())
                .flex()
                .items_center()
                .gap(px(8.))
                .mb(px(6.))
                .pl_3()
                .pr_1()
                .h(px(32.))
                .rounded(px(10.))
                .border_1()
                .border_color(pal.border)
                .text_size(px(text::MD))
                .text_color(pal.muted_fg)
                .child(
                    icon("panels-top-left")
                        .with_size(component::Size::Size(px(glyph::MD)))
                        .text_color(pal.muted_fg),
                )
                .child(
                    div()
                        .id("arranged-text")
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .tooltip(crate::panel::tip(said.to_string()))
                        .child(said),
                )
                .child(
                    Button::new("undo-arranged")
                        .debug_selector(|| "undo-arranged".into())
                        .label("Undo")
                        .ghost()
                        .xsmall()
                        .text_color(pal.primary)
                        .on_click(cx.listener(|app, _, window, cx| {
                            let _ = app.undo_arranged(false, window, cx);
                        })),
                )
                .child(
                    Button::new("keep-arranged")
                        .icon(icon("x"))
                        .ghost()
                        .xsmall()
                        .tooltip("Close")
                        .on_click(cx.listener(|app, _, _, cx| {
                            app.arranged.said();
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    // ---- what the server knows ---------------------------------------------------------------

    fn look(&self) -> Look {
        let like = [
            Setting::SideBySide(false),
            Setting::WrapLines(false),
            Setting::GroupThreads(GroupBy::None),
        ];
        Look {
            places: self.settings.places.clone(),
            width: self.settings.panel_width,
            height: self.settings.terminal_height,
            settings: like.map(|s| self.setting_now(s)),
        }
    }

    /// A server that wants to know where the tools are, on a new connection.
    pub(crate) fn takes_layout(&mut self, env: EnvId, cx: &mut Context<Self>) {
        self.arranged.takes.insert(env.clone());
        if !self.settings.new_device {
            return self.tell_layout(Some(&env), cx);
        }
        // A new device starts with the arrangement used last. Its own server may know of none,
        // and one that it pairs with later does.
        let Some(rx) = self.env(&env).and_then(|e| e.dispatch(Request::LastLayout)) else {
            return;
        };
        self.arranged.asking = true;
        let first = self.look();
        cx.spawn(async move |this, cx| {
            let reply = rx.recv().await.ok();
            let _ = this.update(cx, |app, cx| {
                app.arranged.asking = false;
                if let Some(Ok(Response::LastLayout(Some(kept)))) = reply
                    && app.look() == first
                {
                    app.start_with(&kept);
                    app.settings.new_device = false;
                    app.save_settings();
                    cx.notify();
                }
                app.tell_layout(None, cx);
            });
        })
        .detach();
    }

    fn start_with(&mut self, kept: &str) {
        let Ok(kept) = serde_json::from_str::<Value>(kept) else {
            return;
        };
        if let Ok(mut places) = serde_json::from_value::<Places>(kept["places"].clone()) {
            places.restore();
            self.settings.places = places;
        }
        let number = |key: &str| kept[key].as_f64().map(|n| n as f32);
        if let Some(w) = number("width").filter(|w| (PANEL_MIN..=crate::PANEL_MAX).contains(w)) {
            self.set_panel_width(w);
        }
        if let Some(h) = number("height").filter(|h| (120. ..=2000.).contains(h)) {
            self.settings.terminal_height = h;
        }
    }

    /// Something may have moved: called at each change of the app.
    pub(crate) fn sync_told(&mut self, cx: &mut Context<Self>) {
        let a = &self.arranged;
        if self.settings.new_device && a.told.as_ref().is_some_and(|told| *told != self.look()) {
            // It has an arrangement of its own now.
            self.settings.new_device = false;
            self.save_settings();
        }
        let a = &self.arranged;
        if a.takes.is_empty() || a.waits || a.asking || a.told.as_ref() == Some(&self.look()) {
            return;
        }
        self.arranged.waits = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(QUIET).await;
            let _ = this.update(cx, |app, cx| {
                app.arranged.waits = false;
                app.tell_layout(None, cx);
            });
        })
        .detach();
    }

    /// Say where the tools are, to `only` or to every server.
    fn tell_layout(&mut self, only: Option<&EnvId>, _: &mut Context<Self>) {
        if self.arranged.asking {
            return;
        }
        let look = self.look();
        let shows = shows(&look).to_string();
        let keep = json!({
            "places": look.places,
            "width": look.width,
            "height": look.height,
        });
        let to = self.arranged.takes.iter();
        for env in to.filter(|e| only.is_none_or(|o| o == *e)) {
            if let Some(e) = self.env(env) {
                e.dispatch(Request::TellLayout {
                    shows: shows.clone(),
                    keep: keep.to_string(),
                });
            }
        }
        // Told to one of several, the others still hear it.
        if only.is_none() || self.arranged.takes.len() == 1 {
            self.arranged.told = Some(look);
        }
    }
}

#[cfg(test)]
mod tests;
