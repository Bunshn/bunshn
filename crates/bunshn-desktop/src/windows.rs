//! Bunshn's windows: opens, finds, raises and closes them, and remembers their places. It knows
//! each by its name and nothing of what is in it.

use std::{collections::HashMap, rc::Rc, time::Duration};

use gpui_kit::*;

use crate::{
    window_place::{Monitor, Place, Places, Spot, spot, unplaced},
    zoom,
};

/// One window has it at a time, and its place is saved under it.
pub type Name = &'static str;

pub const MAIN: Name = "main";

/// Moved or sized, its place is read when this has passed without another change.
const SETTLED: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A window came to the front (true), or none of Bunshn's is there any more.
    Front(bool),
    /// To be saved.
    Moved(Name, Place),
}

type Tell = Rc<dyn Fn(Event, &mut App)>;
type OnClose = Rc<dyn Fn(&mut Window, &mut App) -> bool>;

struct Open {
    name: Name,
    window: AnyWindowHandle,
    /// Kept while its window is updated, when nobody else can ask it.
    at: Option<Spot>,
    active: bool,
    on_close: Option<OnClose>,
    /// Its place is to be read.
    moved: Option<Task<()>>,
    _watch: Entity<Watch>,
}

struct Windows {
    open: HashMap<WindowId, Open>,
    places: Places,
    tell: Tell,
    _subscriptions: [Subscription; 2],
}

impl Global for Windows {}

/// Lives as long as its window is known, and with it what listens to that window.
struct Watch;

/// Before the first window opens. `tell` hears what the app has to know.
pub fn install(places: Places, tell: impl Fn(Event, &mut App) + 'static, cx: &mut App) {
    let closed = cx.on_window_closed(|cx, id| {
        let gone = cx.global_mut::<Windows>().open.remove(&id);
        if gone.is_some_and(|w| w.active) {
            say_front(cx);
        }
    });
    // A place changed just before.
    let quit = cx.on_app_quit(|cx| {
        let open = cx.global::<Windows>().open.values();
        let moved: Vec<_> = open
            .filter(|w| w.moved.is_some())
            .map(|w| w.window)
            .collect();
        for window in moved {
            let _ = window.update(cx, |_, window, cx| remember(window, cx));
        }
        async {}
    });
    cx.set_global(Windows {
        open: HashMap::new(),
        places,
        tell: Rc::new(tell),
        _subscriptions: [closed, quit],
    });
}

/// Open the window, or raise the one there is. It goes where it was last time, else beside the main
/// one, `first` being its size then. Without `options.focus` it leaves the keyboard alone.
pub fn open<V: Render>(
    name: Name,
    first: Option<Size<Pixels>>,
    mut options: WindowOptions,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> anyhow::Result<AnyWindowHandle> {
    if let Some(window) = find(name, cx) {
        raise(window, cx);
        return Ok(window);
    }
    let windows = cx.global::<Windows>();
    let main = windows.open.values().find(|w| w.name == MAIN);
    let main = main.and_then(|w| w.at);
    let saved = windows.places.get(name);
    let first = first.map(|s| s.map(|v| v * zoom::now()));
    let to = if cx.compositor_name() == "Wayland" {
        unplaced(saved, first).map(|(size, max)| (Bounds::new(Point::default(), size), max))
    } else {
        spot(saved, first, main.as_ref(), &monitors(cx)).map(|spot| {
            options.display_id = Some(spot.monitor);
            (spot.bounds, spot.maximized)
        })
    };
    if let Some((bounds, maximized)) = to {
        let bounds = bounds.map(|v| v / zoom::of_screens());
        options.window_bounds = Some(if maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        });
    }
    let (window, _) = open_window(options, cx, |window, cx| {
        join(name, window, cx);
        build(window, cx)
    })?;
    Ok(window)
}

/// From here on the window has its name.
fn join(name: Name, window: &mut Window, cx: &mut App) {
    let watch = cx.new(|cx: &mut Context<Watch>| {
        cx.observe_window_bounds(window, |_, window, cx| changed(window, cx))
            .detach();
        cx.observe_window_activation(window, |_, window, cx| {
            if let Some(w) = this(window, cx) {
                w.active = window.is_window_active();
                say_front(cx);
            }
        })
        .detach();
        Watch
    });
    let known = Open {
        name,
        window: window.window_handle(),
        at: at(window, cx),
        active: window.is_window_active(),
        on_close: None,
        moved: None,
        _watch: watch,
    };
    let id = known.window.window_id();
    cx.global_mut::<Windows>().open.insert(id, known);
    window.on_window_should_close(cx, may_close);
}

