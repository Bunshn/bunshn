//! Settings in a window of its own, above the main one, so that every change shows there at once.
//! What is in it is drawn by `prefs.rs`.

use gpui_kit::*;

use crate::keymap;
use crate::net::NetEvent;
use crate::prefs::Page;
use crate::windows;
use crate::{BunshnApp, chrome, theme};

pub const SETTINGS: windows::Name = "settings";

/// Its size the first time.
const FIRST: Size<Pixels> = size(px(860.), px(680.));

struct SettingsWindow {
    app: Entity<BunshnApp>,
    pages: Entity<Pages>,
    focus: FocusHandle,
}

/// What costs the most to draw, so it is kept until something in it changes.
struct Pages {
    app: Entity<BunshnApp>,
}

impl Pages {
    fn new(app: Entity<BunshnApp>, cx: &mut Context<Self>) -> Self {
        cx.observe(&app, |_, app, cx| {
            if !app.read(cx).only_chat {
                cx.notify();
            }
        })
        .detach();
        Self { app }
    }
}

impl Render for Pages {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        tests::DRAWN.set(tests::DRAWN.get() + 1);
        self.app
            .update(cx, |app, cx| app.render_settings(window, cx))
    }
}

/// Whether this is about the chat alone: Settings shows nothing of it.
pub fn only_chat(ev: &NetEvent) -> bool {
    use bunshn_protocol::{EphemeralEvent as Now, Event};
    match ev {
        NetEvent::Ephemeral(ev) => matches!(
            ev,
            Now::TextDelta { .. }
                | Now::ReasoningDelta { .. }
                | Now::TerminalOutput { .. }
                | Now::RunOutput { .. }
        ),
        NetEvent::Event(ev) => matches!(
            ev,
            Event::MessageAppended { .. }
                | Event::TurnStarted { .. }
                | Event::TurnCompleted { .. }
                | Event::TurnCheckpointed { .. }
                | Event::ToolCallStarted { .. }
                | Event::ToolCallFinished { .. }
                | Event::PlanUpdated { .. }
                | Event::GitStatusChanged { .. }
                | Event::QueueChanged { .. }
        ),
        _ => false,
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Shortcuts need a focused element.
        if window.focused(cx).is_none() {
            let focus = self.focus.clone();
            window.defer(cx, move |window, cx| window.focus(&focus, cx));
        }
        let all = StyleRefinement::default().size_full();
        let pages = self.pages.clone().cached(all);
        let root = self.app.update(cx, |app, cx| {
            let pal = theme::palette(cx);
            let root = div()
                .relative()
                .size_full()
                .key_context("Bunshn")
                .bg(pal.background)
                .text_color(pal.foreground)
                .text_size(px(app.settings.ui_font_size))
                .child(pages)
                .children(chrome::caption_buttons(&pal, window));
            keymap::handlers(root, cx)
        });
        root.track_focus(&self.focus).on_key_down(|ev, window, cx| {
            if ev.keystroke.key == "escape" && !ev.is_held {
                windows::close(window, cx);
            }
        })
    }
}

/// The one way to quit. Settings is asked first, as when it closes: a half-written note keeps it
/// open, and Bunshn with it. `last` is done just before the end, and can stop it too.
pub fn quit(cx: &mut App, last: impl FnOnce(&mut App) -> bool + 'static) {
    // Whoever asks may be at work with the app or a window.
    cx.defer(move |cx| {
        if let Some(settings) = windows::find(SETTINGS, cx) {
            let may = settings.update(cx, |_, window, cx| windows::may_close(window, cx));
            if !may.unwrap_or(true) {
                show_main(cx);
                return windows::raise(settings, cx);
            }
        }
        if last(cx) {
            #[cfg(windows)]
            crate::tray::remove();
            cx.quit();
        }
    });
}

