//! Updates in the window: when to look for one, what Settings > About and updates says about it, and
//! "Restart to update". What an update does to the files is in `update.rs`.

use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use bunshn_protocol::ThreadStatus;
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    dialog::AlertDialog,
    notification::Notification,
    switch::Switch,
};
use gpui_kit::*;

use crate::BunshnApp;
use crate::prefs::{Page, row};
use crate::settings_window::SETTINGS;
use crate::sidebar::icon;
use crate::theme::Palette;
use crate::update::{self, EVERY, Folder, Got, Hold, Limited, Version};
use crate::windows;

/// After the start, so that it is not in the way of it.
const FIRST: Duration = Duration::from_secs(15);

/// How long a restart that another device asked for waits for files that would be lost. That
/// device gives up after a minute (`RESTART` in the server's `update.rs`).
const FILES: Duration = Duration::from_secs(30);

const MOVE: &str = "Move Bunshn to Applications in Finder, then open it again.";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum State {
    /// Not looked yet.
    #[default]
    Idle,
    Looking,
    Downloading(Version),
    /// This is the newest version.
    Newest,
    /// The next start installs it.
    Ready(Version),
    /// macOS: downloaded, but it could not be installed, and why. Only the user has it tried again.
    Stuck(Version, String),
    /// The user has to install it.
    Tell(Version),
    /// macOS: once the app is in Applications it can update itself.
    Move(Version),
    /// GitHub answers no more requests until then, and whether Bunshn asks again by itself.
    Limited(SystemTime, bool),
    Failed(String),
}

impl State {
    /// `v` is downloaded.
    fn ready(here: &Folder, v: Version) -> Self {
        Self::ready_unless(v, here.blocked())
    }

    fn ready_unless(v: Version, blocked: Option<(Version, String)>) -> Self {
        match blocked {
            Some((stuck, why)) if stuck == v => State::Stuck(v, why),
            _ => State::Ready(v),
        }
    }

    fn words(&self) -> String {
        match self {
            State::Idle => String::new(),
            State::Looking => "Looking for a new version…".into(),
            State::Downloading(v) => format!("Downloading {v}…"),
            State::Newest => "Up to date".into(),
            State::Ready(v) => format!("{v} is ready. The next start of Bunshn installs it."),
            State::Stuck(v, why) => format!("{v} could not be installed ({why})"),
            State::Tell(v) => format!("{v} is out. This copy cannot replace itself."),
            State::Move(v) => format!("{v} is out. {MOVE}"),
            State::Limited(at, by_itself) => {
                let at = chrono::DateTime::<chrono::Local>::from(*at).format("%H:%M");
                let next = match by_itself {
                    true => format!("Bunshn looks again at {at}"),
                    false => format!("Look again after {at}"),
                };
                format!("GitHub is limiting requests from this network. {next}")
            }
            State::Failed(why) => format!("Could not update: {why}"),
        }
    }

    /// After a look that met GitHub's limit. It passes by itself, so only who `asked`, or has
    /// read of it before, is told.
    fn limited(self, at: SystemTime, asked: bool, by_itself: bool) -> Self {
        match self {
            before if !asked && !matches!(before, State::Limited(..)) => before,
            _ => State::Limited(at, by_itself),
        }
    }

    fn busy(&self) -> bool {
        matches!(self, State::Looking | State::Downloading(_))
    }

    /// macOS: what the install line may bring. `bad` did not work here.
    fn by_hand(&self, bad: Option<Version>) -> Option<Version> {
        match self {
            State::Stuck(v, _) => Some(*v),
            State::Tell(v) if cfg!(target_os = "macos") => Some(*v),
            State::Failed(_) => bad,
            _ => None,
        }
    }
}

#[derive(Default)]
pub struct Updates {
    state: State,
    /// The look or download in progress; dropping it ends that.
    task: Option<Task<()>>,
    /// The wait for the end of GitHub's limit.
    again: Option<Task<()>>,
    /// How many looks in a row met it.
    limited: u32,
    /// Since when another device waits for this app to restart.
    pub(crate) asked: Option<Instant>,
    /// macOS: a version that did not work here. The install line may bring it.
    bad: Option<Version>,
}

