//! OS notifications: which events raise one, what it says, and the settings page about them.
//! Bursts coalesce into one per `GAP`.

use std::time::{Duration, Instant};

use bunshn_client::words::{permit, visible};
use bunshn_protocol::{ApprovalId, Event, GoalStatus, LimitStop, Thread, ThreadId, ThreadOrigin};
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::cards::glyph;
use crate::prefs::{card, heading, row};
use crate::theme::{self, Palette};
use crate::windows::UpdateAt as _;
use crate::{BunshnApp, View};

/// At most one notification per this long; what arrives meanwhile is named in the next one.
pub const GAP: Duration = Duration::from_secs(5);
/// What belongs to an event comes right after it: the questions of a request, the limit that
/// failed a turn.
const SETTLE: Duration = Duration::from_millis(300);
/// Characters of what a thread wants.
const LINE: usize = 120;

/// Settings > Notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notify {
    pub needs_you: bool,
    pub finished: bool,
    pub failed: bool,
    /// A goal is met, or stops before that.
    pub goal: bool,
    pub limit: bool,
    /// Also while the window is in front, for threads other than the open one.
    pub in_front: bool,
    pub sound: bool,
    /// Mark the taskbar button.
    pub mark: bool,
}

impl Default for Notify {
    fn default() -> Self {
        Self {
            needs_you: true,
            finished: false,
            failed: true,
            goal: true,
            limit: true,
            in_front: true,
            sound: false,
            mark: true,
        }
    }
}

impl Notify {
    /// The switches for the one setting there was before.
    pub fn from_old(old: crate::settings::OldNotifications) -> Self {
        use crate::settings::OldNotifications as Old;
        let all = old == Old::All;
        Self {
            needs_you: old != Old::Off,
            finished: all,
            failed: all,
            goal: all,
            limit: all,
            ..Self::default()
        }
    }

