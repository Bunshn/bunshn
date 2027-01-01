//! What a Linux desktop expects of an app that goes on without its window: an icon in the tray,
//! and one running Bunshn. Both are D-Bus. Without a session bus, or with nobody that answers,
//! nothing of it happens, and closing minimises the window: it is never out of reach.
//!
//! Only X11 can hide a window from here. GPUI has nothing for it, and on Wayland nobody but the
//! one who made a window can hide it, or bring it back to the front. So there is no icon there.

use std::{
    sync::{
        LazyLock, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use async_channel::{Receiver, Sender};
use gpui_kit::{App, Global, WeakEntity, Window};
use ksni::{MenuItem, OfflineReason, TrayMethods as _, menu::StandardItem};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use x11rb::{
    connection::Connection as _,
    protocol::xproto::{ConnectionExt as _, EventMask, UnmapNotifyEvent},
    rust_connection::RustConnection,
};
use zbus::fdo::RequestNameFlags;

use crate::settings_window::{self, SETTINGS};
use crate::{BunshnApp, windows};

const PATH: &str = "/dev/bunshn/Desktop";
const INTERFACE: &str = "dev.bunshn.Desktop";
/// How long a start waits for a Bunshn that may hang.
const ANSWER: Duration = Duration::from_secs(3);

/// A tray shows the icon.
static IN_TRAY: AtomicBool = AtomicBool::new(false);
/// Heard before there is a window, too.
static EVENTS: LazyLock<(Sender<Event>, Receiver<Event>)> = LazyLock::new(async_channel::unbounded);

#[derive(Debug, PartialEq)]
enum Event {
    Show,
    Quit,
    /// The tray is gone, and the icon with it.
    NoTray,
}

fn tell(event: Event) {
    let _ = EVENTS.0.try_send(event);
}

pub fn in_tray() -> bool {
    IN_TRAY.load(Ordering::SeqCst)
}

// One running Bunshn.

/// Each instance finds only itself.
fn bus_name(instance: Option<&str>) -> String {
    match instance {
        Some(name) => format!("{INTERFACE}.i-{name}"),
        None => INTERFACE.to_owned(),
    }
}

struct Running;

#[zbus::interface(name = "dev.bunshn.Desktop")]
impl Running {
    fn show(&self) {
        tell(Event::Show);
    }
}

/// Show an already running Bunshn, if there is one. True when the caller should exit.
pub fn show_running_instance() -> bool {
    smol::block_on(show(&bus_name(crate::chrome::instance()))).is_ok()
}

async fn show(name: &str) -> zbus::Result<()> {
    let bus = zbus::connection::Builder::session()?
        .method_timeout(ANSWER)
        .build()
        .await?;
    bus.call_method(Some(name), PATH, Some(INTERFACE), "Show", &())
        .await?;
    Ok(())
}

/// From here on a second start finds this one. False when another Bunshn came first, which was
/// asked to show itself: the caller should exit.
pub fn be_found() -> bool {
    // The name is ours as long as the connection is there.
    static BUS: OnceLock<zbus::Connection> = OnceLock::new();
    match smol::block_on(found_as(&bus_name(crate::chrome::instance()))) {
        Ok(Some(bus)) => BUS.set(bus).is_ok(),
        Ok(None) => false,
        // No session bus.
        Err(_) => true,
    }
}

/// None when another has the name.
async fn found_as(name: &str) -> zbus::Result<Option<zbus::Connection>> {
    let bus = zbus::connection::Builder::session()?
        .serve_at(PATH, Running)?
        .build()
        .await?;
    // Not the builder's `name`: with its flags the last one to ask takes the name from the first.
    let alone = RequestNameFlags::DoNotQueue.into();
    match bus.request_name_with_flags(name, alone).await {
        Err(zbus::Error::NameTaken) => {
            let _ = show(name).await;
            Ok(None)
        }
        done => done.map(|_| Some(bus)),
    }
}

// The tray.

struct Icon {
    name: String,
    pictures: Vec<ksni::Icon>,
}

impl ksni::Tray for Icon {
    fn id(&self) -> String {
        "bunshn".into()
    }

    fn title(&self) -> String {
        self.name.clone()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.pictures.clone()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        tell(Event::Show);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let item = |label: String, event: fn() -> Event| {
            StandardItem {
                label,
                activate: Box::new(move |_: &mut Self| tell(event())),
                ..Default::default()
            }
            .into()
        };
        vec![
            item(format!("Open {}", self.name), || Event::Show),
            MenuItem::Separator,
            item(format!("Quit {}", self.name), || Event::Quit),
        ]
    }

    fn watcher_online(&self) {
        IN_TRAY.store(true, Ordering::SeqCst);
    }

    /// Also when there never was one: a tray may start after Bunshn.
    fn watcher_offline(&self, _: OfflineReason) -> bool {
        IN_TRAY.store(false, Ordering::SeqCst);
        tell(Event::NoTray);
        true
    }
}

/// As trays want it: ARGB, in the sizes of a panel.
fn pictures() -> Vec<ksni::Icon> {
    let png = include_bytes!("../assets/icon/bunshn-256.png");
    let Ok(image) = image::load_from_memory(png) else {
        return Vec::new();
    };
    let sized = |size: u32| {
        let mut data = image.thumbnail(size, size).into_rgba8().into_raw();
        let (pixels, _) = data.as_chunks_mut::<4>();
        pixels.iter_mut().for_each(|p| p.rotate_right(1));
        ksni::Icon {
            width: size as i32,
            height: size as i32,
            data,
        }
    };
    vec![sized(24), sized(48)]
}

async fn show_icon() {
    // Said first: what goes offline from here on says so after it.
    IN_TRAY.store(true, Ordering::SeqCst);
    let icon = Icon {
        name: crate::chrome::app_name(),
        pictures: pictures(),
    };
    if icon.assume_sni_available(true).spawn().await.is_err() {
        IN_TRAY.store(false, Ordering::SeqCst);
    }
}

// The window.

/// A window of an X11 desktop, seen from a connection of its own.
struct X11 {
    x: RustConnection,
    root: u32,
    window: u32,
}

impl X11 {
    fn of(window: &Window) -> Option<Self> {
        let id = match HasWindowHandle::window_handle(window).ok()?.as_raw() {
            RawWindowHandle::Xcb(h) => h.window.get(),
            RawWindowHandle::Xlib(h) => h.window as u32,
            _ => return None,
        };
        let (x, screen) = x11rb::connect(None).ok()?;
        let root = x.setup().roots.get(screen)?.root;
        Some(Self {
            x,
            root,
            window: id,
        })
    }

    /// Off the screen and the taskbar. The second message is for the window manager (ICCCM 4.1.4).
    fn hide(&self) -> bool {
        let gone = UnmapNotifyEvent {
            response_type: x11rb::protocol::xproto::UNMAP_NOTIFY_EVENT,
            sequence: 0,
            event: self.root,
            window: self.window,
            from_configure: false,
        };
        let to = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let sent = || -> anyhow::Result<()> {
            self.x.unmap_window(self.window)?.check()?;
            self.x.send_event(false, self.root, to, gone)?.check()?;
            Ok(())
        };
        sent().is_ok()
    }

    fn show(&self) {
        if let Ok(asked) = self.x.map_window(self.window) {
            let _ = asked.check();
        }
    }
}

struct Closing {
    app: WeakEntity<BunshnApp>,
    x11: Option<X11>,
    /// It is hidden, and was maximised: a hidden window forgets that.
    hidden: Option<bool>,
    /// The Settings window, hidden with it.
    settings: Option<X11>,
}

impl Global for Closing {}

/// The main window's close button, whoever draws it.
fn close(window: &mut Window, cx: &mut App) {
    let app = cx.global::<Closing>().app.clone();
    let stays = app.update(cx, |app, cx| {
        // A desktop that cannot minimise would leave a button that does nothing.
        let stays = app.settings.close_to_tray && window.window_controls().minimize;
        if stays {
            app.window_hidden(window, cx);
        }
        stays
    });
    if !stays.unwrap_or(false) {
        return settings_window::quit(cx, |_| true);
    }
    let maximised = window.is_maximized();
    let settings = windows::find(SETTINGS, cx);
    let settings = settings.and_then(|w| w.update(cx, |_, w, _| X11::of(w)).ok()?);
    let closing = cx.global_mut::<Closing>();
    if closing.hidden.is_none() && in_tray() && closing.x11.as_ref().is_some_and(X11::hide) {
        closing.hidden = Some(maximised);
        closing.settings = settings.filter(X11::hide);
    } else {
        window.minimize_window();
    }
}

/// Bring the window to the front, from wherever it is.
pub fn show_window(window: &mut Window, cx: &mut App) {
    bring_back(window, cx);
    window.activate_window();
}

/// On the screen again after its close button hid it.
pub fn bring_back(window: &mut Window, cx: &mut App) {
    if !cx.has_global::<Closing>() {
        return;
    }
    let closing = cx.global_mut::<Closing>();
    if let Some(maximised) = closing.hidden.take() {
        closing.x11.iter().for_each(X11::show);
        closing.settings.take().iter().for_each(X11::show);
        if maximised && !window.is_maximized() {
            window.zoom_window();
        }
    }
}

pub fn install(app: WeakEntity<BunshnApp>, window: &mut Window, cx: &mut App) {
    let x11 = X11::of(window);
    if x11.is_some() {
        cx.background_executor().spawn(show_icon()).detach();
    }
    cx.set_global(Closing {
        app,
        x11,
        hidden: None,
        settings: None,
    });
    windows::on_close(window, cx, |window, cx| {
        close(window, cx);
        false
    });
    window
        .spawn(cx, async |cx| {
            while let Ok(event) = EVENTS.1.recv().await {
                let done = cx.update(|window, cx| match event {
                    Event::Show => show_window(window, cx),
                    // Not in front of what the user does now.
                    Event::NoTray => bring_back(window, cx),
                    Event::Quit => settings_window::quit(cx, |_| true),
                });
                if done.is_err() {
                    break;
                }
            }
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use ksni::Tray as _;

    use super::*;

    #[core::prelude::v1::test]
    fn each_instance_has_a_name_of_its_own_on_the_bus() {
        let names = [None, Some("2"), Some("test-2")].map(bus_name);
        for name in &names {
            zbus::names::WellKnownName::try_from(name.as_str()).unwrap();
        }
        assert!(names[0] != names[1] && names[1] != names[2]);
    }

    #[core::prelude::v1::test]
    fn the_icon_is_argb() {
        let png = include_bytes!("../assets/icon/bunshn-256.png");
        let png = image::load_from_memory(png).unwrap();
        for icon in pictures() {
            let rgba = png.thumbnail(icon.width as u32, icon.height as u32);
            let at = (icon.width / 2) as u32;
            let [r, g, b, a] = rgba.into_rgba8().get_pixel(at, at).0;
            let i = ((at as i32 * icon.width + at as i32) * 4) as usize;
            assert_eq!(icon.data[i..i + 4], [a, r, g, b]);
        }
    }

    /// A tray that goes away says so, for the window that may be hidden in it.
    #[core::prelude::v1::test]
    fn without_a_tray_the_window_is_asked_back() {
        let icon = Icon {
            name: "Bunshn".into(),
            pictures: Vec::new(),
        };
        icon.watcher_online();
        assert!(in_tray());
        assert!(icon.watcher_offline(OfflineReason::No), "it waits for one");
        assert!(!in_tray());
        assert_eq!(EVENTS.1.try_recv().unwrap(), Event::NoTray);
    }

    #[core::prelude::v1::test]
    #[ignore = "needs a session bus: dbus-run-session cargo test ... -- --ignored"]
    fn a_second_start_finds_the_first() {
        smol::block_on(async {
            let name = bus_name(Some("under-test"));
            assert!(show(&name).await.is_err(), "nobody is there");
            let first = found_as(&name).await.unwrap().unwrap();
            show(&name).await.unwrap();
            assert_eq!(EVENTS.1.recv().await.unwrap(), Event::Show);
            // Both started at the same moment: neither found the other before.
            for _ in 0..2 {
                assert!(found_as(&name).await.unwrap().is_none());
                assert_eq!(
                    EVENTS.1.try_recv().unwrap(),
                    Event::Show,
                    "the first is shown"
                );
            }
            drop(first);
        });
    }
}