impl Updates {
    /// The newer version that is out, for "What's new".
    pub(crate) fn offered(&self) -> Option<Version> {
        match &self.state {
            State::Downloading(v)
            | State::Ready(v)
            | State::Stuck(v, _)
            | State::Tell(v)
            | State::Move(v) => Some(*v),
            _ => None,
        }
    }

    fn count(&mut self, found: &anyhow::Result<Option<Version>>) {
        let limited = matches!(found, Err(e) if e.is::<Limited>());
        self.limited = if limited { self.limited + 1 } else { 0 };
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum Restart {
    Now,
    /// It would lose files: the user says.
    Ask,
}

/// Also in `<data>/desktop.log`, as the window is soon closed (scripts/update-test.ps1 reads it).
fn failed(data: &Path, e: &anyhow::Error) -> State {
    let why = format!("{e:#}");
    let line = format!("could not update: {why}\n");
    let _ = crate::append_log(&data.join("desktop.log"), &line, 1 << 20);
    State::Failed(why)
}

impl BunshnApp {
    /// Look now and every few hours, while the setting is on.
    pub(crate) fn start_updates(&mut self, cx: &mut Context<Self>) {
        // Said at the first start, before there is an update that it stops.
        if Folder::here().is_some_and(|f| f.is_app() && f.hold() == Some(Hold::Move)) {
            let first = self.settings_err.take();
            let why = || format!("Bunshn cannot update itself here. {MOVE}");
            self.settings_err.set(first.or_else(|| Some(why())));
        }
        if update::current().is_none() {
            return;
        }
        if let Some(here) = Folder::here() {
            if let Some(v) = here.ready() {
                here.claim();
                self.updates.state = State::ready(&here, v);
            } else if let Some((v, why)) = here.bad() {
                self.updates.state = State::Failed(format!("{v} did not work here ({why})"));
                self.updates.bad = here.is_app().then_some(v);
            }
        }
        cx.spawn(async move |this, cx| {
            let mut wait = FIRST;
            loop {
                cx.background_executor().timer(wait).await;
                wait = EVERY;
                let look = |app: &mut Self, cx: &mut Context<Self>| {
                    if app.settings.auto_update {
                        app.look_for_update(false, cx);
                    }
                };
                if this.update(cx, look).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Look for a newer version and download it. One that did not work here is only tried again
    /// when the user `asked`.
    fn look_for_update(&mut self, asked: bool, cx: &mut Context<Self>) {
        let (Some(current), Some(here)) = (update::current(), Folder::here()) else {
            return;
        };
        if self.updates.state.busy() {
            return;
        }
        self.updates.again = None;
        let before = std::mem::replace(&mut self.updates.state, State::Looking);
        cx.notify();
        let data = self.data_dir.clone();
        let limited = self.updates.limited;
        self.updates.task = Some(cx.spawn(async move |this, cx| {
            let set = |state: State, cx: &mut AsyncApp| {
                this.update(cx, |app, cx| {
                    app.updates.state = state;
                    cx.notify();
                })
                .ok();
            };
            let found = update::find(current, limited).await;
            this.update(cx, |app, _| app.updates.count(&found)).ok();
            let state = match found {
                Ok(None) => (here.ready()).map_or(State::Newest, |v| State::ready(&here, v)),
                Ok(Some(v)) if here.ready() == Some(v) => State::ready(&here, v),
                Ok(Some(v)) if !asked && here.bad().is_some_and(|(bad, _)| bad == v) => before,
                Ok(Some(v)) => {
                    set(State::Downloading(v), cx);
                    // Off the window's thread: it reads the whole download to check it.
                    let got = cx.background_executor().spawn({
                        let here = here.clone();
                        async move { here.fetch(v).await }
                    });
                    match got.await {
                        Ok(Got::Ready) => State::Ready(v),
                        Ok(Got::Tell) if here.hold() == Some(Hold::Move) => State::Move(v),
                        Ok(Got::Tell) => State::Tell(v),
                        Err(e) => failed(&data, &e),
                    }
                }
                Err(e) => {
                    let mut state = failed(&data, &e);
                    if let Some(limit) = e.downcast_ref::<Limited>() {
                        let auto = this.update(cx, |app, cx| app.look_again(limit.again, cx));
                        state = before.limited(limit.again, asked, auto.unwrap_or_default());
                    }
                    here.ready().map_or(state, |v| State::ready(&here, v))
                }
            };
            if matches!(state, State::Ready(_) | State::Stuck(..)) {
                here.claim();
            }
            set(state, cx);
        }));
    }

    /// Look when GitHub answers again, not only at the next of the regular looks. False if the
    /// setting is off: then only the user looks.
    fn look_again(&mut self, at: SystemTime, cx: &mut Context<Self>) -> bool {
        if self.settings.auto_update {
            let wait = at.duration_since(SystemTime::now()).unwrap_or_default();
            self.updates.again = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                this.update(cx, |app, cx| app.look_for_update(false, cx))
                    .ok();
            }));
        }
        self.settings.auto_update
    }

    fn set_auto_update(&mut self, on: bool, cx: &mut Context<Self>) {
        if on {
            return self.look_for_update(false, cx);
        }
        self.updates = Updates {
            asked: self.updates.asked,
            ..Default::default()
        };
        if let Some(here) = Folder::here() {
            here.discard();
        }
    }

    /// The rows of Settings > About and updates.
    pub(crate) fn update_rows(&self, pal: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(current) = update::current() else {
            let why = if Version::parse(update::CURRENT).is_some() {
                "This build has no key to check updates with, so it does not update itself"
            } else {
                "A build of your own does not update itself"
            };
            let off = Switch::new("auto-update").checked(false).disabled(true);
            return vec![row(pal, "Update automatically", Some(why), off)];
        };
        let line = if current.is_dev() {
            "Follows the test builds (dev)"
        } else {
            "Follows the releases, never test builds"
        };
        let auto = self.switch(
            "auto-update",
            self.settings.auto_update,
            cx,
            |app, on, _, cx| {
                app.settings.auto_update = on;
                app.set_auto_update(on, cx);
            },
        );
        let state = &self.updates.state;
        let button = match state {
            State::Ready(_) | State::Stuck(..) => Button::new("update-restart")
                .label("Restart to update")
                .on_click(cx.listener(|app, _, window, cx| app.restart_to_update(window, cx))),
            State::Tell(v) => {
                let page = update::page(*v);
                Button::new("update-get")
                    .label("Open its page")
                    .on_click(move |_, _, cx| cx.open_url(&page))
            }
            _ => Button::new("update-look")
                .label("Look now")
                .disabled(state.busy())
                .on_click(cx.listener(|app, _, _, cx| app.look_for_update(true, cx))),
        };
        let copy = state.by_hand(self.updates.bad).map(|v| {
            Button::new("update-line")
                .label("Copy install line")
                .small()
                .tooltip("Quit Bunshn, then paste it in Terminal")
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(update::install_line(v)));
                })
        });
        let news = Button::new("update-news")
            .label("What's new")
            .small()
            .on_click(cx.listener(|app, _, _, cx| app.open_whats_new(cx)));
        let buttons = div()
            .flex()
            .gap(px(8.))
            .child(news)
            .children(copy)
            .child(button.small());
        let words = state.words();
        let words = (!words.is_empty()).then_some(words.as_str());
        vec![
            row(pal, "Update automatically", Some(line), auto),
            row(pal, &format!("Bunshn {current}"), words, buttons),
        ]
    }

