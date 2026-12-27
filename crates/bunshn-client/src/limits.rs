//! What to show of a plan's limits (`Request::PlanLimits`) for one thread: which of them count
//! for its model, which is the fullest, and when a reading is too old to show.

use bunshn_protocol::{AccountLimits, LimitState, LimitWindow, Provider};

/// A reading is worth asking for again after this, when somebody looks.
pub const REFRESH: i64 = 5 * 60_000;
/// A number older than this is not shown.
pub const OLD: i64 = 10 * 60_000;

/// An account's limits as they arrived, with what the server's clock is ahead of this one's.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub limits: AccountLimits,
    ahead: i64,
}

/// The model of a thread: its id for the harness and its name, as far as they are known.
#[derive(Debug, Clone, Copy, Default)]
pub struct Model<'a> {
    pub id: Option<&'a str>,
    pub name: Option<&'a str>,
}

/// What the ring says.
#[derive(Debug, Clone, PartialEq)]
pub enum Ring<'a> {
    /// And why.
    Unknown(String),
    /// Nothing to use up: an API key, or a provider of the user's own.
    NoLimit,
    /// The fullest of those that count.
    Limit(&'a LimitWindow),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Calm,
    /// From 75%.
    High,
    /// From 90%.
    Critical,
}

pub fn level(w: &LimitWindow) -> Level {
    match w.used {
        _ if w.full => Level::Critical,
        900.. => Level::Critical,
        750.. => Level::High,
        _ => Level::Calm,
    }
}

/// "82%". Never "100%" for one that has room left.
pub fn percent(w: &LimitWindow) -> String {
    let p = w.used / 10;
    format!("{}%", if w.full { p } else { p.min(99) })
}

/// "5h", from 75% "5h 82%", then "5h full".
pub fn label(w: &LimitWindow) -> String {
    match level(w) {
        _ if w.full => format!("{} full", w.short),
        Level::Calm => w.short.clone(),
        _ => format!("{} {}", w.short, percent(w)),
    }
}

/// Whether a limit counts for `model`.
pub fn counts(w: &LimitWindow, model: Model) -> bool {
    let plain = |s: &str| -> String {
        let s = s.chars().filter(|c| c.is_alphanumeric());
        s.flat_map(char::to_lowercase).collect()
    };
    w.models.is_empty()
        || w.models.iter().any(|m| {
            if m.contains('/') {
                let all_of = m.ends_with('/');
                return model
                    .id
                    .is_some_and(|id| id == m || all_of && id.starts_with(m.as_str()));
            }
            let m = plain(m);
            let named = [model.id, model.name].into_iter().flatten();
            !m.is_empty() && named.map(plain).any(|n| n.contains(&m))
        })
}

impl Reading {
    /// `now` is this machine's clock, in Unix ms, as everywhere here.
    pub fn new(limits: AccountLimits, now: i64) -> Self {
        let ahead = limits.now - now;
        Self { limits, ahead }
    }

    /// How long ago the harness was asked; `None` when it never was.
    pub fn age(&self, now: i64) -> Option<i64> {
        (self.limits.read_at > 0).then(|| (now + self.ahead - self.limits.read_at).max(0))
    }

    /// `at`, a time of the server's clock, on this machine's.
    pub fn local(&self, at: i64) -> i64 {
        at - self.ahead
    }

    /// Whether a limit was reset since: its number says nothing any more.
    pub fn passed(&self, w: &LimitWindow, now: i64) -> bool {
        w.resets_at.is_some_and(|at| at <= now + self.ahead)
    }

    /// How much of the window is over, from 0 to 1.
    pub fn elapsed(&self, w: &LimitWindow, now: i64) -> Option<f32> {
        let left = w.resets_at? - (now + self.ahead);
        let length = i64::from(w.minutes?) * 60_000;
        Some((1. - left as f32 / length as f32).clamp(0., 1.))
    }

    /// Whether one of the limits was reset since it was read.
    pub fn reset_since(&self, now: i64) -> bool {
        match &self.limits.state {
            LimitState::Known(w) => w.iter().any(|w| {
                // One that was over when it was read is no news.
                self.passed(w, now) && w.resets_at.is_some_and(|at| at > self.limits.read_at)
            }),
            _ => false,
        }
    }

    /// Whether to ask again now that somebody looks.
    pub fn stale(&self, now: i64) -> bool {
        self.reset_since(now) || self.age(now).is_none_or(|a| a >= REFRESH)
    }

    /// The limits to list, when they are recent enough to show.
    pub fn windows(&self, now: i64) -> &[LimitWindow] {
        match &self.limits.state {
            LimitState::Known(w) if self.age(now).is_some_and(|a| a < OLD) => w,
            _ => &[],
        }
    }

    /// Until when no model of this harness has room, for the model picker. `Some(None)`: full,
    /// and it does not say until when.
    pub fn full_until(&self, now: i64) -> Option<Option<i64>> {
        self.windows(now)
            .iter()
            .filter(|w| w.full && w.models.is_empty() && !self.passed(w, now))
            .map(|w| w.resets_at.map(|at| self.local(at)))
            .max()
    }
}

