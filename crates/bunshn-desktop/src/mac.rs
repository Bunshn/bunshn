//! What a Mac expects of an app: a menu bar with its Cmd keys, a red button that hides the main
//! window while the agents go on, and a Quit that asks first. Quit in the Dock's own menu and logging out
//! do not ask: GPUI has no way to stop those.

use gpui_kit::component::{
    WindowExt as _,
    input::{Copy, Cut, Paste, Redo, SelectAll, Undo},
};
use gpui_kit::*;

use crate::{BunshnApp, keymap::Settings, settings_window, windows};

actions!(
    bunshn,
    [
        Quit,
        HideApp,
        HideOthers,
        ShowAll,
        Minimize,
        ZoomWindow,
        CloseWindow,
        ShowMain
    ]
);

/// Before the first `keymap::bind`, which keeps what is bound then when the shortcuts change.
pub fn keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", HideApp, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-m", Minimize, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-c", Copy, Some("Terminal")),
        KeyBinding::new("cmd-v", Paste, Some("Terminal")),
    ]);
}

/// After each `keymap::bind`: a menu shows the keys that are bound when it is made.
pub fn menus(cx: &mut App) {
    cx.set_menus([
        Menu::new(crate::chrome::app_name()).items([
            MenuItem::action("Settings…", Settings),
            MenuItem::separator(),
            MenuItem::action("Hide Bunshn", HideApp),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit Bunshn", Quit),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", Undo, OsAction::Undo),
            MenuItem::os_action("Redo", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
        ]),
        // macOS knows the menu of windows by this name.
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", ZoomWindow),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
            MenuItem::separator(),
            MenuItem::action(crate::chrome::app_name(), ShowMain),
        ]),
    ]);
}

pub fn install(app: WeakEntity<BunshnApp>, window: &mut Window, cx: &mut App) {
    menus(cx);
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &ShowMain, cx| reopen(cx));
    on_front::<Minimize>(window, cx, |window, _| window.minimize_window());
    on_front::<ZoomWindow>(window, cx, |window, _| window.zoom_window());
    on_front::<CloseWindow>(window, cx, windows::close);
    on::<HideApp>(&app, window, cx, hide);
    on::<Quit>(&app, window, cx, |app, window, cx| {
        app.ask_to_quit(crate::net::owns_server(), window, cx)
    });
    windows::on_close(window, cx, move |window, cx| {
        let _ = app.update(cx, |app, cx| app.window_hidden(window, cx));
        order_out(window);
        false
    });
}

/// The parts of the Objective-C runtime that are used here.
#[cfg(target_os = "macos")]
#[cfg_attr(test, allow(dead_code, reason = "tests are not on the main thread"))]
mod objc {
    use std::ffi::{c_char, c_void};
    pub type Id = *mut c_void;
    #[link(name = "objc")]
    unsafe extern "C" {
        pub fn objc_getClass(name: *const c_char) -> Id;
        pub fn object_getClass(of: Id) -> Id;
        pub fn class_getInstanceMethod(class: Id, name: Id) -> Id;
        pub fn method_setImplementation(method: Id, to: Id) -> Id;
        pub fn sel_registerName(name: *const c_char) -> Id;
        pub fn objc_msgSend();
    }
}

/// Take the window off the screen, and leave the app's others there: GPUI can only hide them all.
/// `windows::raise` brings it back.
#[cfg(target_os = "macos")]
fn order_out(window: &Window) {
    use objc::{Id, objc_msgSend, sel_registerName};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = HasWindowHandle::window_handle(window).map(|h| h.as_raw());
    let Ok(RawWindowHandle::AppKit(view)) = handle else {
        return;
    };
    // SAFETY: the view is alive as long as `window`, this is the main thread, and both messages
    // are sent with the types they have: `- (NSWindow *)window` and `- (void)orderOut:(id)sender`.
    unsafe {
        let send = objc_msgSend as unsafe extern "C" fn();
        let get: unsafe extern "C" fn(Id, Id) -> Id = std::mem::transmute(send);
        let tell: unsafe extern "C" fn(Id, Id, Id) = std::mem::transmute(send);
        let its = get(view.ns_view.as_ptr(), sel_registerName(c"window".as_ptr()));
        if !its.is_null() {
            tell(
                its,
                sel_registerName(c"orderOut:".as_ptr()),
                std::ptr::null_mut(),
            );
        }
    }
}