    /// In the sidebar's footer while there is something for the user to do.
    pub(crate) fn update_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        let tip = match &self.updates.state {
            State::Ready(v) => format!("Restart to update to {v}"),
            State::Stuck(v, _) => format!("Bunshn {v} could not be installed"),
            State::Tell(v) | State::Move(v) => format!("Bunshn {v} is out"),
            _ => return None,
        };
        let open = |app: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
            app.open_settings(Page::About, cx)
        };
        Some(
            Button::new("update")
                .icon(icon("circle-arrow-up"))
                .ghost()
                .small()
                .tooltip(tip)
                .on_click(cx.listener(open)),
        )
    }

    /// What to do now for a device that asked for a restart. A file on its way to the server is on
    /// this computer's disk and goes on after the restart; one that is still being read is waited
    /// for.
    pub(crate) fn asked_restart(&mut self) -> Option<Restart> {
        let since = self.updates.asked?;
        let what = match self.files_only_here() {
            0 => Restart::Now,
            _ if since.elapsed() < FILES => return None,
            _ => Restart::Ask,
        };
        self.updates.asked = None;
        Some(what)
    }

    pub(crate) fn restart_if_asked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.asked_restart() {
            Some(Restart::Now) if self.note_waits(cx) => self.refuse_restart(window, cx),
            Some(Restart::Now) => restart(window, cx),
            Some(Restart::Ask) => self.ask_restart(false, window, cx),
            None => {}
        }
    }

    /// A half-written note in Settings would stop the restart.
    fn note_waits(&self, cx: &App) -> bool {
        windows::find(SETTINGS, cx).is_some() && self.prefs.memory.changed(cx)
    }

    /// Another device asked, so nothing is raised over what the user here is doing. Both are told.
    fn refuse_restart(&self, window: &mut Window, cx: &mut Context<Self>) {
        struct NoteWaits;
        if let Some(here) = Folder::here() {
            here.refuse("a note in Settings there is not saved yet");
        }
        let app = cx.entity().downgrade();
        let text = "A note in Settings is not saved. The next start installs the update.";
        let note = Notification::warning(text)
            .title("Bunshn did not restart to update")
            .id::<NoteWaits>()
            .autohide(false)
            .on_click(move |_, _, cx| {
                app.update(cx, |app, cx| app.open_settings(Page::Memory, cx))
                    .ok();
            });
        window.push_notification(note, cx);
    }

    /// Quit and start again. Asks first if that ends work on this computer.
    pub(crate) fn restart_to_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_restart(true, window, cx);
    }

    /// `pressed`: by the user here, and not by another device.
    fn ask_restart(&mut self, pressed: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !crate::net::owns_server() {
            let why = "The server on this computer was not started by this window. The update can \
                       be installed once that server has ended and Bunshn starts again.";
            let say = move |alert: AlertDialog, _: &mut Window, _: &mut App| {
                alert
                    .title("Bunshn cannot restart its server")
                    .description(why)
            };
            return match pressed {
                true => window.open_alert_dialog(cx, say),
                false => self.open_quietly(window, cx, |w, cx| w.open_alert_dialog(cx, say)),
            };
        }
        let Some(work) = self.work_here() else {
            return restart(window, cx);
        };
        let later = match self.updates.state {
            State::Stuck(..) => "",
            _ => " If you wait, the next start of Bunshn installs the update.",
        };
        let ask = move |alert: AlertDialog, _: &mut Window, _: &mut App| {
            alert
                .title("Restart Bunshn now?")
                .description(format!("{work}. A restart ends that.{later}"))
                .confirm()
                .ok_text("Restart")
                .cancel_text("Later")
                .on_ok(|_, window, cx| {
                    restart(window, cx);
                    true
                })
        };
        match pressed {
            true => window.open_alert_dialog(cx, ask),
            false => self.open_quietly(window, cx, |w, cx| w.open_alert_dialog(cx, ask)),
        }
    }

    /// What the end of this app and its server ends, in words.
    pub(crate) fn work_here(&self) -> Option<String> {
        let here = |id| {
            self.project_env
                .get(id)
                .is_some_and(|e| e == crate::env::LOCAL)
        };
        let local: Vec<_> = self
            .threads
            .iter()
            .filter(|t| here(&t.project_id))
            .collect();
        let agents = local.iter().filter(|t| t.status != ThreadStatus::Idle);
        let runs = local.iter().filter_map(|t| self.runs.get(&t.id)).flatten();
        let commands = runs.filter(|r| r.ended_at.is_none());
        // The user's own shells: one may have a build in it.
        let shells = local
            .iter()
            .filter_map(|t| self.terms.get(&(t.id.clone(), 0)));
        let shells = shells.filter(|t| t.exited.is_none());
        let work = bunshn_update::at_work(agents.count(), commands.count(), shells.count());
        let files = match self.files_only_here() {
            0 => None,
            n => Some(format!("{n} attached file(s) have not reached the server")),
        };
        let work: Vec<_> = work.into_iter().chain(files).collect();
        (!work.is_empty()).then(|| work.join(". "))
    }
}

