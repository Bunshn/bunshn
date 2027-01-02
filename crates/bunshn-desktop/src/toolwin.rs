//! The windows of the tools: each draws one strip of `place.rs`, and `windows.rs` holds it. All
//! state is the app's; only the text boxes belong to the window they are made in, so they are made
//! again, with their text, where their tool is drawn next.

use gpui_kit::component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
    radio::{Radio, RadioGroup},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::keymap::{self, Cmd, with_hint};
use crate::place::{Opens, Places, Spot, Strip};
use crate::settings::PanelTab;
use crate::sidebar::icon;
use crate::theme::{glyph, layout, palette, text};
use crate::{BunshnApp, PANEL_LABELS, chrome, windows};

/// Those of the tools that can have one, and the one with tabs.
const WINDOWS: [Strip; 6] = [
    Strip::Tabs,
    Strip::Own(PanelTab::Side),
    Strip::Own(PanelTab::Scratch),
    Strip::Own(PanelTab::Diff),
    Strip::Own(PanelTab::Files),
    Strip::Own(PanelTab::Terminal),
];

/// Its place is saved under this: never rename one.
fn name(strip: Strip) -> Option<windows::Name> {
    Some(match strip {
        Strip::Tabs => "tools",
        Strip::Own(PanelTab::Side) => "session",
        Strip::Own(PanelTab::Scratch) => "scratchpad",
        Strip::Own(PanelTab::Diff) => "diff",
        Strip::Own(PanelTab::Files) => "files",
        Strip::Own(PanelTab::Terminal) => "terminal",
        Strip::Dock | Strip::Below | Strip::Own(_) => return None,
    })
}

/// The size of a window that was never open.
fn first_size(strip: Strip) -> Size<Pixels> {
    match strip {
        Strip::Tabs => size(px(900.), px(720.)),
        _ => size(px(680.), px(640.)),
    }
}

#[cfg(test)]
thread_local! {
    /// How often one of them was drawn.
    static DRAWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

struct ToolWindow {
    app: Entity<BunshnApp>,
    strip: Strip,
    focus: FocusHandle,
}

impl Render for ToolWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        DRAWN.with(|d| d.set(d.get() + 1));
        // Shortcuts need a focused element, as in the main window.
        if window.focused(cx).is_none() {
            cx.defer_in(window, |this, window, cx| window.focus(&this.focus, cx));
        }
        let (strip, focus) = (self.strip, self.focus.clone());
        self.app.update(cx, |app, cx| {
            app.render_tool_window(strip, &focus, window, cx)
        })
    }
}

/// It takes no keyboard: who opened it for the user raises it too.
fn open(app: Entity<BunshnApp>, strip: Strip, cx: &mut App) -> anyhow::Result<()> {
    let Some(name) = name(strip) else {
        return Ok(());
    };
    let mut options = chrome::window_options();
    options.focus = false;
    options.window_min_size = Some(size(px(360.), px(300.)));
    if let (Strip::Own(tool), Some(bar)) = (strip, &mut options.titlebar) {
        bar.title = Some(format!("{} - {}", tool.label(), chrome::app_name()).into());
    }
    windows::open(name, Some(first_size(strip)), options, cx, |window, cx| {
        let its = app.downgrade();
        windows::on_close(window, cx, move |window, cx| {
            let _ = its.update(cx, |app, cx| app.tool_window_closed(strip, window, cx));
            true
        });
        cx.new(|cx| ToolWindow {
            app,
            strip,
            focus: cx.focus_handle(),
        })
    })?;
    Ok(())
}

impl BunshnApp {
    /// Open the windows that `Places` has and close the others. Called at each change of the app:
    /// it does nothing while they are right.
    pub(crate) fn sync_windows(&mut self, cx: &mut Context<Self>) {
        let wrong = |places: &Places, cx: &App| -> Vec<Strip> {
            let want = places.windows();
            let there = |s: &Strip| name(*s).and_then(|n| windows::find(n, cx)).is_some();
            let wrong = WINDOWS.iter().filter(|s| want.contains(s) != there(s));
            wrong.copied().collect()
        };
        if !windows::ready(cx) || wrong(&self.settings.places, cx).is_empty() {
            return;
        }
        let app = cx.entity();
        // Drawing a window reads the app, which is at work now.
        cx.defer(move |cx| {
            for strip in wrong(&app.read(cx).settings.places, cx) {
                if let Some(window) = name(strip).and_then(|n| windows::find(n, cx)) {
                    let _ = window.update(cx, |_, window, cx| windows::close(window, cx));
                } else if let Err(e) = open(app.clone(), strip, cx) {
                    // Not tried again and again.
                    app.update(cx, |app, cx| {
                        app.settings.places.close_window(strip);
                        app.error = Some(format!("Could not open a window: {e}"));
                        cx.notify();
                    });
                }
            }
        });
    }

    pub(crate) fn in_main_window(&self, window: &Window) -> bool {
        window.window_handle() == self.main
    }

    /// The window that `tool` is drawn in: the main one for a closed tool too. None: its own is
    /// about to open.
    pub(crate) fn window_of(&self, tool: PanelTab, cx: &App) -> Option<AnyWindowHandle> {
        let place = self.settings.places.place(tool);
        match place.filter(|s| !s.is_main() && windows::ready(cx)) {
            Some(strip) => windows::find(name(strip)?, cx),
            None => Some(self.main),
        }
    }

    pub(crate) fn at_home(&self, tool: PanelTab, window: &Window, cx: &App) -> bool {
        self.window_of(tool, cx) == Some(window.window_handle())
    }