/// Windows of the panel kind (Settings) stay when another app is in front: AppKit hides them then,
/// and GPUI has no option for it.
#[cfg(all(target_os = "macos", not(test)))]
pub fn panels_stay() {
    use objc::{Id, objc_getClass, objc_msgSend, sel_registerName};
    use std::ffi::CStr;
    let send = objc_msgSend as unsafe extern "C" fn();
    let sel = |name: &CStr| unsafe { sel_registerName(name.as_ptr()) };
    // SAFETY: on the main thread, where GPUI runs. Each call has the signature of its AppKit method,
    // and the array holds its windows while they are looked at.
    unsafe {
        let get: unsafe extern "C" fn(Id, Id) -> Id = std::mem::transmute(send);
        let count: unsafe extern "C" fn(Id, Id) -> usize = std::mem::transmute(send);
        let at: unsafe extern "C" fn(Id, Id, usize) -> Id = std::mem::transmute(send);
        let is: unsafe extern "C" fn(Id, Id, Id) -> i8 = std::mem::transmute(send);
        let set: unsafe extern "C" fn(Id, Id, i8) = std::mem::transmute(send);
        let class = |name: &CStr| objc_getClass(name.as_ptr());
        let app = get(class(c"NSApplication"), sel(c"sharedApplication"));
        let windows = get(app, sel(c"windows"));
        for i in 0..count(windows, sel(c"count")) {
            let window = at(windows, sel(c"objectAtIndex:"), i);
            if is(window, sel(c"isKindOfClass:"), class(c"NSPanel")) != 0 {
                set(window, sel(c"setHidesOnDeactivate:"), 0);
            }
        }
    }
}

/// A click on the Dock icon brings the main window back. GPUI tells of one only while no window is
/// there, and not in an update, so what it starts would wait for the next event: Bunshn takes its
/// place in the app's delegate.
#[cfg(all(target_os = "macos", not(test)))]
pub fn on_dock_click(cx: &mut App) {
    use objc::{Id, class_getInstanceMethod, method_setImplementation};
    use objc::{objc_getClass, objc_msgSend, object_getClass, sel_registerName};
    static CLICKS: std::sync::OnceLock<async_channel::Sender<()>> = std::sync::OnceLock::new();
    /// `- (BOOL)applicationShouldHandleReopen:(id)app hasVisibleWindows:(BOOL)has`
    extern "C" fn clicked(_: Id, _: Id, _: Id, _: i8) -> i8 {
        if let Some(clicks) = CLICKS.get() {
            let _ = clicks.try_send(());
        }
        1
    }
    let (tell, clicks) = async_channel::bounded(1);
    if CLICKS.set(tell).is_err() {
        return;
    }
    // SAFETY: on the main thread, where GPUI runs and has set its delegate. `delegate` is sent with
    // the type it has, and `clicked` has that of the method it replaces.
    unsafe {
        let send = objc_msgSend as unsafe extern "C" fn();
        let get: unsafe extern "C" fn(Id, Id) -> Id = std::mem::transmute(send);
        let app = objc_getClass(c"NSApplication".as_ptr());
        let app = get(app, sel_registerName(c"sharedApplication".as_ptr()));
        let class = object_getClass(get(app, sel_registerName(c"delegate".as_ptr())));
        let name = c"applicationShouldHandleReopen:hasVisibleWindows:";
        let method = class_getInstanceMethod(class, sel_registerName(name.as_ptr()));
        if !method.is_null() {
            method_setImplementation(method, clicked as *const () as Id);
        }
    }
    cx.spawn(async move |cx| {
        while clicks.recv().await.is_ok() {
            cx.update(reopen);
        }
    })
    .detach();
}

/// Elsewhere this module is only there for its tests.
#[cfg(not(target_os = "macos"))]
fn order_out(_: &Window) {}

/// The main window comes back, also from where `order_out` put it.
pub fn reopen(cx: &mut App) {
    if let Some(main) = windows::find(windows::MAIN, cx) {
        windows::raise(main, cx);
    }
}

/// All windows. The Dock shows them again.
fn hide(app: &mut BunshnApp, window: &mut Window, cx: &mut Context<BunshnApp>) {
    app.window_hidden(window, cx);
    cx.hide();
}