/// Quit and start again. A half-written note in Settings stops it: a restart that was not done now
/// installs its update at the next start.
pub(crate) fn restart(window: &Window, cx: &mut App) {
    let window = window.window_handle();
    crate::settings_window::quit(cx, move |cx| {
        let Err(e) = update::start_after_quit(&crate::data_dir()) else {
            return true;
        };
        let why = format!("Bunshn could not start again: {e:#}");
        let why = Notification::error(why);
        let _ = window.update(cx, |_, window, cx| window.push_notification(why, cx));
        false
    });
}

#[cfg(test)]
mod tests {
    use super::{State, Version};

    #[core::prelude::v1::test]
    fn a_stuck_update_keeps_its_reason_and_the_install_line() {
        let v = |s: &str| Version::parse(s).unwrap();
        let stuck = || Some((v("0.6.0"), "no room".to_owned()));
        let state = State::ready_unless(v("0.6.0"), stuck());
        assert_eq!(state.words(), "0.6.0 could not be installed (no room)");
        assert_eq!(state.by_hand(None), Some(v("0.6.0")));
        // A newer download has not been tried yet.
        let newer = State::ready_unless(v("0.7.0"), stuck());
        assert_eq!(newer, State::Ready(v("0.7.0")));
        assert_eq!(newer.by_hand(None), None);
    }