    /// Do `f` in the window of `tool`, where its text boxes are: now if this is it.
    pub(crate) fn in_tool(
        &mut self,
        tool: PanelTab,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.at_home(tool, window, cx) {
            self.house(tool, window, cx);
            return f(self, window, cx);
        }
        self.sync_windows(cx);
        let app = cx.entity();
        cx.defer(move |cx| {
            let its = app.read(cx);
            let home = its.window_of(tool, cx).unwrap_or(its.main);
            let _ = home.update(cx, |_, window, cx| {
                app.update(cx, |app, cx| {
                    app.house(tool, window, cx);
                    f(app, window, cx)
                })
            });
        });
    }

    /// The user asked for `tool`: its window comes to the front, with the keyboard.
    pub(crate) fn raise_tool(&mut self, tool: PanelTab, cx: &mut Context<Self>) {
        self.sync_windows(cx);
        let app = cx.entity();
        cx.defer(move |cx| {
            if let Some(window) = app.read(cx).window_of(tool, cx) {
                windows::raise(window, cx);
            }
        });
    }

    /// The text boxes of `tool` are made again if they belong to another window.
    fn house(&mut self, tool: PanelTab, window: &mut Window, cx: &mut Context<Self>) {
        let here = window.window_handle();
        let was = self.homes.insert(tool, here).unwrap_or(self.main);
        if was == here {
            return;
        }
        match tool {
            PanelTab::Files => {
                self.files_house(window, cx);
                self.code.house(window, cx);
                self.find_house(window, cx);
            }
            PanelTab::Scratch => self.pad_house(window, cx),
            PanelTab::Diff => self.diff_house(window, cx),
            _ => {}
        }
    }

    /// Before `tool` is drawn in `window`: what it needs belongs to this window, and is not older
    /// than what the server said.
    pub(crate) fn ready(&mut self, tool: PanelTab, window: &mut Window, cx: &mut Context<Self>) {
        self.house(tool, window, cx);
        self.comment_house(tool, window, cx);
        match tool {
            PanelTab::Files => {
                if self.files.stale {
                    self.files_sync(window, cx);
                }
                if self.code.stale {
                    self.code_sync(cx);
                }
            }
            PanelTab::Scratch if self.pads.stale => self.pad_show(window, cx),
            _ => {}
        }
    }

    /// The user closed a window, or it went with its last tool: then none is left to close.
    fn tool_window_closed(&mut self, strip: Strip, window: &Window, cx: &mut Context<Self>) {
        let here = window.window_handle();
        self.close_viewer_in(here, cx);
        let closed = self.settings.places.close_window(strip);
        self.settings.side_open &= !closed.contains(&PanelTab::Side);
        if !closed.is_empty() {
            self.save_settings();
        }
        cx.notify();
    }

    fn strip_of(&self, window: &Window, cx: &App) -> Option<Strip> {
        let here = Some(window.window_handle());
        let its = |s: &Strip| name(*s).and_then(|n| windows::find(n, cx)) == here;
        WINDOWS.into_iter().find(its)
    }

    /// The tool that the user is at goes to a window, or back to the chat: the one with the
    /// keyboard, or else the front one.
    pub(crate) fn move_front(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let front = |strip| self.side_seen(strip).then(|| self.front_tools(strip));
        let seen = || {
            let last = self.settings.places.front(Strip::Dock);
            let beside = front(Strip::Dock).unwrap_or_default();
            let last = beside.contains(&last).then_some(last);
            let below = || front(Strip::Below).unwrap_or_default();
            last.or(beside.first().copied())
                .or_else(|| below().first().copied())
        };
        let tool = match self.strip_of(window, cx) {
            Some(strip) => Some(self.settings.places.front(strip)),
            None if !self.in_main_window(window) => None,
            None => self.keyboard_tool(window, cx).or_else(seen),
        };
        if let Some(tool) = tool {
            self.move_tool(tool, window, cx);
        }
    }

    /// `tool` goes to a window, or back to the chat.
    pub(crate) fn move_tool(
        &mut self,
        tool: PanelTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !Places::can_leave(tool) {
            return;
        }
        let to = match self.settings.places.is_docked(tool) {
            true => Spot::Window,
            false => self.settings.places.home(tool),
        };
        self.send_tool(tool, to, window, cx);
    }

    /// The setting: every open tool moves at once. No window takes the keyboard.
    pub(crate) fn set_opens(&mut self, opens: Opens, cx: &mut Context<Self>) {
        // Hidden, or in the chat's margin, the chat's panel gets no window for this.
        if !self.fills(PanelTab::Side) {
            self.settings.places.close(PanelTab::Side);
        }
        self.settings.places.set_opens(opens);
        self.settings.panel_max &= self.settings.places.dock_open();
        self.save_settings();
        cx.notify();
    }

    /// Where tools open, for Settings.
    pub(crate) fn render_opens(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let now = self.settings.places.opens();
        RadioGroup::horizontal("tools-open-in")
            .child(Radio::new("tools-dock").label("Dock"))
            .child(Radio::new("tools-tabs").label("One window"))
            .child(Radio::new("tools-windows").label("Own windows"))
            .selected_index(Opens::ALL.iter().position(|o| *o == now))
            .on_click(cx.listener(|app, ix: &usize, _, cx| app.set_opens(Opens::ALL[*ix], cx)))
    }

    /// The button that moves a tool, there and back.
    pub(crate) fn render_move_button(&self, tool: PanelTab, cx: &mut Context<Self>) -> Button {
        let places = &self.settings.places;
        let (glyph, tip) = match (places.is_docked(tool), places.home(tool)) {
            (true, _) => ("picture-in-picture-2", "Own window"),
            (false, Spot::Below) => ("panel-right", "Below the chat"),
            (false, _) => ("panel-right", "Beside the chat"),
        };
        Button::new("move-tool")
            .icon(icon(glyph))
            .ghost()
            .tooltip(with_hint(tip, Cmd::MoveTool, cx))
            .on_click(cx.listener(move |app, _, window, cx| app.move_tool(tool, window, cx)))
    }