/// Do `run` for the action `A`, from wherever it comes: a menu works without a window in front.
fn on<A: Action>(
    app: &WeakEntity<BunshnApp>,
    window: &Window,
    cx: &mut App,
    run: fn(&mut BunshnApp, &mut Window, &mut Context<BunshnApp>),
) {
    let (app, window) = (app.clone(), window.window_handle());
    cx.on_action(move |_: &A, cx| {
        let app = app.clone();
        // The window may be the one that handles this action: it is free again after that.
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                app.update(cx, |app, cx| run(app, window, cx))
            });
        });
    });
}

/// Do `run` for the action `A` in the window in front, or in the main one, `window`.
fn on_front<A: Action>(window: &Window, cx: &mut App, run: fn(&mut Window, &mut App)) {
    let main = window.window_handle();
    cx.on_action(move |_: &A, cx| {
        // As above.
        cx.defer(move |cx| {
            let window = windows::front(cx).unwrap_or(main);
            let _ = window.update(cx, |_, window, cx| run(window, cx));
        });
    });
}

impl BunshnApp {
    /// Quit, but ask first if that ends work. `ends_server`: the server goes with this app.
    fn ask_to_quit(&mut self, ends_server: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.quit_asked.get() && window.has_active_dialog(cx) {
            return;
        }
        let Some(work) = self.work_here().filter(|_| ends_server) else {
            return settings_window::quit(cx, |_| true);
        };
        self.quit_asked.set(true);
        // It may be minimised, or hidden.
        window.activate_window();
        let asked = self.quit_asked.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let asked = asked.clone();
            alert
                .title("Quit Bunshn now?")
                .description(format!("{work}. Quitting ends that."))
                .confirm()
                .ok_text("Quit")
                .cancel_text("Cancel")
                .on_close(move |_, _, _| asked.set(false))
                .on_ok(|_, _, cx| {
                    settings_window::quit(cx, |_| true);
                    true
                })
        });
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{App, AppContext as _, TestAppContext, VisualTestContext, Window};

    use crate::BunshnApp;

    #[gpui_kit::test]
    fn quit_asks_once_and_only_when_it_ends_work(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(&Default::default(), cx);
        });
        let (net, _) = async_channel::unbounded();
        let mut made = None;
        // With a `Root`, which holds the dialogs.
        let (_, cx) = cx.add_window_view(|window, cx| {
            let dir = std::env::temp_dir().join("bunshn-no-such-folder");
            let app = cx.new(|cx| BunshnApp::new(net, dir, Default::default(), window, cx));
            super::keys(cx);
            crate::keymap::bind(&Default::default(), cx);
            super::install(app.downgrade(), window, cx);
            made = Some(app.clone());
            gpui_kit::component::Root::new(app, window, cx)
        });
        let app = made.unwrap();
        let asks = |ends_server: bool, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                app.update(cx, |app, cx| app.ask_to_quit(ends_server, window, cx));
                window.has_active_dialog(cx)
            })
        };
        assert!(!asks(true, cx), "nothing is at work");
        app.update(cx, |app, _| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, crate::drawn::project("p", "t1"));
            app.threads = vec![crate::drawn::working(1)].into();
            assert_eq!(app.work_here().unwrap(), "1 agent is working");
        });
        assert!(!asks(false, cx), "the server goes on without this app");
        assert!(asks(true, cx) && asks(true, cx));
        // One question, however often it is asked for.
        cx.update(|window, cx| window.close_dialog(cx));
        cx.run_until_parked();
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    }

    #[gpui_kit::test]
    fn close_window_closes_the_one_in_front(cx: &mut TestAppContext) {
        let (app, cx) = crate::drawn::app(cx);
        let tool = cx.update(|window, cx| {
            crate::windows::install(Default::default(), |_, _| {}, cx);
            super::install(app.downgrade(), window, cx);
            let options = crate::chrome::window_options();
            let empty = |_: &mut Window, cx: &mut App| cx.new(|_| gpui_kit::EmptyView);
            crate::windows::open("tool", None, options, cx, empty).unwrap()
        });
        let _ = tool.update(cx, |_, window, _| window.activate_window());
        cx.run_until_parked();
        cx.update(|_, cx| cx.dispatch_action(&super::CloseWindow));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| crate::windows::find("tool", cx).is_none()));
        assert_eq!(cx.windows().len(), 1);
    }
}