    fn wants(&self, kind: Kind) -> bool {
        match kind {
            Kind::NeedsYou => self.needs_you,
            Kind::Finished => self.finished,
            Kind::Failed => self.failed,
            Kind::Limit | Kind::GoesOn => self.limit,
            Kind::GoalMet | Kind::GoalStops => self.goal,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    NeedsYou,
    Finished,
    Failed,
    /// A usage limit stops the thread.
    Limit,
    /// The limit is over and the thread goes on by itself.
    GoesOn,
    GoalMet,
    /// Not met: at its cap, stuck, or its turn failed.
    GoalStops,
}

#[derive(Debug, Clone)]
pub struct Note {
    pub thread_id: ThreadId,
    /// The thread's title, of a request with the threads above it.
    pub title: String,
    pub kind: Kind,
    /// One line about it; may be empty.
    pub what: String,
    pub ask: Option<ApprovalId>,
}

#[derive(Debug, PartialEq)]
pub struct Balloon {
    pub title: String,
    pub text: String,
    /// Opened when the balloon is clicked: the latest note's thread.
    pub thread_id: ThreadId,
    /// What that thread asks.
    pub ask: Option<ApprovalId>,
}

#[derive(Default)]
pub struct Coalescer {
    last: Option<Instant>,
    pending: Vec<Note>,
    /// A flush is on its way.
    due: bool,
}

impl Coalescer {
    /// Queue a note. When no flush is due yet, returns how long to wait before calling `flush`.
    pub fn push(&mut self, now: Instant, note: Note) -> Option<Duration> {
        self.pending.push(note);
        (!std::mem::replace(&mut self.due, true)).then(|| {
            self.last
                .map_or(SETTLE, |l| (l + GAP).saturating_duration_since(now))
                .max(SETTLE)
        })
    }

    /// Take back what is queued about a thread.
    fn forget(&mut self, id: &ThreadId, kind: Kind) {
        self.pending
            .retain(|n| &n.thread_id != id || n.kind != kind);
    }

    /// The balloon for everything queued, if anything is.
    pub fn flush(&mut self, now: Instant) -> Option<Balloon> {
        self.due = false;
        let notes = std::mem::take(&mut self.pending);
        let last = notes.last()?;
        self.last = Some(now);
        let n = notes.len();
        let all = |k: &dyn Fn(Kind) -> bool| notes.iter().all(|n| k(n.kind));
        let title = match (n, last.kind) {
            (1, Kind::NeedsYou) => "Needs you".to_owned(),
            (1, Kind::Finished) => "Turn finished".to_owned(),
            (1, Kind::Failed) => "Turn failed".to_owned(),
            (1, Kind::Limit) => "Limit reached".to_owned(),
            (1, Kind::GoesOn) => "Goes on again".to_owned(),
            (1, Kind::GoalMet) => "Goal met".to_owned(),
            (1, Kind::GoalStops) => "Goal stopped".to_owned(),
            _ if all(&|k| k == Kind::NeedsYou) => format!("{n} agents need you"),
            _ if all(&|k| matches!(k, Kind::Finished | Kind::Failed)) => {
                format!("{n} turns ended")
            }
            _ if all(&|k| k == Kind::Limit) => format!("A limit stopped {n} threads"),
            _ if all(&|k| k == Kind::GoesOn) => format!("{n} threads go on again"),
            _ if all(&|k| k == Kind::GoalMet) => format!("{n} goals met"),
            _ if all(&|k| k == Kind::GoalStops) => format!("{n} goals stopped"),
            _ => format!("{n} updates"),
        };
        let mut titles: Vec<&str> = Vec::new();
        for n in &notes {
            if !titles.contains(&n.title.as_str()) {
                titles.push(&n.title);
            }
        }
        let text = match n {
            1 if !last.what.is_empty() => format!("{}\n{}", last.title, last.what),
            _ => titles.join(", "),
        };
        Some(Balloon {
            title,
            text,
            thread_id: last.thread_id.clone(),
            ask: last.ask.clone(),
        })
    }
}

/// The first line of `text`, cut short.
fn line(text: &str) -> String {
    let first = text.lines().map(str::trim).find(|l| !l.is_empty());
    let text = visible(first.unwrap_or_default());
    match text.char_indices().nth(LINE) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text,
    }
}

/// What an approval asks for: "Wants to run cargo publish --dry-run".
fn wants(tool: &str, summary: &str, input_json: &str, thread: &dyn Fn(&str) -> String) -> String {
    if tool == "ExitPlanMode" {
        return "Has a plan for you to read".to_owned();
    }
    let p = permit(tool, summary, input_json, thread);
    let ask = p.title.trim_end_matches('?');
    let ask = ask.strip_suffix(" command").unwrap_or(ask);
    let mut ask = ask.chars();
    let first = ask.next().map(|c| c.to_ascii_lowercase());
    let object = if !p.target.is_empty() {
        p.target.clone()
    } else {
        let text = p.texts.first();
        let named = text.filter(|t| !t.name.is_empty()).map(|t| t.name.clone());
        named
            .or_else(|| text.and_then(|t| t.lines.first().map(|(_, l)| l.clone())))
            .or_else(|| p.short.first().map(|(_, v)| v.clone()))
            .unwrap_or_default()
    };
    let first = first.into_iter().collect::<String>();
    line(&format!("Wants to {first}{} {object}", ask.as_str()))
}

impl BunshnApp {
    /// Queue a notification for `ev`, if the settings ask for it.
    pub(crate) fn notify_event(&mut self, ev: &Event, window: &Window, cx: &mut Context<Self>) {
        match ev {
            Event::ApprovalRequested {
                thread_id,
                approval_id,
                tool_name,
                input_summary,
                input_json,
                ..
            } => {
                let what = wants(tool_name, input_summary, input_json, &|id| {
                    self.thread_label(id)
                });
                let ask = Some(approval_id.clone());
                self.note(thread_id, Kind::NeedsYou, what, ask, window, cx);
            }
            // It follows its request, whose note is still held.
            Event::QuestionAsked {
                thread_id,
                questions,
                ..
            } => {
                let mut notes = self.notes.pending.iter_mut().rev();
                let its = |n: &&mut Note| &n.thread_id == thread_id && n.kind == Kind::NeedsYou;
                if let (Some(n), Some(q)) = (notes.find(its), questions.first()) {
                    n.what = line(&q.question);
                }
            }
            Event::TurnCompleted {
                thread_id,
                ok,
                error,
                ..
            } => {
                let kind = if *ok { Kind::Finished } else { Kind::Failed };
                let what = line(error.as_deref().unwrap_or_default());
                self.note(thread_id, kind, what, None, window, cx);
            }
            _ => {}
        }
    }