fn this<'a>(window: &Window, cx: &'a mut App) -> Option<&'a mut Open> {
    let id = window.window_handle().window_id();
    cx.try_global::<Windows>()?;
    cx.global_mut::<Windows>().open.get_mut(&id)
}

pub fn find(name: Name, cx: &App) -> Option<AnyWindowHandle> {
    let open = &cx.try_global::<Windows>()?.open;
    open.values().find(|w| w.name == name).map(|w| w.window)
}

/// [`install`] was called.
pub fn ready(cx: &App) -> bool {
    cx.has_global::<Windows>()
}

/// To the front, with the keyboard, also from the tray.
pub fn raise(window: AnyWindowHandle, cx: &mut App) {
    // It may be the one that asks: it is free again after that.
    cx.defer(move |cx| {
        let _ = window.update(cx, |_, window, cx| {
            unhide(window, cx);
            window.activate_window();
        });
    });
}

/// GPUI's own `update_in`, `defer_in` and `subscribe_in` take the window that drew the entity last.
/// The windows of tools draw `BunshnApp` too, so for it these are used: they keep to one window.
pub trait KeepWindow<T: 'static> {
    /// `f` runs in `window` once this update is done.
    fn defer_at(
        &mut self,
        window: &Window,
        f: impl FnOnce(&mut T, &mut Window, &mut Context<T>) + 'static,
    );

    /// `f` runs in `window` for each event of `emitter`.
    fn subscribe_at<E: EventEmitter<Ev>, Ev: 'static>(
        &mut self,
        emitter: &Entity<E>,
        window: &Window,
        f: impl FnMut(&mut T, &Entity<E>, &Ev, &mut Window, &mut Context<T>) + 'static,
    ) -> Subscription;
}

impl<T: 'static> KeepWindow<T> for Context<'_, T> {
    fn defer_at(
        &mut self,
        window: &Window,
        f: impl FnOnce(&mut T, &mut Window, &mut Context<T>) + 'static,
    ) {
        let (this, window) = (self.weak_entity(), window.window_handle());
        self.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| f(this, window, cx))
            });
        });
    }

    fn subscribe_at<E: EventEmitter<Ev>, Ev: 'static>(
        &mut self,
        emitter: &Entity<E>,
        window: &Window,
        mut f: impl FnMut(&mut T, &Entity<E>, &Ev, &mut Window, &mut Context<T>) + 'static,
    ) -> Subscription {
        let (this, window) = (self.weak_entity(), window.window_handle());
        App::subscribe(self, emitter, move |emitter, ev, cx| {
            let _ = window.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| f(this, &emitter, ev, window, cx))
            });
        })
    }
}

/// The same for a task: the window is the one it was started in.
pub trait UpdateAt<T: 'static> {
    fn update_at<R>(
        &self,
        cx: &mut AsyncWindowContext,
        f: impl FnOnce(&mut T, &mut Window, &mut Context<T>) -> R,
    ) -> anyhow::Result<R>;
}

impl<T: 'static> UpdateAt<T> for WeakEntity<T> {
    fn update_at<R>(
        &self,
        cx: &mut AsyncWindowContext,
        f: impl FnOnce(&mut T, &mut Window, &mut Context<T>) -> R,
    ) -> anyhow::Result<R> {
        cx.update(|window, cx| self.update(cx, |this, cx| f(this, window, cx)))?
    }
}

/// GPUI brings back only a window that is minimised, not one that is hidden.
#[cfg_attr(
    not(target_os = "linux"),
    expect(unused_variables, reason = "for Linux only; a Mac shows it anyway")
)]
fn unhide(window: &mut Window, cx: &mut App) {
    #[cfg(windows)]
    if let Some(hwnd) = crate::tray::hwnd(window) {
        crate::tray::unhide(hwnd);
    }
    // Only the main window hides.
    #[cfg(target_os = "linux")]
    if this(window, cx).is_some_and(|w| w.name == MAIN) {
        crate::linux::bring_back(window, cx);
    }
}

/// Before the window closes by its close button, the system or [`close`]: `may` can keep it open, or
/// save what is in it. GPUI has room for one such handler a window, and this module has it.
///
/// Quitting Bunshn does not come through here, and it ends every window: `settings_window::quit` asks
/// Settings. Text typed in another one must be saved then too, by whoever owns it (`cx.on_app_quit`,
/// as `BunshnApp` does for unsent messages).
pub fn on_close(
    window: &Window,
    cx: &mut App,
    may: impl Fn(&mut Window, &mut App) -> bool + 'static,
) {
    if let Some(w) = this(window, cx) {
        w.on_close = Some(Rc::new(may));
    }
}

