//! The suggested next prompt (`Request::SetPromptSuggestions`). The harness makes it, with one more
//! request after a reply, so it is off until the user turns it on for that harness on this machine.
//! Only Claude Code has one: Codex 0.180.0 names `thread/prediction/request` in its schema but
//! answers that it is not implemented yet.

use bunshn_client::words::hides;
use bunshn_protocol::{
    AccountLimits, EphemeralEvent, LimitState, ProtoError, Provider, Thread, ThreadId,
    ThreadOrigin, ThreadStatus,
};

use crate::store::{Store, bad, now_ms};

/// With so much of a plan used, in tenths of a percent, no more of it goes into suggestions.
const PAUSE_AT: u32 = 750;
const MAX_CHARS: usize = 200;

fn key(p: Provider) -> Option<&'static str> {
    (p == Provider::ClaudeCode).then_some("suggest_claude")
}

/// The first line with something in it, without what does not show: the text is a model's. Nothing
/// for a command, such as `/goal`: the user may send it without a second look.
fn one_line(text: &str) -> String {
    let clean = |l: &str| {
        let shown = l.replace('\t', " ");
        let shown: String = shown.chars().filter(|c| !hides(*c)).collect();
        let cut: String = shown.trim().chars().take(MAX_CHARS).collect();
        cut.trim_end().to_owned()
    };
    let mut lines = text.lines().map(clean);
    let line = lines.find(|l| !l.is_empty());
    line.filter(|l| !l.starts_with('/')).unwrap_or_default()
}

/// Whether a limit of the plan is nearly used up. One that has reset since is not.
fn nearly_full(l: &AccountLimits, now: i64) -> bool {
    let LimitState::Known(windows) = &l.state else {
        return false;
    };
    let counts = |at: Option<i64>| at.is_none_or(|at| at > now);
    let mut windows = windows.iter().filter(|w| counts(w.resets_at));
    windows.any(|w| w.full || w.used >= PAUSE_AT)
}

impl Store {
    pub fn suggests(&self, p: Provider) -> bool {
        key(p).is_some_and(|k| self.config(k).is_some())
    }

    pub fn set_suggests(&mut self, p: Provider, on: bool) -> Result<(), ProtoError> {
        let key = key(p).ok_or_else(|| bad("this harness suggests no prompts"))?;
        self.set_config(key, on.then_some("1"))
    }

    /// Whether the thread's harness is to suggest a prompt now. Never in a side chat, where no
    /// client shows it.
    pub fn wants_suggestion(&self, t: &Thread) -> bool {
        let limits = self.limits_read.iter().find(|l| l.provider == t.provider);
        t.origin != Some(ThreadOrigin::Side)
            && self.suggests(t.provider)
            && !limits.is_some_and(|l| nearly_full(l, now_ms()))
    }

    /// Keep the last reading of a plan.
    pub fn limits_were_read(&mut self, l: &AccountLimits) {
        self.limits_read.retain(|x| x.provider != l.provider);
        self.limits_read.push(l.clone());
        self.sides_limits(l.provider);
    }

    /// Tell the clients what the harness suggests after the thread's last reply.
    pub fn suggest(&mut self, thread: &ThreadId, text: &str) {
        let text = one_line(text);
        let known = self.threads().unwrap_or_default();
        let Some(t) = known.iter().find(|t| &t.id == thread) else {
            return;
        };
        if text.is_empty() || !self.wants_suggestion(t) || self.asks(thread) {
            return;
        }
        self.offered(&text);
        let thread_id = thread.clone();
        if t.status == ThreadStatus::Idle {
            self.ephemeral(EphemeralEvent::PromptSuggested { thread_id, text });
        } else {
            // The turn is over, but its last snapshot is still being taken: `finish_turn` tells.
            self.suggested_early.insert(thread_id, text);
        }
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::LimitWindow;

    use super::*;

    #[test]
    fn a_suggestion_is_one_clean_line() {
        assert_eq!(one_line(" \n\tAdd a\ttest \nand more"), "Add a test");
        assert_eq!(one_line("run\u{1b}[31m it\u{202e}\u{200b}"), "run[31m it");
        assert_eq!(one_line(&"é".repeat(300)).chars().count(), MAX_CHARS);
        assert_eq!(one_line("\u{200b}\n \r\n"), "");
    }

    #[test]
    fn a_command_is_never_suggested() {
        for text in ["/goal all tests pass", " \u{200b}/clear\nand test", "/"] {
            assert_eq!(one_line(text), "");
        }
        assert_eq!(one_line("Look at src/lib.rs"), "Look at src/lib.rs");
    }

    #[test]
    fn suggestions_pause_near_a_limit() {
        let window = |used, full, resets_at| LimitWindow {
            short: "5h".into(),
            long: "5-hour".into(),
            used,
            full,
            resets_at,
            minutes: None,
            models: vec![],
            full_at: None,
        };
        let near = |state| {
            let provider = Provider::ClaudeCode;
            let l = AccountLimits {
                account: None,
                provider,
                plan: None,
                state,
                read_at: 0,
                now: 0,
            };
            nearly_full(&l, 100)
        };
        assert!(near(LimitState::Known(vec![
            window(10, false, None),
            window(750, false, Some(200)),
        ])));
        assert!(near(LimitState::Known(vec![window(0, true, None)])));
        assert!(!near(LimitState::Known(vec![window(749, false, None)])));
        // It has reset since it was read.
        assert!(!near(LimitState::Known(vec![window(900, false, Some(50))])));
        // Not known: the user turned it on.
        assert!(!near(LimitState::Unknown(String::new())));
        assert!(!near(LimitState::None));
    }
}