    /// The limit that stops a thread is another now; `was` is the one before.
    pub(crate) fn notify_limit(
        &mut self,
        id: &ThreadId,
        was: Option<LimitStop>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let now = chrono::Local::now().timestamp_millis();
        match (was, self.stop_of(id)) {
            (None, Some(stop)) => {
                let what = crate::limitstop::in_a_line(stop);
                // The turn it failed is not news of its own.
                self.notes.forget(id, Kind::Failed);
                self.note(id, Kind::Limit, what, None, window, cx);
            }
            // By itself: not because the user wrote to it or stopped it.
            (Some(was), None)
                if crate::limitstop::goes_on(&was).is_some_and(|t| t <= now + 60_000) =>
            {
                self.note(id, Kind::GoesOn, String::new(), None, window, cx);
            }
            _ => {}
        }
    }

    /// The goal of a thread stands differently now; `was` is how it stood before.
    pub(crate) fn notify_goal(
        &mut self,
        id: &ThreadId,
        was: Option<GoalStatus>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(g) = self
            .goal_of(id)
            .filter(|_| was == Some(GoalStatus::Working))
        else {
            return;
        };
        let its = self.threads.iter().find(|t| &t.id == id);
        let now = chrono::Local::now().timestamp_millis();
        let Some(what) = its.and_then(|t| bunshn_client::goals::outcome(g, t.provider, now)) else {
            return;
        };
        let kind = match g.status {
            GoalStatus::Met => Kind::GoalMet,
            _ => Kind::GoalStops,
        };
        // Its turn is not news of its own.
        if self.settings.notify.goal {
            self.notes.forget(id, Kind::Finished);
            self.notes.forget(id, Kind::Failed);
        }
        self.note(id, kind, what, None, window, cx);
    }

    /// The agent of the thread above hears what comes of `t`, and tells the user. As on the server
    /// (`hears` in its `automation.rs`).
    fn reports(&self, t: &Thread) -> bool {
        let above = self
            .threads
            .iter()
            .find(|p| Some(&p.id) == t.parent_id.as_ref());
        let Some(above) = above.filter(|_| bunshn_client::workers::is_worker(t)) else {
            return false;
        };
        let one = bunshn_protocol::one_main(&self.projects);
        // The orchestrator always hears, too.
        let orchestrates = crate::threads::orchestrates(above) && above.parent_id.is_none();
        t.origin == Some(ThreadOrigin::Agent)
            || above.auto_continue
            || one(&above.id)
            || orchestrates
    }