    fn render_tool_window(
        &mut self,
        strip: Strip,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tab = self.settings.places.front(strip);
        self.ready(tab, window, cx);
        let pal = palette(cx);
        let width = window.viewport_size().width.as_f32();
        let thread = self.selected_thread().cloned();
        let title = match (&thread, &self.draft) {
            (Some(t), _) => t.title.clone(),
            (None, Some(d)) => self.draft_title(d),
            (None, None) => String::new(),
        };
        let own = matches!(strip, Strip::Own(_));
        let name = own.then(|| {
            div()
                .id("tool-name")
                .flex()
                .flex_none()
                .h_full()
                .items_center()
                .gap(px(8.))
                .font_weight(FontWeight::MEDIUM)
                .child(icon(tab.glyph()).with_size(component::Size::Size(px(glyph::MD))))
                .child(self.tab_label(tab))
                .when(self.has_dot(tab), |d| {
                    // To what an agent shows there.
                    let go = cx.listener(move |app, _, window, cx| app.pick_tab(tab, window, cx));
                    d.child(crate::panel::dot(&pal))
                        .cursor_pointer()
                        .on_click(go)
                })
        });
        let tabs = (!own).then(|| {
            let all = self.settings.places.tabs(strip);
            let tabs = self.render_tabs(strip, &all, tab, width < PANEL_LABELS, cx);
            let clip = div().flex().h_full().min_w_0().flex_shrink_0();
            clip.max_w(relative(0.8)).overflow_hidden().child(tabs)
        });
        // No drag area holds what can be clicked.
        let (dotted, name) = match self.has_dot(tab) {
            true => (name, None),
            false => (None, name),
        };
        let title = div()
            .min_w_0()
            .truncate()
            .text_color(pal.muted_fg)
            .child(title);
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(layout::TOPBAR))
            .pl(px(chrome::reserved_left() + if own { 16. } else { 8. }))
            .pr(px(chrome::reserved_right() + 8.))
            .border_b_1()
            .border_color(pal.border)
            .text_size(px(text::MD))
            .children(tabs)
            .when(!own, |d| d.child(self.render_tools_menu(Some(tab), cx)))
            .children(dotted)
            .child(
                chrome::drag_region(div())
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .items_center()
                    .gap(px(12.))
                    .when(name.is_none(), |d| d.pl(px(12.)))
                    .children(name)
                    .child(title),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .child(self.render_move_button(tab, cx)),
            );
        let body = self.render_tab_body(tab, thread.as_ref(), width, window, cx);
        let viewer = self.render_viewer(window, cx);
        let root = div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .key_context("Bunshn")
            .track_focus(focus)
            .capture_any_mouse_down(cx.listener(|app, _, window, cx| app.note_press(window, cx)))
            .bg(pal.background)
            .text_color(pal.foreground)
            .text_size(px(self.settings.ui_font_size))
            .on_key_down(cx.listener(|app, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    app.close_viewer_in(window.window_handle(), cx);
                }
            }))
            .child(header)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .track_focus(self.boards.focus(tab))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |app, _, window, cx| app.click_tool(tab, window, cx)),
                    )
                    .child(body),
            )
            .children(chrome::caption_buttons(&pal, window))
            .children(viewer)
            .children(self.render_open_in(window));
        keymap::handlers(root, cx).into_any_element()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    // Not the one of gpui-kit's glob import.
    use core::prelude::v1::test;

    use bunshn_protocol::{
        DirEntry, FileText, Request, Response, ScratchPage, ShownPlace, ThreadId, ThreadStatus,
    };
    use gpui_kit::component::input::EditorState;
    use gpui_kit::{Entity, TestAppContext, VisualTestContext, WindowVisibility};

    use super::*;
    use crate::drawn;
    use crate::settings::ScratchView;

    use PanelTab::{Diff, Files, Scratch, Side};

    fn id(n: usize) -> ThreadId {
        ThreadId(format!("t{n}"))
    }

    /// The app with two threads, the first open, and a server that has every file.
    pub(crate) struct Bunshn<'a> {
        pub(crate) app: Entity<BunshnApp>,
        pub(crate) cx: &'a mut VisualTestContext,
        pub(crate) asked: async_channel::Receiver<crate::net::Cmd>,
        pub(crate) main: AnyWindowHandle,
    }

    /// What a server with every file says.
    fn usual(req: &Request) -> Option<Response> {
        Some(match req {
            Request::ListDir { path, .. } if path.is_empty() => Response::Dir(vec![DirEntry {
                name: "a.rs".into(),
                is_dir: false,
                size: 4,
            }]),
            Request::ReadFile { path, thread_id } => Response::File(FileText {
                path: path.clone(),
                size: 4,
                text: Some(format!("one\ntwo\n{thread_id:?}\n")),
                truncated: false,
                version: Some("1".into()),
            }),
            Request::WriteFile { .. } => {
                let version = "2".into();
                Response::Written(bunshn_protocol::Written::Saved { version })
            }
            Request::GetScratch { .. } => Response::Scratch(vec![page(1, "# Plan\n")]),
            Request::SetScratch { text, .. } => Response::Scratch(vec![page(2, text)]),
            _ => return None,
        })
    }

    impl<'a> Bunshn<'a> {
        pub(crate) fn new(cx: &'a mut TestAppContext) -> Self {
            Self::with(Places::default(), cx)
        }

        pub(crate) fn with(places: Places, cx: &'a mut TestAppContext) -> Self {
            let (app, cx) = drawn::app(cx);
            let (cmds, asked) = async_channel::unbounded();
            app.update_in(cx, |app, window, cx| {
                let env = app.envs[0].cfg.id.clone();
                app.put_project(env, drawn::project("p", "t9"));
                app.envs[0].cmds = cmds;
                app.envs[0].status = crate::net::Status::Connected;
                app.threads = vec![drawn::working(1), drawn::working(2)].into();
                for t in &mut app.threads {
                    t.status = ThreadStatus::Idle;
                }
                app.settings.places = places;
                app.settings.scratch_view = ScratchView::Source;
                app.select(id(1), window, cx);
                window.activate_window();
            });
            let main = app.read_with(cx, |app, _| app.main);
            let mut b = Bunshn {
                app,
                cx,
                asked,
                main,
            };
            b.serve();
            b
        }

        /// Answer what was asked. Gives the texts that were saved.
        pub(crate) fn serve(&mut self) -> Vec<String> {
            let mut saved = Vec::new();
            self.cx.run_until_parked();
            while let Ok(cmd) = self.asked.try_recv() {
                let Some(answer) = usual(&cmd.req) else {
                    continue;
                };
                if let Request::WriteFile { text, .. } | Request::SetScratch { text, .. } = cmd.req
                {
                    saved.push(text);
                }
                let _ = cmd.reply.try_send(Ok(answer));
                self.cx.run_until_parked();
            }
            saved
        }

        pub(crate) fn act<R>(
            &mut self,
            f: impl FnOnce(&mut BunshnApp, &mut Window, &mut Context<BunshnApp>) -> R,
        ) -> R {
            let (app, main) = (self.app.clone(), self.main);
            let done = main.update(self.cx, |_, window, cx| {
                app.update(cx, |app, cx| f(app, window, cx))
            });
            self.cx.run_until_parked();
            done.unwrap()
        }

        /// The same in the window of `strip`.
        fn act_in<R>(
            &mut self,
            strip: Strip,
            f: impl FnOnce(&mut BunshnApp, &mut Window, &mut Context<BunshnApp>) -> R,
        ) -> R {
            let (app, at) = (self.app.clone(), self.find(strip).expect("no window"));
            let done = at.update(self.cx, |_, window, cx| {
                app.update(cx, |app, cx| f(app, window, cx))
            });
            self.cx.run_until_parked();
            done.unwrap()
        }

        fn find(&mut self, strip: Strip) -> Option<AnyWindowHandle> {
            self.cx.update(|_, cx| windows::find(name(strip)?, cx))
        }

        /// The windows of tools that are there.
        pub(crate) fn there(&mut self) -> Vec<Strip> {
            let all = WINDOWS.into_iter();
            all.filter(|s| self.find(*s).is_some()).collect()
        }

        fn front(&mut self) -> Option<AnyWindowHandle> {
            let all = self.cx.windows();
            let active = |w: &AnyWindowHandle, cx: &mut VisualTestContext| {
                w.update(cx, |_, w, _| w.is_window_active()).unwrap()
            };
            all.into_iter().find(|w| active(w, self.cx))
        }

        /// The window in front, and what has the keyboard in each.
        pub(crate) fn keyboard(&mut self) -> (Option<AnyWindowHandle>, Vec<Option<FocusHandle>>) {
            let all = self.cx.windows();
            let focused = all.iter().map(|w| {
                let focused = w.update(self.cx, |_, window, cx| window.focused(cx));
                focused.unwrap()
            });
            let focused = focused.collect();
            (self.front(), focused)
        }

        /// The user presses something in the window of Diff, and writes in a file before `answer`
        /// comes: that brings nothing to the front and moves no focus. Gives the window that the
        /// press itself brought to the front.
        pub(crate) fn late(
            &mut self,
            press: impl FnOnce(&mut BunshnApp, &mut Window, &mut Context<BunshnApp>),
            answer: impl Fn(&Request) -> Option<Response>,
        ) -> Option<AnyWindowHandle> {
            self.opens(Opens::Windows);
            self.type_in_file("mine ");
            self.act(|app, window, cx| app.pick_tab(Diff, window, cx));
            self.serve();
            self.act_in(Strip::Own(Diff), press);
            let front = self.front();
            let files = self.find(Strip::Own(Files)).unwrap();
            let _ = files.update(self.cx, |_, window, _| window.activate_window());
            self.write("more ");
            self.act(|app, window, cx| window.focus(&app.focus, cx));
            let before = self.keyboard();
            assert_eq!(before.0, Some(files));
            let (mut answered, mut left) = (0, Vec::new());
            while let Ok(cmd) = self.asked.try_recv() {
                match answer(&cmd.req) {
                    Some(answer) => {
                        cmd.reply.try_send(Ok(answer)).unwrap();
                        answered += 1;
                    }
                    None => match usual(&cmd.req) {
                        Some(answer) => _ = cmd.reply.try_send(Ok(answer)),
                        None => left.push(cmd),
                    },
                }
                self.cx.run_until_parked();
            }
            assert!(answered > 0, "nothing was asked");
            assert_eq!(self.keyboard(), before);
            front
        }

        pub(crate) fn dots(&mut self) -> Vec<PanelTab> {
            let dots = |app: &BunshnApp| app.offers.dots.iter().map(|(t, _)| *t).collect();
            self.app.read_with(self.cx, |app, _| dots(app))
        }

        pub(crate) fn opens(&mut self, opens: Opens) {
            self.act(|app, _, cx| app.set_opens(opens, cx));
        }

        /// Open `a.rs`, and type in it where it is.
        pub(crate) fn type_in_file(&mut self, words: &str) {
            self.act(|app, window, cx| app.open_file_at("a.rs".into(), 0, 0, window, cx));
            self.serve();
            self.write(words);
        }

        /// The editor of `a.rs`.
        pub(crate) fn editor(&mut self) -> Entity<EditorState> {
            let open = |app: &BunshnApp| app.file_editor(app.selected.as_ref()?, "a.rs");
            self.app.read_with(self.cx, |app, _| open(app)).unwrap()
        }

        pub(crate) fn write(&mut self, words: &str) {
            let e = self.editor();
            let words = words.to_owned();
            let home = self
                .cx
                .update(|_, cx| self.app.read(cx).window_of(Files, cx));
            let _ = home.unwrap().update(self.cx, |_, window, cx| {
                e.update(cx, |e, cx| {
                    e.focus(window, cx);
                    e.insert(words, window, cx);
                })
            });
            self.cx.run_until_parked();
        }

        pub(crate) fn text(&mut self) -> String {
            let e = self.editor();
            e.read_with(self.cx, |e, _| e.value().to_string())
        }

        pub(crate) fn second(&mut self) {
            self.cx
                .executor()
                .advance_clock(std::time::Duration::from_millis(1100));
            self.cx.run_until_parked();
        }
    }

    fn page(version: i64, text: &str) -> ScratchPage {
        ScratchPage {
            id: 1,
            text: text.into(),
            version: version as _,
            by: None,
            mark: 0,
            web: false,
        }
    }

    /// What a card leads to opens in the window of its tool, and a report in its place.
    #[gpui_kit::test]
    fn a_sub_threads_card_works_with_tools_in_windows(cx: &mut TestAppContext) {
        use bunshn_protocol::{Role, Workspace};
        let mut b = Bunshn::new(cx);
        b.opens(Opens::Windows);
        let place = ShownPlace::File {
            path: "docs/plan.md".into(),
            line: None,
        };
        b.act(|app, window, cx| {
            app.threads[1].parent_id = Some(id(1));
            app.threads[1].origin = Some(bunshn_protocol::ThreadOrigin::Agent);
            app.threads[1].workspace = Workspace::Folder {
                path: "/work/t2".into(),
            };
            app.open_document(&id(2), place, window, cx);
        });
        b.serve();
        assert!(b.find(Strip::Own(Files)).is_some());
        let shown = b.app.read_with(b.cx, |app, _| app.shown_file());
        assert_eq!(shown, Some((id(2), "docs/plan.md".into())));
        // The sub-thread has a report of its own.
        let text = "[Bunshn] Child thread \u{201c}Look\u{201d} (01890a5d-ac96-774b-bcce-b302099a8057) finished. Its reply:\n\nAll is well.";
        let key = b.act(|app, window, cx| {
            let mut tl = crate::timeline::TimelineState::default();
            let item = crate::timeline::Item::message(Role::User, text.into(), 1);
            let key = item.key();
            tl.items.push(item);
            app.kids.tl.insert(id(2), tl);
            app.open_kid_panel(id(2), window, cx);
            key
        });
        b.serve();
        // Its chat always stays beside the one above it.
        b.act(|app, _, cx| app.fold_report(key, true, Some(id(2)), cx));
        let mut at = VisualTestContext::from_window(b.main, b.cx);
        at.simulate_resize(gpui_kit::size(px(1600.), px(900.)));
        at.update(|window, cx| window.draw(cx).clear(cx));
        let foot: &'static str = Box::leak(format!("report-foot-{key}").into_boxed_str());
        assert!(at.debug_bounds(foot).is_some(), "it is open");
    }

    #[gpui_kit::test]
    fn a_new_setting_moves_the_windows_and_takes_no_keyboard(cx: &mut TestAppContext) {
        let mut b = Bunshn::with(Places::docked(&[Scratch, Diff, Files]), cx);
        assert_eq!(b.there(), []);
        b.opens(Opens::Windows);
        let own = [Scratch, Diff, Files].map(Strip::Own);
        assert_eq!(b.there(), own);
        assert_eq!(b.front(), Some(b.main));
        b.opens(Opens::Tabs);
        assert_eq!(b.there(), [Strip::Tabs]);
        assert_eq!(b.front(), Some(b.main));
        b.opens(Opens::Dock);
        assert_eq!(b.there(), []);
        b.act(|app, _, _| assert_eq!(app.settings.places.tabs(Strip::Dock).len(), 3));
    }

    #[gpui_kit::test]
    fn a_tool_goes_out_and_back(cx: &mut TestAppContext) {
        let mut b = Bunshn::with(Places::docked(&[Diff, Files]), cx);
        let run = |app: &mut BunshnApp, window: &mut Window, cx: &mut Context<BunshnApp>| {
            app.run(Cmd::MoveTool, window, cx)
        };
        b.act(run);
        assert_eq!(b.there(), [Strip::Own(Diff)]);
        assert_eq!(b.front(), b.find(Strip::Own(Diff)), "the user asked for it");
        b.act(|app, _, _| assert_eq!(app.settings.places.front(Strip::Dock), Files));
        // The last one: the chat gets the room.
        b.act(run);
        b.act(|app, _, _| assert!(!app.settings.places.dock_open()));
        b.act_in(Strip::Own(Diff), run);
        assert_eq!(b.there(), [Strip::Own(Files)]);
        assert_eq!(b.front(), Some(b.main));
        b.act(|app, _, _| assert!(app.diff_open() && app.settings.places.dock_open()));
        // Picked in the "+" menu, a tool in a window comes to the front.
        b.act(|app, window, cx| app.pick_tab(Files, window, cx));
        assert_eq!(b.front(), b.find(Strip::Own(Files)));
    }

    #[gpui_kit::test]
    fn typed_text_in_a_file_goes_along(cx: &mut TestAppContext) {
        let mut b = Bunshn::new(cx);
        b.type_in_file("mine ");
        let typed = b.text();
        assert!(typed.starts_with("mine one"), "{typed}");
        for opens in [Opens::Windows, Opens::Tabs, Opens::Dock] {
            let old = b.editor();
            b.opens(opens);
            // In one window it may be behind another tab, and is not drawn there yet.
            b.act(|app, window, cx| app.pick_tab(Files, window, cx));
            assert_ne!(b.editor(), old, "{opens:?}: a box of its window");
            assert_eq!(b.text(), typed, "{opens:?}");
            let at = b.editor().read_with(b.cx, |e, _| e.selected_range());
            assert_eq!(at, 5..5, "the cursor too");
        }
        // It is still the file's: what is typed now is saved.
        b.serve();
        b.opens(Opens::Windows);
        b.write("and ");
        b.act(|app, window, cx| app.save_shown(window, cx));
        assert_eq!(b.serve().last().unwrap(), &b.text());
    }

    #[gpui_kit::test]
    fn a_file_is_not_saved_while_the_user_types_in_its_window(cx: &mut TestAppContext) {
        let mut b = Bunshn::new(cx);
        b.opens(Opens::Windows);
        b.type_in_file("mine ");
        b.second();
        assert_eq!(b.serve(), [""; 0], "in the middle of a word");
        // Closing its window closes the tool. The text stays, and is saved.
        let typed = b.text();
        b.act_in(Strip::Own(Files), windows_close);
        assert_eq!(b.there(), []);
        b.act(|app, _, _| assert_eq!(app.settings.places.place(Files), None));
        b.second();
        assert_eq!(b.serve().last(), Some(&typed));
        b.act(|app, window, cx| app.pick_tab(Files, window, cx));
        assert_eq!(b.there(), [Strip::Own(Files)]);
        assert_eq!(b.text(), typed);
    }

    /// What the close button does.
    fn windows_close(_: &mut BunshnApp, window: &mut Window, cx: &mut Context<BunshnApp>) {
        let at = window.window_handle();
        cx.defer(move |cx| {
            let _ = at.update(cx, |_, window, cx| windows::close(window, cx));
        });
    }

    #[gpui_kit::test]
    fn what_is_typed_in_a_window_is_kept_at_quit(cx: &mut TestAppContext) {
        let mut b = Bunshn::new(cx);
        let dir = std::env::temp_dir().join(format!("bunshn-toolwin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        b.app.update(b.cx, |app, _| app.load_unsent(&dir));
        b.opens(Opens::Windows);
        b.type_in_file("mine ");
        // The server is gone, so only this computer's disk is left.
        b.act(|app, _, cx| {
            app.envs[0].status = crate::net::Status::Disconnected(String::new());
            drop(app.save_unsent_at_quit(cx));
        });
        b.app.update(b.cx, |app, _| {
            app.edits = Default::default();
            app.load_edits();
            let kept = app.unsaved_text(&(id(1), "a.rs".into()));
            assert!(kept.unwrap().starts_with("mine one"));
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui_kit::test]
    fn a_page_goes_along_and_news_go_to_its_window(cx: &mut TestAppContext) {
        let mut b = Bunshn::new(cx);
        b.act(|app, window, cx| app.pick_tab(Scratch, window, cx));
        b.serve();
        let editor = |b: &mut Bunshn| b.app.read_with(b.cx, |app, _| app.pad_editor()).unwrap();
        let old = editor(&mut b);
        old.update_in(b.cx, |e, window, cx| e.insert("mine ", window, cx));
        b.cx.run_until_parked();
        b.act(|app, window, cx| app.run(Cmd::MoveTool, window, cx));
        let new = editor(&mut b);
        assert_ne!(new, old);
        let text = |b: &mut Bunshn| new.read_with(b.cx, |e, _| e.value().to_string());
        assert_eq!(text(&mut b), "mine # Plan\n");
        // The server is heard in the main window.
        b.act(|app, window, cx| {
            let changed = ScratchPage {
                by: Some(id(2)),
                ..page(5, "# Plan\nmore\n")
            };
            let ev = bunshn_protocol::EphemeralEvent::ScratchChanged {
                thread_id: id(1),
                page: changed,
            };
            let env = app.envs[0].cfg.id.clone();
            app.apply(env, crate::net::NetEvent::Ephemeral(ev), window, cx);
        });
        assert_eq!(editor(&mut b), new, "no other box");
        assert_eq!(text(&mut b), "mine # Plan\nmore\n");
        b.act_in(Strip::Own(Scratch), windows_close);
        b.second();
        assert_eq!(b.serve(), ["mine # Plan\nmore\n"]);
    }

    #[gpui_kit::test]
    fn the_boxes_of_the_other_tools_go_along(cx: &mut TestAppContext) {
        let mut b = Bunshn::with(Places::docked(&[Files, Diff]), cx);
        b.act(|app, window, cx| {
            let query = app.code.query.clone();
            query.update(cx, |q, cx| q.set_value("needle", window, cx));
            let file = app.file_find.query.clone();
            file.update(cx, |q, cx| q.set_value("hay", window, cx));
            let c = bunshn_client::review::Comment::new("a.rs", 1..=1, false, vec!["one".into()]);
            app.start_comment(Diff, c, window, cx);
            app.review.type_in_draft("why?", window, cx);
        });
        for (opens, home) in [
            (Opens::Windows, None),
            (Opens::Tabs, Some(Strip::Tabs)),
            (Opens::Dock, Some(Strip::Dock)),
        ] {
            b.opens(opens);
            for tool in [Files, Diff] {
                b.act(|app, window, cx| app.pick_tab(tool, window, cx));
                let at = match home.unwrap_or(Strip::Own(tool)) {
                    Strip::Dock => b.main,
                    strip => b.find(strip).unwrap(),
                };
                b.act(|app, _, cx| {
                    assert_eq!(app.homes.get(&tool).copied().unwrap_or(app.main), at);
                    assert_eq!(app.code.query.read(cx).value(), "needle");
                    assert_eq!(app.file_find.query.read(cx).value(), "hay");
                    let to = app.unsent.to.clone().unwrap();
                    let said = app.review.with_draft(&to, cx);
                    assert_eq!(said[0].text, "why?", "{opens:?}");
                });
            }
        }
    }

    #[gpui_kit::test]
    fn the_windows_follow_the_open_thread(cx: &mut TestAppContext) {
        let mut b = Bunshn::new(cx);
        b.opens(Opens::Windows);
        b.type_in_file("mine ");
        let (typed, front) = (b.text(), b.front());
        b.act(|app, window, cx| {
            app.select(id(2), window, cx);
            assert!(app.files.stale, "its own window loads it");
        });
        assert_eq!(b.serve().last(), Some(&typed), "saved as it is left");
        b.act(|app, _, _| assert_eq!(app.files.thread, Some(id(2))));
        assert_eq!(b.there(), [Strip::Own(Files)]);
        b.act(|app, window, cx| app.open_file_at("a.rs".into(), 0, 0, window, cx));
        b.serve();
        assert!(b.text().contains("t2"));
        b.act(|app, window, cx| app.select(id(1), window, cx));
        b.serve();
        assert!(b.text().contains("t1"));
        assert_eq!(b.front(), front);
    }

    #[gpui_kit::test]
    fn an_agent_gives_a_dot_and_opens_nothing(cx: &mut TestAppContext) {
        for opens in [Opens::Dock, Opens::Tabs, Opens::Windows] {
            let mut b = Bunshn::new(cx);
            b.opens(opens);
            b.act(|app, window, cx| {
                app.input.update(cx, |i, cx| i.focus(window, cx));
                let place = ShownPlace::File {
                    path: "a.rs".into(),
                    line: Some(2),
                };
                app.agent_shows(&id(1), place, cx);
            });
            b.serve();
            assert_eq!((b.there(), b.dots()), (vec![], vec![Files]));
            assert_eq!(b.front(), Some(b.main));
            b.act(|app, window, cx| {
                assert!(!app.settings.places.any_on_show());
                assert!(app.input.read(cx).focus_handle(cx).is_focused(window));
                app.pick_tab(Files, window, cx);
            });
            b.serve();
            assert_eq!(b.dots(), []);
            let line = b.editor().read_with(b.cx, |e, _| e.cursor_position().line);
            assert_eq!(line, 1, "{opens:?}: the dot leads there");
            b.opens(Opens::Dock);
        }
    }

    #[gpui_kit::test]
    fn a_closed_window_closes_its_tools(cx: &mut TestAppContext) {
        let mut b = Bunshn::new(cx);
        b.opens(Opens::Tabs);
        for tool in [Diff, Files, Side] {
            b.act(|app, window, cx| app.pick_tab(tool, window, cx));
        }
        b.act_in(Strip::Tabs, |app, window, cx| {
            app.close_panel_tab(Side, window, cx)
        });
        assert_eq!(b.there(), [Strip::Tabs]);
        b.act_in(Strip::Tabs, windows_close);
        assert_eq!(b.there(), []);
        b.act(|app, _, _| assert!(!app.settings.places.any_on_show()));
        // Its last tab closes the window too.
        b.act(|app, window, cx| app.pick_tab(Diff, window, cx));
        assert_eq!(b.there(), [Strip::Tabs]);
        b.act_in(Strip::Tabs, |app, window, cx| {
            app.close_panel_tab(Diff, window, cx)
        });
        assert_eq!(b.there(), []);
    }

    #[gpui_kit::test]
    fn the_windows_of_last_time_are_there_at_a_start(cx: &mut TestAppContext) {
        let mut p = Places::docked(&[Diff, Files]);
        p.take_out(Files);
        let mut p: Places = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        p.restore();
        let mut b = Bunshn::with(p, cx);
        assert_eq!(b.there(), [Strip::Own(Files)]);
        assert_eq!(b.front(), Some(b.main), "the keyboard stays there");
        b.act(|app, _, _| assert!(app.diff_open()));
    }

    #[gpui_kit::test]
    fn what_is_about_the_chat_goes_to_the_main_window(cx: &mut TestAppContext) {
        let mut b = Bunshn::new(cx);
        b.opens(Opens::Windows);
        b.act(|app, window, cx| app.pick_tab(Diff, window, cx));
        assert_ne!(b.front(), Some(b.main));
        b.act_in(Strip::Own(Diff), |app, window, cx| {
            app.open_thread(id(2), window, cx)
        });
        assert_eq!(b.front(), Some(b.main));
        b.act(|app, _, _| assert_eq!(app.selected, Some(id(2))));
        b.act(|app, window, cx| app.pick_tab(Diff, window, cx));
        b.act_in(Strip::Own(Diff), |app, window, cx| {
            app.run(Cmd::NewThread, window, cx)
        });
        assert_eq!(b.front(), Some(b.main));
        b.act(|app, window, cx| {
            assert!(app.draft.is_some());
            assert!(app.input.read(cx).focus_handle(cx).is_focused(window));
        });
    }

    #[gpui_kit::test]
    fn the_tools_go_on_while_the_main_window_is_hidden(cx: &mut TestAppContext) {
        let mut b = Bunshn::new(cx);
        b.opens(Opens::Windows);
        b.act(|app, window, cx| app.open_file_at("a.rs".into(), 0, 0, window, cx));
        b.serve();
        let main = b.main;
        b.cx.simulate_window_visibility_change(main, WindowVisibility::Hidden);
        // A turn ends: the file is read again, drawn by its own window.
        b.act(|app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            let ev = bunshn_protocol::Event::FilesReverted {
                thread_id: id(1),
                paths: Vec::new(),
            };
            app.apply(env, crate::net::NetEvent::Event(ev), window, cx);
        });
        let read = |r: Request| matches!(r, Request::ReadFile { .. });
        let asked = std::iter::from_fn(|| b.asked.try_recv().ok());
        assert!(asked.map(|c| c.req).any(read));
        b.write("mine ");
        assert!(b.text().starts_with("mine "));
    }

    #[gpui_kit::test]
    fn idle_windows_are_not_drawn(cx: &mut TestAppContext) {
        let mut b = Bunshn::with(Places::docked(&[Files, Diff, Scratch]), cx);
        b.opens(Opens::Windows);
        b.act(|app, window, cx| app.open_file_at("a.rs".into(), 0, 0, window, cx));
        // Back in the chat, with the cursor still in the file.
        let _ = b.main.update(b.cx, |_, window, _| window.activate_window());
        for _ in 0..8 {
            b.serve();
            b.second();
        }
        let drawn = || DRAWN.with(|d| d.get());
        let before = drawn();
        assert!(before >= 3);
        for _ in 0..10 {
            b.second();
        }
        assert_eq!(drawn(), before, "nothing changed");
        b.act(|_, _, cx| cx.notify());
        assert_eq!(drawn(), before + 3, "each once");
    }

    #[gpui_kit::test]
    fn a_file_takes_the_keyboard_unless_the_user_went_on(cx: &mut TestAppContext) {
        let mut b = Bunshn::new(cx);
        for (path, goes_on) in [("a.rs", false), ("b.rs", true)] {
            b.act(|app, window, cx| {
                app.open_file_at(path.into(), 1, 0, window, cx);
                if goes_on {
                    app.input.update(cx, |i, cx| i.focus(window, cx));
                }
            });
            b.serve();
            b.act(|app, window, cx| {
                let editor = app.file_editor(&id(1), path).unwrap().read(cx);
                assert_eq!(editor.cursor_position().line, 1);
                assert_eq!(editor.focus_handle(cx).is_focused(window), !goes_on);
                let box_ = app.input.read(cx).focus_handle(cx);
                assert_eq!(box_.is_focused(window), goes_on);
            });
        }
    }

    #[gpui_kit::test]
    fn the_server_gets_at_quit_what_was_typed_in_the_windows(cx: &mut TestAppContext) {
        let mut b = Bunshn::with(Places::docked(&[Diff, Scratch]), cx);
        b.opens(Opens::Windows);
        b.act(|app, window, cx| app.pick_tab(Scratch, window, cx));
        b.serve();
        b.act_in(Strip::Own(Scratch), |app, window, cx| {
            let editor = app.pad_editor().unwrap();
            editor.update(cx, |e, cx| e.insert("mine ", window, cx));
        });
        b.act_in(Strip::Own(Diff), |app, window, cx| {
            let c = bunshn_client::review::Comment::new("a.rs", 1..=1, false, vec!["one".into()]);
            app.start_comment(Diff, c, window, cx);
        });
        b.act_in(Strip::Own(Diff), |app, window, cx| {
            app.review.type_in_draft("why?", window, cx)
        });
        while b.asked.try_recv().is_ok() {}
        drawn::quit(b.cx);
        let (mut pages, mut boxes) = (Vec::new(), Vec::new());
        while let Ok(cmd) = b.asked.try_recv() {
            match cmd.req {
                Request::SetScratch { text, .. } => pages.push(text),
                Request::SetUnsent(u) => boxes.push(u.text),
                _ => {}
            }
        }
        assert_eq!(pages, ["mine # Plan\n"]);
        assert!(boxes.iter().any(|t| t.contains("why?")), "{boxes:?}");
    }

    #[gpui_kit::test]
    fn streamed_text_does_not_draw_the_windows(cx: &mut TestAppContext) {
        use crate::net::NetEvent;
        use bunshn_protocol::{EphemeralEvent as Now, Event};
        let mut b = Bunshn::with(Places::docked(&[Diff, Scratch, Files]), cx);
        b.opens(Opens::Windows);
        b.act(|app, _, _| {
            app.loading = false;
            let view = crate::terminal::TermView::new(80, 24);
            app.terms.insert((id(1), 0), view);
            let places = &mut app.settings.places;
            places.arrange(PanelTab::Terminal, Spot::Below).unwrap();
        });
        for _ in 0..4 {
            b.serve();
            b.second();
        }
        let hear = |b: &mut Bunshn, ev: NetEvent| {
            let was = DRAWN.get();
            b.act(|app, window, cx| {
                let env = app.envs[0].cfg.id.clone();
                app.hear(vec![(env, ev)], window, cx)
            });
            DRAWN.get() - was
        };
        let (mut drawn, mut offset) = (0, 0);
        for _ in 0..20 {
            for ev in [
                Now::TextDelta {
                    thread_id: id(1),
                    message_id: "m".into(),
                    text: "word ".into(),
                },
                Now::ReasoningDelta {
                    thread_id: id(1),
                    message_id: "r".into(),
                    text: "hm ".into(),
                },
                Now::TerminalOutput {
                    thread_id: id(1),
                    offset,
                    data: b"ls".to_vec(),
                },
            ] {
                drawn += hear(&mut b, NetEvent::Ephemeral(ev));
            }
            offset += 2;
        }
        assert_eq!(drawn, 0, "60 pieces");
        let ev = Event::ToolCallStarted {
            thread_id: id(1),
            call_id: "c".into(),
            name: "Read".into(),
            input_summary: "a.rs".into(),
            input_json: "{}".into(),
        };
        assert!(hear(&mut b, NetEvent::Event(ev)) >= 3, "what an agent does");
    }

    #[gpui_kit::test]
    fn only_tools_with_a_clock_are_drawn_each_second(cx: &mut TestAppContext) {
        let others = [Files, Diff, Scratch];
        let mut b = Bunshn::with(Places::docked(&others), cx);
        b.opens(Opens::Windows);
        b.act(|app, _, _| app.threads[0].status = ThreadStatus::Working);
        for _ in 0..4 {
            b.serve();
            b.second();
        }
        let five = |b: &mut Bunshn| {
            let was = DRAWN.get();
            (0..5).for_each(|_| b.second());
            DRAWN.get() - was
        };
        assert_eq!(five(&mut b), 0);
        b.act(|app, window, cx| app.send_tool(Side, Spot::Window, window, cx));
        b.serve();
        b.second();
        assert_eq!(five(&mut b), 5, "its clock runs");
    }
}