/// Settings is hidden with the main window.
fn show_main(cx: &mut App) {
    #[cfg(windows)]
    crate::tray::show_if_hidden();
    #[cfg(target_os = "macos")]
    crate::mac::reopen(cx);
    #[cfg(target_os = "linux")]
    if let Some(main) = windows::find(windows::MAIN, cx) {
        let _ = main.update(cx, |_, window, cx| crate::linux::show_window(window, cx));
    }
    #[cfg(windows)]
    let _ = cx;
}

/// Open it, or raise the one there is.
fn open(app: &Entity<BunshnApp>, cx: &mut App) -> anyhow::Result<AnyWindowHandle> {
    let options = chrome::window_options();
    let options = WindowOptions {
        titlebar: options.titlebar.map(|bar| TitlebarOptions {
            title: Some(format!("{} settings", chrome::app_name()).into()),
            ..bar
        }),
        // Its rows stack when narrow, so it may be narrower than the main window.
        window_min_size: Some(size(px(560.), px(480.))),
        // Above its parent, on Linux and macOS.
        kind: WindowKind::Floating,
        ..options
    };
    windows::open(SETTINGS, Some(FIRST), options, cx, |window, cx| {
        #[cfg(windows)]
        above_main(window, cx);
        // Tests are not on the main thread, where AppKit has to be.
        #[cfg(all(target_os = "macos", not(test)))]
        crate::mac::panels_stay();
        app.update(cx, |app, cx| app.new_fields(window, cx));
        let leaves = app.downgrade();
        windows::on_close(window, cx, move |window, cx| {
            let may = leaves.update(cx, |app, cx| app.leave_settings(window, cx));
            may.unwrap_or(true)
        });
        cx.new(|cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            SettingsWindow {
                app: app.clone(),
                pages: cx.new(|cx| Pages::new(app.clone(), cx)),
                focus,
            }
        })
    })
}

#[cfg(windows)]
fn above_main(window: &Window, cx: &mut App) {
    let main = windows::find(windows::MAIN, cx);
    let main = main.and_then(|m| m.update(cx, |_, m, _| crate::tray::hwnd(m)).ok()?);
    if let (Some(main), Some(this)) = (main, crate::tray::hwnd(window)) {
        crate::tray::keep_above(main, this);
    }
}

impl BunshnApp {
    /// What this update tells the windows is about the chat alone.
    pub(crate) fn is_only_chat(&mut self, cx: &mut Context<Self>) {
        self.only_chat = true;
        // The windows are told as the update ends, and this comes after that.
        let app = cx.entity();
        cx.defer(move |cx| app.update(cx, |app, _| app.only_chat = false));
    }

    /// Settings in front, on this page; then `run` in its window.
    pub(crate) fn with_settings(
        &mut self,
        page: Page,
        cx: &mut Context<Self>,
        run: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.show_page(page, cx);
        let app = cx.entity();
        // A window is drawn as it opens, and that needs the app.
        cx.defer(move |cx| match open(&app, cx) {
            Ok(window) => app.update(cx, |app, cx| app.in_window(window, cx, run)),
            Err(e) => app.update(cx, |app, cx| {
                app.error = Some(format!("Could not open Settings: {e}"));
                cx.notify();
            }),
        });
    }

    /// Do `run` in this window of Bunshn's: later, as the window may be at work now.
    pub(crate) fn in_window(
        &self,
        window: AnyWindowHandle,
        cx: &mut Context<Self>,
        run: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let app = cx.entity();
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                app.update(cx, |app, cx| run(app, window, cx))
            });
        });
    }

    /// A link into the chat: do `run` in the main window, and bring that to the front.
    pub(crate) fn show_in_main(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        run: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.in_main_window(window) {
            return run(self, window, cx);
        }
        windows::raise(self.main, cx);
        self.in_window(self.main, cx, run);
    }

    /// The chat's text boxes and focus belong to the main window. Asked for in another one, `run`
    /// is done there, later. False: `window` is the main one, and it is to be done here.
    pub(crate) fn to_main(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
        run: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> bool {
        let elsewhere = !self.in_main_window(window);
        if elsewhere {
            self.in_window(self.main, cx, run);
        }
        elsewhere
    }
}