/// What the window's close button does.
pub fn close(window: &mut Window, cx: &mut App) {
    if may_close(window, cx) {
        window.remove_window();
    }
}

/// Whether what is in the window lets it close.
pub fn may_close(window: &mut Window, cx: &mut App) -> bool {
    let Some(w) = this(window, cx) else {
        return true;
    };
    let may = w.on_close.clone();
    if w.moved.take().is_some() {
        remember(window, cx);
    }
    may.is_none_or(|may| may(window, cx))
}

/// The window of Bunshn's that is in front, if one is.
pub fn front(cx: &App) -> Option<AnyWindowHandle> {
    let open = &cx.try_global::<Windows>()?.open;
    open.values().find(|w| w.active).map(|w| w.window)
}

/// The user looks at Bunshn, with `window` on the screen: at it or another of its windows. One in
/// the tray, or minimised, is not seen.
pub fn in_front(window: &Window, cx: &App) -> bool {
    window.is_visible() && (window.is_window_active() || front(cx).is_some())
}

/// Later, as the app itself may be at work now.
fn say(event: Event, cx: &mut App) {
    let tell = cx.global::<Windows>().tell.clone();
    cx.defer(move |cx| tell(event, cx));
}

fn say_front(cx: &mut App) {
    say(Event::Front(front(cx).is_some()), cx);
}

fn changed(window: &mut Window, cx: &mut App) {
    let now = at(window, cx);
    let rest = window.spawn(cx, async move |cx| {
        cx.background_executor().timer(SETTLED).await;
        let _ = cx.update(remember);
    });
    if let Some(w) = this(window, cx) {
        w.at = now.or(w.at);
        w.moved = Some(rest);
    }
}

/// Keep the window's place. One that is minimised or hidden has none.
fn remember(window: &mut Window, cx: &mut App) {
    let monitors = monitors(cx);
    let (now, whole) = (window.inner_window_bounds(), at(window, cx));
    let Some(w) = this(window, cx) else { return };
    w.moved = None;
    let (name, Some(whole)) = (w.name, whole.filter(|_| window.is_visible())) else {
        return;
    };
    let maximized = matches!(now, WindowBounds::Maximized(_));
    let normal = now.get_bounds().map(|v| v * zoom::now());
    let windows = cx.global_mut::<Windows>();
    let was = windows.places.get(name);
    let place = match was {
        // X11 gives the size it has now, not the one it goes back to.
        Some(was) if maximized && cfg!(target_os = "linux") => Place {
            maximized,
            ..was.clone()
        },
        _ => Place {
            monitor: monitors
                .into_iter()
                .find(|m| m.id == whole.monitor)
                .and_then(|m| m.name),
            x: normal.origin.x.as_f32(),
            y: normal.origin.y.as_f32(),
            width: normal.size.width.as_f32(),
            height: normal.size.height.as_f32(),
            maximized,
        },
    };
    if was != Some(&place) {
        windows.places.insert(name.to_owned(), place.clone());
        say(Event::Moved(name, place), cx);
    }
}

/// Where the window is now, as large as it is.
fn at(window: &Window, cx: &App) -> Option<Spot> {
    Some(Spot {
        monitor: window.display(cx)?.id(),
        bounds: window.bounds().map(|v| v * zoom::now()),
        maximized: false,
    })
}

/// The first one is the system's main one.
fn monitors(cx: &App) -> Vec<Monitor> {
    let first = cx.primary_display().map(|d| d.id());
    let mut all: Vec<_> = cx.displays();
    all.sort_by_key(|d| Some(d.id()) != first);
    let zoom = zoom::of_screens();
    let one = |d: Rc<dyn PlatformDisplay>| Monitor {
        id: d.id(),
        name: d.uuid().ok().map(|id| id.to_string()),
        all: d.bounds().map(|v| v * zoom),
        free: d.visible_bounds().map(|v| v * zoom),
    };
    all.into_iter().map(one).collect()
}

#[cfg(test)]
mod tests {
    // Not the one of gpui-kit's glob import.
    use core::prelude::v1::test;
    use std::cell::{Cell, RefCell};

    use super::*;

    /// A window with nothing but its caption buttons.
    struct Page;