/// What the ring says for a thread of `provider` with `model`. `online`: its machine is
/// connected.
pub fn ring<'a>(
    reading: Option<&'a Reading>,
    provider: Provider,
    model: Model,
    online: bool,
    now: i64,
) -> Ring<'a> {
    let unknown = |why: &str| Ring::Unknown(why.to_owned());
    // OpenCode's plan is for the models of its own two providers.
    let own = |id: &str| id.starts_with("opencode/") || id.starts_with("opencode-go/");
    let foreign = provider == Provider::OpenCode && model.id.is_some_and(|id| !own(id));
    let listed = |w: &LimitWindow| counts(w, model);
    let known = reading.map(|r| (r, r.windows(now)));
    if foreign && !known.is_some_and(|(_, w)| w.iter().any(listed)) {
        return Ring::NoLimit;
    }
    if !online {
        return unknown("This machine is offline.");
    }
    let Some((r, windows)) = known else {
        return unknown("Not read yet.");
    };
    match &r.limits.state {
        LimitState::None => return Ring::NoLimit,
        LimitState::Unknown(why) if why.is_empty() => return unknown("Not read yet."),
        LimitState::Unknown(why) => return unknown(why),
        LimitState::Known(_) if windows.is_empty() && r.age(now).is_none_or(|a| a >= OLD) => {
            return unknown("The last reading is too old.");
        }
        LimitState::Known(_) => {}
    }
    if provider == Provider::OpenCode && model.id.is_none() {
        return unknown("The model is not known.");
    }
    if provider == Provider::Antigravity
        && model.id.is_none()
        && model.name.is_none()
        && windows.iter().all(|w| !w.models.is_empty())
    {
        return unknown("The model is not known.");
    }
    let mut counting = windows.iter().filter(|w| listed(w)).peekable();
    if counting.peek().is_none() {
        return match model.id {
            Some(id) if id.starts_with("opencode/") => Ring::NoLimit,
            _ => unknown("The harness named no limit for this model."),
        };
    }
    counting
        .filter(|w| !r.passed(w, now))
        .max_by_key(|w| (w.full, w.used, w.resets_at))
        .map_or_else(
            || unknown("It was reset since the last reading."),
            Ring::Limit,
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i64 = 60_000;
    const NOW: i64 = 1_000 * MIN;

    fn window(short: &str, used: u32, resets_in: i64) -> LimitWindow {
        LimitWindow {
            short: short.into(),
            long: short.into(),
            used,
            full: used >= 1000,
            resets_at: Some(NOW + resets_in * MIN),
            minutes: Some(300),
            models: Vec::new(),
            full_at: None,
        }
    }

    fn only(mut w: LimitWindow, models: &[&str]) -> LimitWindow {
        w.models = models.iter().map(|m| (*m).to_owned()).collect();
        w
    }

    fn read(state: LimitState) -> Reading {
        let limits = AccountLimits {
            provider: Provider::ClaudeCode,
            plan: None,
            state,
            read_at: NOW,
            now: NOW,
            account: None,
        };
        Reading::new(limits, NOW)
    }

    fn model(id: &str) -> Model<'_> {
        Model {
            id: Some(id),
            name: None,
        }
    }

    /// The label for a Claude thread `min` minutes after the reading, or why there is none.
    fn says(r: &Reading, id: &str, min: i64) -> String {
        match ring(
            Some(r),
            Provider::ClaudeCode,
            model(id),
            true,
            NOW + min * MIN,
        ) {
            Ring::Limit(w) => label(w),
            Ring::NoLimit => "no limit".into(),
            Ring::Unknown(why) => format!("? {why}"),
        }
    }

    #[test]
    fn the_fullest_that_counts_wins() {
        let fable = only(window("7d Fable", 800, 5000), &["Fable"]);
        let r = read(LimitState::Known(vec![
            window("5h", 300, 100),
            window("7d", 500, 5000),
            fable,
        ]));
        assert_eq!(says(&r, "claude-opus-5-6", 0), "7d");
        assert_eq!(says(&r, "claude-fable-5-2", 0), "7d Fable 80%");
        // By its name, when the id does not tell.
        let named = Model {
            id: Some("m1"),
            name: Some("Fable 5.2"),
        };
        let got = ring(Some(&r), Provider::ClaudeCode, named, true, NOW);
        assert!(matches!(got, Ring::Limit(w) if w.short == "7d Fable"));
        // Of two as full, the one that is reset later.
        let r = read(LimitState::Known(vec![
            window("7d", 500, 5000),
            window("5h", 500, 100),
        ]));
        assert_eq!(says(&r, "x", 0), "7d");
    }

    #[test]
    fn labels_and_levels() {
        for (used, text, l) in [
            (749, "5h", Level::Calm),
            (750, "5h 75%", Level::High),
            (899, "5h 89%", Level::High),
            (900, "5h 90%", Level::Critical),
            (999, "5h 99%", Level::Critical),
            (1000, "5h full", Level::Critical),
        ] {
            let w = window("5h", used, 1);
            assert_eq!((label(&w).as_str(), level(&w)), (text, l));
        }
        // The harness says it is full, whatever the number.
        let mut w = window("1d", 420, 1);
        w.full = true;
        assert_eq!(
            (label(&w).as_str(), level(&w)),
            ("1d full", Level::Critical)
        );
    }

    #[test]
    fn an_old_number_is_never_shown() {
        let r = read(LimitState::Known(vec![
            window("5h", 900, 3),
            window("7d", 200, 5000),
        ]));
        assert_eq!(says(&r, "x", 2), "5h 90%");
        // Reset since: the other one is still known.
        assert_eq!(says(&r, "x", 3), "7d");
        assert!(r.stale(NOW + 3 * MIN));
        assert_eq!(says(&r, "x", 9), "7d");
        assert!(says(&r, "x", 10).contains("too old"));
        assert!(r.windows(NOW + 10 * MIN).is_empty());
        let r = read(LimitState::Known(vec![window("5h", 900, 3)]));
        assert!(says(&r, "x", 4).contains("reset"));

        let failed = read(LimitState::Unknown("Codex is not signed in.".into()));
        assert_eq!(says(&failed, "x", 0), "? Codex is not signed in.");
        let ask = |r, online| ring(r, Provider::Codex, model("x"), online, NOW);
        assert!(matches!(ask(None, true), Ring::Unknown(_)));
        let r = read(LimitState::Known(vec![window("5h", 10, 100)]));
        assert!(matches!(ask(Some(&r), false), Ring::Unknown(why) if why.contains("offline")));
        // That there is no limit is known, and looks different.
        assert_eq!(says(&read(LimitState::None), "x", 60), "no limit");
    }

    #[test]
    fn another_clock_makes_nothing_older() {
        let mut limits = read(LimitState::Known(vec![window("5h", 100, 60)])).limits;
        // The server is an hour ahead, and read this two minutes ago.
        limits.read_at = NOW + 58 * MIN;
        limits.now = NOW + 60 * MIN;
        limits.state = LimitState::Known(vec![window("5h", 100, 120)]);
        let r = Reading::new(limits, NOW);
        assert_eq!(r.age(NOW), Some(2 * MIN));
        assert_eq!(says(&r, "x", 1), "5h");
        assert_eq!(r.local(NOW + 120 * MIN), NOW + 60 * MIN);
        assert!(!r.stale(NOW + 2 * MIN));
        assert!(r.stale(NOW + 3 * MIN));
    }

    #[test]
    fn opencode_limits_only_its_own_models() {
        let r = read(LimitState::Known(vec![
            only(window("5h", 300, 60), &["opencode-go/"]),
            only(window("budget", 900, 60), &["opencode/glm-5"]),
        ]));
        let ask = |r, id| match ring(Some(r), Provider::OpenCode, model(id), true, NOW) {
            Ring::Limit(w) => w.short.clone(),
            Ring::NoLimit => "none".into(),
            Ring::Unknown(_) => "?".into(),
        };
        assert_eq!(ask(&r, "opencode-go/kimi"), "5h");
        assert_eq!(ask(&r, "opencode/glm-5"), "budget");
        assert_eq!(ask(&r, "opencode/glm-5-air"), "none");
        assert_eq!(ask(&r, "anthropic/claude"), "none");
        let out = read(LimitState::Unknown("not signed in".into()));
        assert_eq!(ask(&out, "opencode/glm-5"), "?");
        assert_eq!(ask(&out, "anthropic/claude"), "none");
        let any = ring(Some(&r), Provider::OpenCode, Model::default(), true, NOW);
        assert!(matches!(any, Ring::Unknown(_)));
    }

    #[test]
    fn antigravity_scopes_quota_groups_by_model() {
        let r = read(LimitState::Known(vec![
            only(
                window("5h Gemini", 64, 60),
                &["Gemini", "Gemini Neon", "Orchestrator (Neon)"],
            ),
            only(
                window("5h Claude and GPT", 950, 60),
                &["Claude", "GPT", "Claude Opus 5.5"],
            ),
        ]));
        let ask = |m| match ring(Some(&r), Provider::Antigravity, m, true, NOW) {
            Ring::Limit(w) => w.short.clone(),
            Ring::NoLimit => "none".into(),
            Ring::Unknown(why) => why,
        };
        assert_eq!(ask(model("gemini-4-neon")), "5h Gemini");
        assert_eq!(ask(model("claude-opus-5-5")), "5h Claude and GPT");
        assert!(ask(Model::default()).contains("not known"));
    }

    #[test]
    fn when_a_harness_has_no_room() {
        let r = read(LimitState::Known(vec![
            window("5h", 1000, 60),
            only(window("7d Fable", 1000, 500), &["Fable"]),
        ]));
        assert_eq!(r.full_until(NOW), Some(Some(NOW + 60 * MIN)));
        assert_eq!(r.full_until(NOW + 60 * MIN), None);
        assert_eq!(r.elapsed(&window("5h", 0, 150), NOW), Some(0.5));
    }
}