    #[core::prelude::v1::test]
    fn only_who_asked_reads_of_githubs_limit() {
        let at = |s| std::time::UNIX_EPOCH + std::time::Duration::from_secs(s);
        // By itself: nothing changes on the screen.
        for before in [
            State::Idle,
            State::Newest,
            State::Tell(Version::parse("0.6.0").unwrap()),
        ] {
            assert_eq!(before.clone().limited(at(60), false, true), before);
        }
        let told = State::Newest.limited(at(60), true, true);
        assert_eq!(told, State::Limited(at(60), true));
        // What is on the screen stays right.
        let later = told.limited(at(3660), false, true);
        assert_eq!(later, State::Limited(at(3660), true));
        let clock = chrono::DateTime::<chrono::Local>::from(at(3660)).format("%H:%M");
        let lead = "GitHub is limiting requests from this network.";
        assert_eq!(
            later.words(),
            format!("{lead} Bunshn looks again at {clock}")
        );
        let off = State::Idle.limited(at(3660), true, false);
        assert_eq!(off.words(), format!("{lead} Look again after {clock}"));
    }

    #[core::prelude::v1::test]
    fn any_other_result_ends_the_count_of_refusals() {
        let limit = || {
            let again = std::time::UNIX_EPOCH;
            Err(anyhow::Error::new(super::Limited { again }))
        };
        for other in [
            Ok(None),
            Ok(Version::parse("0.6.0")),
            Err(anyhow::anyhow!("403")),
        ] {
            let mut updates = super::Updates::default();
            updates.count(&limit());
            updates.count(&limit());
            assert_eq!(updates.limited, 2);
            updates.count(&other);
            assert_eq!(updates.limited, 0);
        }
    }

    #[core::prelude::v1::test]
    fn why_an_update_failed_is_in_the_log() {
        let dir = std::env::temp_dir().join(format!("bunshn-updater-{}", std::process::id()));
        let e = anyhow::anyhow!("error 403").context("no answer");
        let state = super::failed(&dir, &e);
        let log = std::fs::read_to_string(dir.join("desktop.log"));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(state, super::State::Failed("no answer: error 403".into()));
        assert_eq!(log.unwrap(), "could not update: no answer: error 403\n");
    }

    /// Another device asked: whatever has the keyboard here keeps it, but a button does not: Enter
    /// would press it behind the question.
    #[gpui_kit::test]
    fn a_remote_question_takes_no_keyboard(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::component::WindowExt as _;
        let (app, cx) = crate::drawn::main_window(cx);
        for (pressed, none) in [(false, false), (false, true), (true, false)] {
            app.update_in(cx, |app, window, cx| match none {
                true => window.blur(cx),
                false => window.focus(&app.focus, cx),
            });
            app.update_in(cx, |app, window, cx| app.ask_restart(pressed, window, cx));
            cx.run_until_parked();
            app.update_in(cx, |app, window, cx| {
                assert!(window.has_active_dialog(cx), "it is seen");
                assert_eq!(app.focus.is_focused(window), !pressed);
                window.close_all_dialogs(cx);
            });
            cx.run_until_parked();
        }
        let button = cx.update(|_, cx| cx.focus_handle());
        app.update_in(cx, |app, window, cx| {
            window.focus(&button, cx);
            app.ask_restart(false, window, cx);
            assert!(app.focus.is_focused(window));
        });
    }
}
