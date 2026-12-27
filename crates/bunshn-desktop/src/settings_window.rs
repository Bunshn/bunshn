//! Settings in a window of its own, above the main one, so that every change shows there at once.
//! What is in it is drawn by `prefs.rs`.

use gpui_kit::*;

use crate::keymap;
use crate::prefs::Page;
use crate::windows::{self, MAIN};
use crate::{BunshnApp, chrome, theme};

pub const SETTINGS: windows::Name = "settings";

/// Its size the first time.
const FIRST: Size<Pixels> = size(px(860.), px(680.));

struct SettingsWindow {
    app: Entity<BunshnApp>,
    focus: FocusHandle,
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Shortcuts need a focused element.
        if window.focused(cx).is_none() {
            let focus = self.focus.clone();
            window.defer(cx, move |window, cx| window.focus(&focus, cx));
        }
        let root = self.app.update(cx, |app, cx| {
            let pal = theme::palette(cx);
            let root = div()
                .relative()
                .size_full()
                .key_context("Bunshn")
                .bg(pal.background)
                .text_color(pal.foreground)
                .text_size(px(app.settings.ui_font_size))
                .child(app.render_settings(window, cx))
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

/// Open it, or raise the one there is.
fn open(app: &Entity<BunshnApp>, cx: &mut App) -> anyhow::Result<AnyWindowHandle> {
    let options = chrome::window_options();
    let options = WindowOptions {
        titlebar: options.titlebar.map(|bar| TitlebarOptions {
            title: Some(format!("{} settings", chrome::app_name()).into()),
            ..bar
        }),
        // Above its parent, on Linux and macOS.
        kind: WindowKind::Floating,
        ..options
    };
    windows::open(SETTINGS, Some(FIRST), options, cx, |window, cx| {
        #[cfg(windows)]
        above_main(window, cx);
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
                focus,
            }
        })
    })
}

#[cfg(windows)]
fn above_main(window: &Window, cx: &mut App) {
    let main = windows::find(MAIN, cx);
    let main = main.and_then(|m| m.update(cx, |_, m, _| crate::tray::hwnd(m)).ok()?);
    if let (Some(main), Some(this)) = (main, crate::tray::hwnd(window)) {
        crate::tray::keep_above(main, this);
    }
}

impl BunshnApp {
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
        let main = windows::find(MAIN, cx).unwrap_or(window.window_handle());
        self.in_window(main, cx, |app, window, cx| {
            window.activate_window();
            run(app, window, cx);
        });
    }

    /// The chat's text boxes and focus belong to the main window. Asked for in another one, `run`
    /// is done there, later. False: `window` is the main one, and it is to be done here.
    pub(crate) fn to_main(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
        run: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> bool {
        let main = windows::find(MAIN, cx).filter(|m| *m != window.window_handle());
        if let Some(main) = main {
            self.in_window(main, cx, run);
        }
        main.is_some()
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{AnyWindowHandle, TestAppContext, VisualTestContext};

    use crate::keymap::{Cmd, here};
    use crate::prefs::Page;
    use crate::settings_window::SETTINGS;
    use crate::windows::{self, MAIN};
    use crate::{View, drawn};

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
        for page in [Page::Git, Page::Memory, Page::Projects, Page::General] {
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
        assert!(app.read_with(cx, |app, _| app.page == Page::General));
    }

    #[gpui_kit::test]
    fn a_shortcut_for_the_chat_goes_to_the_main_window(cx: &mut TestAppContext) {
        let (app, cx) = drawn::main_window(cx);
        let main = cx.update(|window, _| window.window_handle());
        app.update(cx, |app, cx| app.open_settings(Page::General, cx));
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