    impl Render for Page {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let pal = crate::theme::palette(cx);
            div()
                .size_full()
                .children(crate::chrome::caption_buttons(&pal, window))
        }
    }

    type Told = Rc<RefCell<Vec<Event>>>;

    fn start(places: Places, cx: &mut TestAppContext) -> Told {
        let told = Told::default();
        let tell = told.clone();
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(&Default::default(), cx);
            install(places, move |e, _| tell.borrow_mut().push(e), cx);
        });
        told
    }

    fn page(name: Name, cx: &mut TestAppContext) -> AnyWindowHandle {
        let first = Some(size(px(700.), px(600.)));
        let window = cx.update(|cx| {
            let options = crate::chrome::window_options();
            open(name, first, options, cx, |_, cx| cx.new(|_| Page)).unwrap()
        });
        cx.run_until_parked();
        window
    }

    fn moved(told: &Told) -> Vec<(Name, Place)> {
        let one = |e| match e {
            Event::Moved(name, place) => Some((name, place)),
            Event::Front(_) => None,
        };
        told.take().into_iter().filter_map(one).collect()
    }

    fn there(name: Name, cx: &mut TestAppContext) -> bool {
        cx.update(|cx| find(name, cx).is_some())
    }

    // A Mac window has the red button of the system instead: packaging/macos/start-test.sh presses it.
    #[cfg(not(target_os = "macos"))]
    #[gpui_kit::test]
    fn the_close_button_closes_the_window_it_is_in(cx: &mut TestAppContext) {
        start(Places::new(), cx);
        let (_, tool) = (page(MAIN, cx), page("tool", cx));
        let mut tool = VisualTestContext::from_window(tool, cx);
        tool.update(|window, cx| window.draw(cx).clear(cx));
        let width = tool.update(|window, _| window.viewport_size().width);
        tool.simulate_click(point(width - px(20.), px(20.)), Modifiers::none());
        assert!(!there("tool", cx) && there(MAIN, cx));
        assert_eq!(cx.windows().len(), 1);
    }

    #[gpui_kit::test]
    fn a_window_can_refuse_to_close(cx: &mut TestAppContext) {
        start(Places::new(), cx);
        page(MAIN, cx);
        let tool = page("tool", cx);
        let may = Rc::new(Cell::new(false));
        let say = may.clone();
        let _ = tool.update(cx, |_, window, cx| {
            on_close(window, cx, move |_, _| say.get());
            close(window, cx);
        });
        assert!(there("tool", cx));
        may.set(true);
        let _ = tool.update(cx, |_, window, cx| close(window, cx));
        cx.run_until_parked();
        assert!(!there("tool", cx) && there(MAIN, cx));
    }

    #[gpui_kit::test]
    fn a_name_has_one_window(cx: &mut TestAppContext) {
        start(Places::new(), cx);
        page(MAIN, cx);
        let tool = page("tool", cx);
        assert_eq!(page("tool", cx), tool);
        assert_eq!(cx.windows().len(), 2);
        assert_eq!(cx.update(|cx| front(cx)), Some(tool), "it is raised");
    }

    #[gpui_kit::test]
    fn a_place_is_told_once_the_window_rests(cx: &mut TestAppContext) {
        let told = start(Places::new(), cx);
        page(MAIN, cx);
        let tool = page("tool", cx);
        cx.executor().advance_clock(SETTLED * 2);
        told.take();
        for width in [710., 720., 730.] {
            cx.simulate_window_resize(tool, size(px(width), px(500.)));
            cx.run_until_parked();
        }
        assert!(moved(&told).is_empty(), "it still moves");
        cx.executor().advance_clock(SETTLED * 2);
        cx.run_until_parked();
        let places = moved(&told);
        assert_eq!(places.len(), 1);
        assert_eq!((places[0].0, places[0].1.width), ("tool", 730.));
        assert!(places[0].1.monitor.is_some());
        // Closed at once after a change, and opened again.
        cx.simulate_window_resize(tool, size(px(740.), px(500.)));
        let _ = tool.update(cx, |_, window, cx| close(window, cx));
        cx.run_until_parked();
        assert_eq!(moved(&told)[0].1.width, 740.);
        let tool = page("tool", cx);
        let bounds = tool.update(cx, |_, window, _| window.bounds()).unwrap();
        assert_eq!(bounds.size, size(px(740.), px(500.)));
    }

    /// A minimised window has no place worth keeping.
    #[gpui_kit::test]
    fn the_place_of_a_hidden_window_is_left_alone(cx: &mut TestAppContext) {
        let told = start(Places::new(), cx);
        let main = page(MAIN, cx);
        cx.executor().advance_clock(SETTLED * 2);
        told.take();
        cx.simulate_window_visibility_change(main, WindowVisibility::Hidden);
        cx.simulate_window_resize(main, size(px(160.), px(30.)));
        cx.run_until_parked();
        cx.executor().advance_clock(SETTLED * 2);
        cx.run_until_parked();
        assert!(moved(&told).is_empty());
    }

    /// What an entity with two windows does stays in the window it is for, whichever drew it last.
    #[gpui_kit::test]
    fn work_for_a_window_runs_in_it(cx: &mut TestAppContext) {
        struct Shared(Vec<AnyWindowHandle>);
        struct Says;
        impl EventEmitter<()> for Says {}
        struct Page(Entity<Shared>);
        impl Render for Page {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div().child(self.0.read(cx).0.len().to_string())
            }
        }
        let (shared, says) = cx.update(|cx| (cx.new(|_| Shared(Vec::new())), cx.new(|_| Says)));
        let (one, two) = (shared.clone(), shared.clone());
        let main: AnyWindowHandle = cx.add_window(|_, _| Page(one)).into();
        let _tool = cx.add_window(|_, _| Page(two));
        cx.run_until_parked();
        let _kept = main
            .update(cx, |_, window, cx| {
                shared.update(cx, |_, cx| {
                    let ran =
                        |s: &mut Shared, window: &mut Window| s.0.push(window.window_handle());
                    cx.defer_at(window, move |s, window, _| ran(s, window));
                    cx.spawn_in(window, async move |this, cx| {
                        this.update_at(cx, |s, window, _| ran(s, window)).unwrap();
                    })
                    .detach();
                    cx.subscribe_at(&says, window, move |s, _, _: &(), window, _| ran(s, window))
                })
            })
            .unwrap();
        cx.run_until_parked();
        says.update(cx, |_, cx| cx.emit(()));
        cx.run_until_parked();
        shared.read_with(cx, |s, _| assert_eq!(s.0, [main; 3]));
    }

    #[gpui_kit::test]
    fn any_window_of_bunshn_counts_as_in_front(cx: &mut TestAppContext) {
        let told = start(Places::new(), cx);
        let (main, tool) = (page(MAIN, cx), page("tool", cx));
        let looks = |cx: &mut TestAppContext| {
            main.update(cx, |_, window, cx| in_front(window, cx))
                .unwrap()
        };
        let _ = tool.update(cx, |_, window, _| window.activate_window());
        cx.run_until_parked();
        assert!(looks(cx));
        assert_eq!(told.borrow().last(), Some(&Event::Front(true)));
        assert_eq!(cx.update(|cx| front(cx)), Some(tool));
        // The main window goes to the tray, and back.
        cx.simulate_window_visibility_change(main, WindowVisibility::Hidden);
        assert!(!looks(cx));
        cx.simulate_window_visibility_change(main, WindowVisibility::Visible);
        assert!(looks(cx));
        VisualTestContext::from_window(tool, cx).deactivate_window();
        assert!(!looks(cx));
        assert_eq!(told.borrow().last(), Some(&Event::Front(false)));
    }

    /// Shows a part of the app, as a tool's window will.
    struct Part {
        app: Entity<crate::BunshnApp>,
        drawn: Rc<Cell<usize>>,
    }

    impl Render for Part {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.drawn.set(self.drawn.get() + 1);
            div().child(format!("{}", self.app.read(cx).threads.len()))
        }
    }

    #[gpui_kit::test]
    fn a_second_window_is_drawn_when_the_app_changes_and_not_while_idle(cx: &mut TestAppContext) {
        let (app, cx) = crate::drawn::app(cx);
        let drawn = Rc::new(Cell::new(0));
        let part = Part {
            app: app.clone(),
            drawn: drawn.clone(),
        };
        cx.update(|_, cx| {
            install(Places::new(), |_, _| {}, cx);
            let options = crate::chrome::window_options();
            open("tool", None, options, cx, |_, cx| cx.new(|_| part)).unwrap();
        });
        cx.run_until_parked();
        let first = drawn.get();
        assert!(first > 0);
        cx.executor().advance_clock(Duration::from_secs(30));
        cx.run_until_parked();
        assert_eq!(drawn.get(), first, "nothing changed");
        app.update(cx, |app, cx| {
            app.threads.push(crate::drawn::working(1));
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(drawn.get(), first + 1);
    }
}