    fn note(
        &mut self,
        id: &ThreadId,
        kind: Kind,
        what: String,
        ask: Option<ApprovalId>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let on = self.settings.notify;
        let open = self.view == View::Chat
            && (self.selected.as_ref() == Some(id) || self.kid_beside(id, cx));
        if !on.wants(kind) || crate::windows::in_front(window, cx) && (open || !on.in_front) {
            return;
        }
        let Some(t) = self.threads.iter().find(|t| &t.id == id) else {
            return;
        };
        // Of a sub-thread, only what nobody else tells the user.
        let own = crate::flow::own(t);
        let unheard = match kind {
            Kind::NeedsYou => true,
            Kind::Finished | Kind::GoalMet => false,
            Kind::Failed | Kind::GoalStops => what != "interrupted" && !self.reports(t),
            // No report says so.
            Kind::GoesOn => true,
            // The report waits until a stop is over that has an end.
            Kind::Limit => {
                let planned = self.stop_of(id).and_then(crate::limitstop::goes_on);
                planned.is_some() || !self.reports(t)
            }
        };
        if !own && !unheard {
            return;
        }
        let note = Note {
            thread_id: id.clone(),
            title: match own && kind != Kind::NeedsYou {
                true => line(&t.title),
                false => way(&self.way_to(id, None)),
            },
            kind,
            what,
            ask,
        };
        let Some(wait) = self.notes.push(Instant::now(), note) else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update_at(cx, |app, window, cx| {
                if let Some(b) = app.notes.flush(Instant::now()) {
                    show(&b, &app.settings.notify, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn page_notifications(&self, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let on = self.settings.notify;
        type Set = fn(&mut Notify) -> &mut bool;
        let switch = |id, mut now: Notify, set: Set, cx: &mut Context<Self>| {
            self.switch(id, *set(&mut now), cx, move |app, v, _, _| {
                *set(&mut app.settings.notify) = v;
            })
        };
        let kinds: [(&str, Hsla, &str, &'static str, Set); 5] = [
            (
                "circle-question-mark",
                pal.warning_fg,
                "An agent needs you",
                "notify-needs",
                |n| &mut n.needs_you,
            ),
            (
                "circle-check",
                pal.success_fg,
                "A turn is finished",
                "notify-finished",
                |n| &mut n.finished,
            ),
            (
                "circle-x",
                pal.error_fg,
                "A turn failed",
                "notify-failed",
                |n| &mut n.failed,
            ),
            (
                "target",
                pal.primary,
                "A goal is met, or stops",
                "notify-goal",
                |n| &mut n.goal,
            ),
            (
                "hourglass",
                pal.warning_fg,
                "A limit stops a thread, or it goes on again",
                "notify-limit",
                |n| &mut n.limit,
            ),
        ];
        let when = kinds.map(|(icon, tone, title, id, set)| {
            div()
                .flex()
                .items_center()
                .pl(px(16.))
                .child(glyph(icon, theme::glyph::MD, tone))
                .child(div().flex_1().min_w_0().child(row(
                    pal,
                    title,
                    None,
                    switch(id, on, set, cx),
                )))
                .into_any_element()
        });
        let front = RadioGroup::horizontal("notify-front")
            .child(Radio::new("front-never").label("Never"))
            .child(Radio::new("front-others").label("For other threads"))
            .selected_index(Some(usize::from(on.in_front)))
            .on_click(cx.listener(|app, ix: &usize, _, cx| {
                app.settings.notify.in_front = *ix == 1;
                app.save_settings();
                cx.notify();
            }));
        let mut how = vec![row(pal, "While Bunshn is in front", None, front)];
        // Elsewhere the system decides about the sound.
        if cfg!(windows) {
            let sound = switch("notify-sound", on, |n| &mut n.sound, cx);
            how.push(row(pal, "Sound", None, sound));
        }
        // Wayland has no way to mark a window.
        if !cfg!(target_os = "linux") || cx.compositor_name() == "X11" {
            let mark = switch("notify-mark", on, |n| &mut n.mark, cx);
            how.push(row(pal, "Mark the taskbar button", None, mark));
        }
        div()
            .child(heading("Tell me when", pal))
            .child(card(pal, when.into()))
            .child(heading("How", pal))
            .child(card(pal, how))
            .into_any_element()
    }
}

/// Which thread asks, with those above it. Balloons cut a long text at its end, where the thread
/// is.
fn way(path: &[String]) -> String {
    let short = |name: &String| -> String {
        let cut: String = name.chars().take(40).collect();
        let more = cut.len() < name.len();
        if more { cut + "\u{2026}" } else { cut }
    };
    let names: Vec<_> = path.iter().map(short).collect();
    // The last ones say the most.
    visible(&names[names.len().saturating_sub(4)..].join(" \u{203a} "))
}

/// Windows shows it from the tray icon; elsewhere, and in tests, GPUI hands it to the system.
fn show(b: &Balloon, on: &Notify, window: &Window, cx: &App) {
    #[cfg(all(windows, not(test)))]
    {
        let _ = (window, cx);
        let (id, ask) = (b.thread_id.clone(), b.ask.clone());
        crate::tray::balloon(&b.title, &b.text, id, ask, on.sound, on.mark);
    }
    #[cfg(any(test, not(windows)))]
    {
        // The freedesktop servers read markup in the text.
        let body = if cfg!(target_os = "linux") {
            escaped(&b.text)
        } else {
            b.text.clone()
        };
        cx.show_system_notification(SystemNotification {
            tag: b.thread_id.0.clone().into(),
            title: b.title.clone().into(),
            body: body.into(),
            actions: Vec::new(),
        });
        if on.mark {
            window.request_attention();
        }
    }
}

#[cfg(any(test, not(windows)))]
fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// A click on a notification opens its thread. On Windows the tray icon hears of it.
#[cfg(any(test, not(windows)))]
pub fn listen(app: WeakEntity<BunshnApp>, window: &Window, cx: &App) {
    // The system shows a notification only from an app with a name.
    cx.set_app_identity("bunshn", &crate::chrome::app_name());
    let window = window.window_handle();
    cx.on_system_notification_response(move |said, cx| {
        let id = ThreadId(said.tag.to_string());
        window
            .update(cx, |_, window, cx| {
                #[cfg(target_os = "linux")]
                crate::linux::show_window(window, cx);
                #[cfg(not(target_os = "linux"))]
                window.activate_window();
                app.update(cx, |app, cx| {
                    // The tag has no room for the request: the first one it still waits with.
                    let its = app.threads.iter().find(|t| t.id == id);
                    if its.is_some_and(bunshn_client::asks::waits) {
                        app.go_to_ask(&id, window, cx)
                    } else {
                        app.open_sub(&id, window, cx)
                    }
                })
            })
            .ok();
    });
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bunshn_protocol::{ApprovalId, Question, ThreadOrigin, ThreadStatus, TurnId};
    use gpui_kit::{Entity, SystemNotificationResponse, TestAppContext, VisualTestContext};

    use super::{
        BunshnApp, Coalescer, Event, GAP, Instant, Kind, LimitStop, Note, Notify, SETTLE, ThreadId,
        listen, wants,
    };
    use crate::{View, drawn, net::NetEvent};

    fn note(id: &str, kind: Kind) -> Note {
        Note {
            thread_id: ThreadId(id.into()),
            title: format!("T{id}"),
            kind,
            what: String::new(),
            ask: (kind == Kind::NeedsYou).then(|| ApprovalId(format!("a{id}"))),
        }
    }

    #[core::prelude::v1::test]
    fn bursts_wait_and_coalesce() {
        let mut c = Coalescer::default();
        let t0 = Instant::now();
        assert_eq!(c.push(t0, note("1", Kind::NeedsYou)), Some(SETTLE));
        let b = c.flush(t0).unwrap();
        assert_eq!((b.title.as_str(), b.text.as_str()), ("Needs you", "T1"));

        // Two more within the gap: one flush scheduled for the rest of the gap.
        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(
            c.push(t1, note("2", Kind::NeedsYou)),
            Some(Duration::from_secs(4))
        );
        // Taken back and followed by another: still that one flush.
        c.forget(&ThreadId("2".into()), Kind::NeedsYou);
        assert_eq!(c.push(t1, note("2", Kind::NeedsYou)), None);
        assert_eq!(c.push(t1, note("3", Kind::NeedsYou)), None);
        assert_eq!(c.push(t1, note("3", Kind::NeedsYou)), None);
        let b = c.flush(t0 + GAP).unwrap();
        assert_eq!(b.title, "3 agents need you");
        assert_eq!(b.text, "T2, T3");
        assert_eq!(b.thread_id, ThreadId("3".into()));
        assert_eq!(b.ask, Some(ApprovalId("a3".into())));
        assert_eq!(c.flush(t0 + GAP), None);

        // After a quiet gap the next one goes at once again.
        let t2 = t0 + GAP * 3;
        assert_eq!(c.push(t2, note("4", Kind::Failed)), Some(SETTLE));
        assert_eq!(c.flush(t2).unwrap().title, "Turn failed");
    }

    #[core::prelude::v1::test]
    fn titles_of_several() {
        let mut c = Coalescer::default();
        let t = Instant::now();
        let mut title = |kinds: &[Kind]| {
            for (i, k) in kinds.iter().enumerate() {
                c.push(t, note(&i.to_string(), *k));
            }
            c.flush(t).unwrap().title
        };
        assert_eq!(title(&[Kind::Finished, Kind::Failed]), "2 turns ended");
        assert_eq!(title(&[Kind::Finished, Kind::NeedsYou]), "2 updates");
        assert_eq!(
            title(&[Kind::Limit, Kind::Limit]),
            "A limit stopped 2 threads"
        );
        assert_eq!(
            title(&[Kind::GoesOn, Kind::GoesOn]),
            "2 threads go on again"
        );
    }

    #[core::prelude::v1::test]
    fn what_an_approval_asks_for_is_one_line() {
        let ask = |tool: &str, json: &str| wants(tool, "", json, &str::to_owned);
        assert_eq!(
            ask("Bash", r#"{"command":"cargo publish --dry-run\nrm -rf /"}"#),
            "Wants to run cargo publish --dry-run"
        );
        assert_eq!(
            ask(
                "Edit",
                r#"{"file_path":"src/a.rs","old_string":"a","new_string":"b"}"#
            ),
            "Wants to edit file src/a.rs"
        );
        assert_eq!(ask("ExitPlanMode", "{}"), "Has a plan for you to read");
        let long = format!(r#"{{"command":"{}"}}"#, "x".repeat(5000));
        assert!(ask("Bash", &long).chars().count() <= 121);
    }

    /// The app with the threads t1 (open), t2 and t3, a sub-thread of t2.
    fn app(cx: &mut TestAppContext) -> (Entity<BunshnApp>, &mut VisualTestContext) {
        let (app, cx) = drawn::main_window(cx);
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, drawn::project("p", "t1"));
            app.threads = (1..4).map(drawn::working).collect::<Vec<_>>().into();
            app.threads[2].parent_id = Some(ThreadId("t2".into()));
            app.threads[2].origin = Some(ThreadOrigin::Spawn);
            app.selected = Some(ThreadId("t1".into()));
            listen(cx.weak_entity(), window, cx);
        });
        cx.deactivate_window();
        (app, cx)
    }

    /// What is shown once `events` came in.
    fn hear(
        app: &Entity<BunshnApp>,
        cx: &mut VisualTestContext,
        events: Vec<Event>,
    ) -> Vec<(String, String)> {
        let before = cx.shown_system_notifications().len();
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            for ev in events {
                app.apply(env.clone(), NetEvent::Event(ev), window, cx);
            }
        });
        cx.executor().advance_clock(GAP * 2);
        cx.run_until_parked();
        let shown = cx.shown_system_notifications().split_off(before);
        let words = |n: gpui_kit::SystemNotification| (n.title.to_string(), n.body.to_string());
        shown.into_iter().map(words).collect()
    }

    fn set(app: &Entity<BunshnApp>, cx: &mut VisualTestContext, f: impl FnOnce(&mut Notify)) {
        app.update(cx, |app, _| f(&mut app.settings.notify));
    }

    fn asks(id: &str) -> Event {
        Event::ApprovalRequested {
            thread_id: ThreadId(id.into()),
            approval_id: ApprovalId("a".into()),
            tool_name: "Bash".into(),
            input_summary: "ls".into(),
            input_json: r#"{"command":"ls"}"#.into(),
            call_id: None,
        }
    }

    fn ended(id: &str, error: Option<&str>) -> Event {
        Event::TurnCompleted {
            thread_id: ThreadId(id.into()),
            turn_id: TurnId("u".into()),
            ok: error.is_none(),
            error: error.map(Into::into),
            usage: None,
        }
    }

    fn limit(id: &str, resume_at: Option<i64>) -> Event {
        let thread_id = ThreadId(id.into());
        Event::LimitStopChanged {
            thread_id: thread_id.clone(),
            stop: Some(LimitStop {
                thread_id,
                name: "5-hour".into(),
                resets_at: None,
                resume_at,
                held: false,
                tries: 0,
            }),
        }
    }

    fn over(id: &str) -> Event {
        Event::LimitStopChanged {
            thread_id: ThreadId(id.into()),
            stop: None,
        }
    }

    fn one(title: &str, body: &str) -> Vec<(String, String)> {
        vec![(title.into(), body.into())]
    }

    #[gpui_kit::test]
    fn a_goal_is_met_or_stops(cx: &mut TestAppContext) {
        use bunshn_protocol::GoalStatus as Is;
        let (app, cx) = app(cx);
        let goal = |status| {
            let mut goal = crate::goal::tests::goal(status, 9, 1000);
            goal.thread_id = ThreadId("t2".into());
            Event::GoalChanged {
                thread_id: goal.thread_id.clone(),
                goal: Some(goal),
            }
        };
        // The turn that ended with it is the same news.
        let over = |s, error| vec![goal(Is::Working), ended("t2", error), goal(s)];
        let met = one("Goal met", "Thread 2\nMet after 9 rounds and 54m, $10");
        assert_eq!(hear(&app, cx, over(Is::Met, None)), met);
        let at = one("Goal stopped", "Thread 2\nAt $10, after 9 rounds and 54m");
        assert_eq!(hear(&app, cx, over(Is::Capped, Some("cap"))), at);
        assert_eq!(hear(&app, cx, over(Is::Failed, Some("boom"))).len(), 1);
        // The user did that.
        assert_eq!(
            hear(&app, cx, vec![goal(Is::Working), goal(Is::Paused)]),
            []
        );
        // Its cap was raised, no more.
        assert_eq!(hear(&app, cx, vec![goal(Is::Capped)]), []);
        set(&app, cx, |n| n.goal = false);
        assert_eq!(hear(&app, cx, over(Is::Met, None)), []);
    }

    #[gpui_kit::test]
    fn an_agent_needs_you(cx: &mut TestAppContext) {
        let (app, cx) = app(cx);
        let said = one("Needs you", "p › Thread 2\nWants to run ls");
        assert_eq!(hear(&app, cx, vec![asks("t2")]), said);
        // A sub-thread too, for only the user can answer it.
        let said = one("Needs you", "p › Thread 2 › Thread 3\nWants to run ls");
        assert_eq!(hear(&app, cx, vec![asks("t3")]), said);
        let question = Event::QuestionAsked {
            thread_id: ThreadId("t2".into()),
            approval_id: ApprovalId("a".into()),
            questions: vec![Question {
                header: "Library".into(),
                question: "Which library?".into(),
                options: Vec::new(),
                multi_select: false,
                allow_other: true,
            }],
        };
        let said = one("Needs you", "p › Thread 2\nWhich library?");
        assert_eq!(hear(&app, cx, vec![asks("t2"), question]), said);
        set(&app, cx, |n| n.needs_you = false);
        assert_eq!(hear(&app, cx, vec![asks("t2")]), []);
    }

    #[gpui_kit::test]
    fn a_turn_is_finished(cx: &mut TestAppContext) {
        let (app, cx) = app(cx);
        assert_eq!(hear(&app, cx, vec![ended("t2", None)]), []);
        set(&app, cx, |n| n.finished = true);
        let said = one("Turn finished", "Thread 2");
        assert_eq!(hear(&app, cx, vec![ended("t2", None)]), said);
        assert_eq!(hear(&app, cx, vec![ended("t3", None)]), [], "a sub-thread");
    }

    #[gpui_kit::test]
    fn a_turn_failed(cx: &mut TestAppContext) {
        let (app, cx) = app(cx);
        let said = one("Turn failed", "Thread 2\nno network");
        assert_eq!(hear(&app, cx, vec![ended("t2", Some("no network"))]), said);
        set(&app, cx, |n| n.failed = false);
        assert_eq!(hear(&app, cx, vec![ended("t2", Some("no network"))]), []);
    }

    /// Its parent's agent may be told by a report; else nobody would know.
    #[gpui_kit::test]
    fn a_sub_thread_failed_and_nobody_else_hears_of_it(cx: &mut TestAppContext) {
        let (app, cx) = app(cx);
        let failed = one("Turn failed", "p › Thread 2 › Thread 3\nno network");
        let hears =
            |cx: &mut VisualTestContext| hear(&app, cx, vec![ended("t3", Some("no network"))]);
        assert_eq!(hears(cx), failed);
        assert_eq!(
            hear(&app, cx, vec![ended("t3", None)]),
            [],
            "it is read later"
        );
        let stop = ended("t3", Some("interrupted"));
        assert_eq!(hear(&app, cx, vec![stop]), [], "somebody stopped it");
        let limited = hear(&app, cx, vec![limit("t3", None)]);
        assert_eq!(limited.len(), 1);
        hear(&app, cx, vec![over("t3")]);
        // The parent goes on by itself with what its sub-threads say.
        app.update(cx, |app, _| app.threads[1].auto_continue = true);
        assert_eq!(hears(cx), []);
        assert_eq!(hear(&app, cx, vec![limit("t3", None)]), []);
        hear(&app, cx, vec![over("t3")]);
        // A stop that ends by itself is reported to nobody before it does.
        let planned = hear(&app, cx, vec![limit("t3", Some(i64::MAX))]);
        assert_eq!(planned.len(), 1);
        hear(&app, cx, vec![over("t3")]);
        // A side chat reports to nobody.
        app.update(cx, |app, _| {
            app.threads[2].origin = Some(ThreadOrigin::Side)
        });
        assert_eq!(hears(cx).len(), 1);
        // The agent above started it, and is owed what came of it.
        app.update(cx, |app, _| {
            app.threads[1].auto_continue = false;
            app.threads[2].origin = Some(ThreadOrigin::Agent);
        });
        assert_eq!(hears(cx), []);
        // A project's only main thread always hears, and so does the orchestrator.
        app.update(cx, |app, _| {
            app.threads[2].origin = Some(ThreadOrigin::Spawn);
            let root = bunshn_protocol::ORCHESTRATOR_PROJECT;
            app.threads[1].project_id = bunshn_protocol::ProjectId(root.into());
        });
        assert_eq!(hears(cx), []);
    }

    #[gpui_kit::test]
    fn a_limit_stops_a_thread_or_it_goes_on(cx: &mut TestAppContext) {
        let (app, cx) = app(cx);
        // The failed turn is the same news.
        let stopped = |at| vec![ended("t2", Some("limit")), limit("t2", at)];
        let said = one("Limit reached", "Thread 2\n5-hour limit");
        assert_eq!(hear(&app, cx, stopped(None)), said);
        assert_eq!(hear(&app, cx, vec![over("t2")]), [], "the user went on");
        assert_eq!(hear(&app, cx, stopped(Some(1))).len(), 1);
        assert_eq!(hear(&app, cx, vec![limit("t2", Some(2))]), [], "a new plan");
        let said = one("Goes on again", "Thread 2");
        assert_eq!(hear(&app, cx, vec![over("t2")]), said);
        set(&app, cx, |n| n.limit = false);
        assert_eq!(hear(&app, cx, stopped(Some(1))), []);
        assert_eq!(hear(&app, cx, vec![over("t2")]), []);
    }

    #[gpui_kit::test]
    fn in_front_only_the_other_threads(cx: &mut TestAppContext) {
        let (app, cx) = app(cx);
        assert_eq!(hear(&app, cx, vec![asks("t1")]).len(), 1, "behind");
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        assert_eq!(hear(&app, cx, vec![asks("t1")]), []);
        assert_eq!(hear(&app, cx, vec![asks("t2")]).len(), 1);
        app.update(cx, |app, _| app.view = View::Overview);
        assert_eq!(hear(&app, cx, vec![asks("t1")]).len(), 1, "not in sight");
        set(&app, cx, |n| n.in_front = false);
        assert_eq!(hear(&app, cx, vec![asks("t2")]), []);
    }

    #[gpui_kit::test]
    fn a_click_opens_the_thread(cx: &mut TestAppContext) {
        let (app, cx) = app(cx);
        hear(&app, cx, vec![asks("t2")]);
        let tag = cx.shown_system_notifications()[0].tag.clone();
        cx.simulate_system_notification_response(SystemNotificationResponse {
            tag,
            action_id: None,
        });
        cx.run_until_parked();
        let open = app.read_with(cx, |app, _| app.selected.clone());
        assert_eq!(open, Some(ThreadId("t2".into())));

        // A request of a sub-thread shows in the thread above it.
        app.update(cx, |app, _| {
            app.selected = Some(ThreadId("t1".into()));
            app.threads[2].status = ThreadStatus::NeedsYou;
        });
        hear(&app, cx, vec![asks("t3")]);
        let tag = cx.shown_system_notifications().pop().unwrap().tag;
        assert_eq!(tag.as_ref(), "t3");
        cx.simulate_system_notification_response(SystemNotificationResponse {
            tag,
            action_id: None,
        });
        cx.run_until_parked();
        let open = app.read_with(cx, |app, _| app.selected.clone());
        assert_eq!(open, Some(ThreadId("t2".into())));
    }

    #[core::prelude::v1::test]
    fn the_text_is_no_markup() {
        assert_eq!(
            super::escaped("<b>a</b> & b"),
            "&lt;b&gt;a&lt;/b&gt; &amp; b"
        );
    }
}