#[cfg(test)]
mod tests {
    use crate::settings::PanelTab;
    use std::{cell::Cell, time::Duration};

    use bunshn_protocol::{EphemeralEvent, Event, ThreadId};
    use gpui_kit::{AnyWindowHandle, TestAppContext, VisualTestContext};

    use crate::keymap::{Cmd, here};
    use crate::net::NetEvent;
    use crate::prefs::Page;
    use crate::settings_window::SETTINGS;
    use crate::windows::{self, MAIN};
    use crate::{View, drawn};

    thread_local! {
        /// How often the pages were built.
        pub static DRAWN: Cell<usize> = const { Cell::new(0) };
    }

    #[gpui_kit::test]
    fn an_agent_at_work_does_not_redraw_settings(cx: &mut TestAppContext) {
        let (app, cx) = drawn::main_window(cx);
        let id = ThreadId("t1".into());
        let env = app.update(cx, |app, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env.clone(), drawn::project("p", "t1"));
            app.threads = vec![drawn::working(1)].into();
            app.selected = Some(id.clone());
            app.loading = false;
            app.open_settings(Page::Appearance, cx);
            env
        });
        let window = opened(cx);
        let hear = |events: Vec<NetEvent>, cx: &mut VisualTestContext| {
            let was = DRAWN.get();
            let batch = events.into_iter().map(|ev| (env.clone(), ev)).collect();
            app.update_in(cx, |app, window, cx| app.hear(batch, window, cx));
            cx.run_until_parked();
            DRAWN.get() - was
        };
        let text = || {
            NetEvent::Ephemeral(EphemeralEvent::TextDelta {
                thread_id: id.clone(),
                message_id: "m".into(),
                text: "word ".into(),
            })
        };
        let streamed: usize = (0..100).map(|_| hear(vec![text()], cx)).sum();
        let was = DRAWN.get();
        for _ in 0..30 {
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
        }
        let clock = DRAWN.get() - was;
        println!("redraws: {streamed} for 100 pieces of text, {clock} in 30 s of work");
        assert_eq!((streamed, clock), (0, 0));

        // What it does show is drawn, also when it comes with text.
        let on = NetEvent::Event(Event::AutoResumeChanged { on: true });
        assert!(hear(vec![text(), on, text()], cx) > 0);
        app.update(cx, |app, _| {
            let view = crate::terminal::TermView::new(80, 24);
            app.terms.insert((id.clone(), 0), view);
            app.settings.places.open(PanelTab::Terminal);
            let long_ago = Duration::from_secs(1);
            app.term_drawn = std::time::Instant::now().checked_sub(long_ago).unwrap();
        });
        let output = NetEvent::Ephemeral(EphemeralEvent::TerminalOutput {
            thread_id: id.clone(),
            offset: 0,
            data: b"ls".to_vec(),
        });
        let off = NetEvent::Event(Event::AutoResumeChanged { on: false });
        assert!(hear(vec![off, output], cx) > 0, "with a terminal's output");
        app.update(cx, |app, _| app.settings.places.close(PanelTab::Terminal));
        let was = DRAWN.get();
        let mut there = VisualTestContext::from_window(window, cx);
        app.update_in(&mut there, |app, window, cx| {
            let field = app.prefs.own_editor.clone();
            field.update(cx, |i, cx| i.set_value("typed", window, cx));
        });
        cx.run_until_parked();
        assert!(DRAWN.get() > was, "what is typed");

        app.update(cx, |app, _| {
            app.threads[0].status = bunshn_protocol::ThreadStatus::Idle
        });
        cx.run_until_parked();
        // The field comes to rest first.
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        let was = DRAWN.get();
        for _ in 0..60 {
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
        }
        assert_eq!(DRAWN.get(), was, "idle");
    }

    fn settings(cx: &mut VisualTestContext) -> Option<AnyWindowHandle> {
        cx.run_until_parked();
        cx.update(|_, cx| windows::find(SETTINGS, cx))
    }

    /// The system puts a new window in front, the one of tests does not.
    fn opened(cx: &mut VisualTestContext) -> AnyWindowHandle {
        let window = settings(cx).expect("a window of its own");
        let _ = window.update(cx, |_, window, _| window.activate_window());
        cx.run_until_parked();
        window
    }

    fn front(cx: &mut VisualTestContext) -> Option<AnyWindowHandle> {
        cx.run_until_parked();
        cx.update(|_, cx| windows::front(cx))
    }

    #[gpui_kit::test]
    fn only_one_opens_and_the_chat_stays_in_sight(cx: &mut TestAppContext) {
        let (app, cx) = drawn::main_window(cx);
        let main = cx.update(|window, _| window.window_handle());
        cx.simulate_keystrokes(&here("ctrl-,"));
        let first = opened(cx);
        assert!(app.read_with(cx, |app, _| app.view == View::Chat));

        cx.update(|window, _| window.activate_window());
        assert_eq!(front(cx), Some(main));
        cx.simulate_keystrokes(&here("ctrl-,"));
        assert_eq!(settings(cx), Some(first));
        assert_eq!(front(cx), Some(first), "it is raised");
        assert_eq!(cx.windows().len(), 2);

        VisualTestContext::from_window(first, cx).simulate_keystrokes("escape");
        assert_eq!(settings(cx), None);
        assert!(cx.update(|_, cx| windows::find(MAIN, cx).is_some()));
    }

    #[gpui_kit::test]
    fn a_link_goes_to_its_page(cx: &mut TestAppContext) {
        let (app, cx) = drawn::main_window(cx);
        let id = bunshn_protocol::ProjectId("p".into());
        app.update(cx, |app, cx| app.open_settings(Page::Voice, cx));
        let window = opened(cx);
        for page in [
            Page::Computer,
            Page::Memory,
            Page::Projects,
            Page::Appearance,
        ] {
            app.update_in(cx, |app, window, cx| {
                window.activate_window();
                match page {
                    Page::Memory => app.open_memory(None, cx),
                    Page::Projects => app.open_project_settings(id.clone(), cx),
                    page => app.open_settings(page, cx),
                }
            });
            assert_eq!(settings(cx), Some(window));
            assert_eq!(front(cx), Some(window));
            assert!(app.read_with(cx, |app, _| app.page == page));
        }
        // The shortcut has no page: the last one stays.
        app.update_in(cx, |app, window, cx| app.run(Cmd::Settings, window, cx));
        cx.run_until_parked();
        assert!(app.read_with(cx, |app, _| app.page == Page::Appearance));
    }

    #[gpui_kit::test]
    fn a_shortcut_for_the_chat_goes_to_the_main_window(cx: &mut TestAppContext) {
        let (app, cx) = drawn::main_window(cx);
        let main = cx.update(|window, _| window.window_handle());
        app.update(cx, |app, cx| app.open_settings(Page::Appearance, cx));
        let window = opened(cx);
        let mut there = VisualTestContext::from_window(window, cx);
        // The theme is for both windows.
        let theme = |cx: &mut VisualTestContext| app.read_with(cx, |app, _| app.settings.theme);
        let was = theme(cx);
        there.simulate_keystrokes(&here("ctrl-shift-l"));
        assert_eq!(front(cx), Some(window));
        assert!(theme(cx) != was);
        there.simulate_keystrokes(&here("ctrl-k"));
        assert_eq!(front(cx), Some(main));
        assert!(app.read_with(cx, |app, _| app.palette.is_some()));
    }
}
