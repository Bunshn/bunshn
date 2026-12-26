//! OS notifications while the window is hidden or in the background: an approval needs you, or
//! a turn on a thread you started ended. Bursts coalesce into one balloon per `GAP`.

use std::time::{Duration, Instant};

use bunshn_protocol::{ApprovalId, Event, ThreadId};
use gpui_kit::{Context, Window};

use crate::BunshnApp;
use crate::settings::Notifications;

/// At most one balloon per this long; what arrives meanwhile is named in the next one.
pub const GAP: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    NeedsYou,
    Finished,
    Failed,
}

#[derive(Debug, Clone)]
pub struct Note {
    pub thread_id: ThreadId,
    /// The thread's title, of a request with the threads above it.
    pub title: String,
    pub kind: Kind,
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
}

impl Coalescer {
    /// Queue a note. When no flush is due yet, returns how long to wait before calling `flush`.
    pub fn push(&mut self, now: Instant, note: Note) -> Option<Duration> {
        self.pending.push(note);
        (self.pending.len() == 1).then(|| {
            self.last
                .map_or(Duration::ZERO, |l| (l + GAP).saturating_duration_since(now))
        })
    }

    /// The balloon for everything queued, if anything is.
    pub fn flush(&mut self, now: Instant) -> Option<Balloon> {
        let notes = std::mem::take(&mut self.pending);
        let last = notes.last()?;
        self.last = Some(now);
        let n = notes.len();
        let all = |k: &dyn Fn(Kind) -> bool| notes.iter().all(|n| k(n.kind));
        let title = match (n, last.kind) {
            (1, Kind::NeedsYou) => "Needs you".to_owned(),
            (1, Kind::Finished) => "Turn finished".to_owned(),
            (1, Kind::Failed) => "Turn failed".to_owned(),
            _ if all(&|k| k == Kind::NeedsYou) => format!("{n} agents need you"),
            _ if all(&|k| k != Kind::NeedsYou) => format!("{n} turns ended"),
            _ => format!("{n} updates"),
        };
        let mut titles: Vec<&str> = Vec::new();
        for n in &notes {
            if !titles.contains(&n.title.as_str()) {
                titles.push(&n.title);
            }
        }
        Some(Balloon {
            title,
            text: titles.join(", "),
            thread_id: last.thread_id.clone(),
            ask: last.ask.clone(),
        })
    }
}

impl BunshnApp {
    /// Queue a notification for `ev` when the window is not in front and the setting asks.
    pub(crate) fn notify_event(&mut self, ev: &Event, window: &Window, cx: &mut Context<Self>) {
        let mode = self.settings.notifications;
        if mode == Notifications::Off || window.is_window_active() {
            return;
        }
        let (thread_id, kind, ask) = match ev {
            Event::ApprovalRequested {
                thread_id,
                approval_id,
                ..
            } => (thread_id, Kind::NeedsYou, Some(approval_id.clone())),
            Event::TurnCompleted { thread_id, ok, .. } if mode == Notifications::All => (
                thread_id,
                if *ok { Kind::Finished } else { Kind::Failed },
                None,
            ),
            _ => return,
        };
        let Some(t) = self.threads.iter().find(|t| &t.id == thread_id) else {
            return;
        };
        // Child threads report to their parent; only the threads you started announce turns.
        if kind != Kind::NeedsYou && t.parent_id.is_some() {
            return;
        }
        let note = Note {
            thread_id: thread_id.clone(),
            title: match kind {
                Kind::NeedsYou => way(&self.way_to(thread_id, None)),
                _ => t.title.clone(),
            },
            kind,
            ask,
        };
        let Some(wait) = self.notes.push(Instant::now(), note) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |app, _| {
                if let Some(b) = app.notes.flush(Instant::now()) {
                    show(&b);
                }
            })
            .ok();
        })
        .detach();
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
    names[names.len().saturating_sub(4)..].join(" \u{203a} ")
}

fn show(b: &Balloon) {
    #[cfg(windows)]
    crate::tray::balloon(&b.title, &b.text, b.thread_id.clone(), b.ask.clone());
    // shortcut: no OS notifications off Windows yet; add them when those builds ship.
    #[cfg(not(windows))]
    let _ = b;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: &str, kind: Kind) -> Note {
        Note {
            thread_id: ThreadId(id.into()),
            title: format!("T{id}"),
            kind,
            ask: (kind == Kind::NeedsYou).then(|| ApprovalId(format!("a{id}"))),
        }
    }

    #[test]
    fn first_shows_at_once_then_bursts_wait_and_coalesce() {
        let mut c = Coalescer::default();
        let t0 = Instant::now();
        assert_eq!(c.push(t0, note("1", Kind::NeedsYou)), Some(Duration::ZERO));
        let b = c.flush(t0).unwrap();
        assert_eq!((b.title.as_str(), b.text.as_str()), ("Needs you", "T1"));

        // Two more within the gap: one flush scheduled for the rest of the gap.
        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(
            c.push(t1, note("2", Kind::NeedsYou)),
            Some(Duration::from_secs(4))
        );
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
        assert_eq!(c.push(t2, note("4", Kind::Failed)), Some(Duration::ZERO));
        assert_eq!(c.flush(t2).unwrap().title, "Turn failed");
    }

    #[test]
    fn mixed_and_turn_titles() {
        let mut c = Coalescer::default();
        let t = Instant::now();
        c.push(t, note("1", Kind::Finished));
        c.push(t, note("2", Kind::Failed));
        assert_eq!(c.flush(t).unwrap().title, "2 turns ended");
        c.push(t, note("1", Kind::Finished));
        c.push(t, note("2", Kind::NeedsYou));
        assert_eq!(c.flush(t).unwrap().title, "2 updates");
    }
}
