//! A thread's goal in words: the same on the server, which writes them in the chat, and in every
//! app.

use bunshn_protocol::{Goal, GoalRound, GoalStatus, Provider};

use crate::words::tokens;

/// Whether the harness says what its work costs; where not, tokens count.
pub fn priced(p: Provider) -> bool {
    p != Provider::Codex
}

/// `$10`, `$4.80`.
pub fn money(cents: u32) -> String {
    match cents % 100 {
        0 => format!("${}", cents / 100),
        rest => format!("${}.{rest:02}", cents / 100),
    }
}

/// Whether money counts for this goal. Tokens do where the harness does not say what its work
/// costs, or says that it costs nothing, and once they are at their own cap.
pub fn by_money(g: &Goal, p: Provider) -> bool {
    priced(p) && (g.cents > 0 || g.tokens == 0) && g.tokens < g.cap.tokens
}

/// `$10`, `10M tokens`.
pub fn stops_at(g: &Goal, p: Provider) -> String {
    match by_money(g, p) {
        true => money(g.cap.cents),
        false => format!("{} tokens", tokens(g.cap.tokens)),
    }
}

/// `$3.42`, `1.2M tokens`; `None` as long as nothing is known.
pub fn spent(g: &Goal, p: Provider) -> Option<String> {
    match by_money(g, p) {
        true => (g.cents > 0).then(|| money(g.cents)),
        false => (g.tokens > 0).then(|| format!("{} tokens", tokens(g.tokens))),
    }
}

/// How long the round has worked, in ms.
pub fn round_ms(r: &GoalRound, now: i64) -> i64 {
    (r.ended_at.unwrap_or(now) - r.started_at).max(0)
}

/// How long the goal has worked, in ms.
pub fn worked_ms(g: &Goal, now: i64) -> i64 {
    g.rounds.iter().map(|r| round_ms(r, now)).sum()
}

/// `42s`, `6m 02s`, `1h 05m`.
pub fn time(ms: i64) -> String {
    match ms / 1000 {
        s @ 0..=59 => format!("{s}s"),
        s @ 60..=3599 => format!("{}m {:02}s", s / 60, s % 60),
        s => format!("{}h {:02}m", s / 3600, s % 3600 / 60),
    }
}

/// `under 1m`, `18m`, `1h 05m`.
pub fn minutes(ms: i64) -> String {
    match ms / 60_000 {
        0 => "under 1m".to_owned(),
        m @ 1..=59 => format!("{m}m"),
        m => format!("{}h {:02}m", m / 60, m % 60),
    }
}

/// `6 rounds`.
pub fn rounds(n: usize) -> String {
    format!("{n} round{}", if n == 1 { "" } else { "s" })
}

/// What the user types for `money`: `$7.50`, `20`. In cents.
pub fn parse_money(text: &str) -> Option<u32> {
    let dollars: f64 = text.trim().trim_start_matches('$').trim().parse().ok()?;
    let cents = (dollars * 100.0).round();
    (1.0..=f64::from(u32::MAX))
        .contains(&cents)
        .then_some(cents as u32)
}

/// What the user types for tokens: `20M`, `1.5m`, `500k`, `800000`.
pub fn parse_tokens(text: &str) -> Option<u64> {
    let text = text.trim().trim_end_matches("tokens").trim_end();
    let (number, times) = match text.char_indices().last()? {
        (at, 'k' | 'K') => (&text[..at], 1e3),
        (at, 'm' | 'M') => (&text[..at], 1e6),
        _ => (text, 1.0),
    };
    let n: f64 = number.trim().parse().ok()?;
    let n = (n * times).round();
    (1.0..=1e15).contains(&n).then_some(n as u64)
}

/// How a goal that no longer works came out, in a few words; `None` while it can go on by itself
/// or the user knows.
pub fn outcome(g: &Goal, p: Provider, now: i64) -> Option<String> {
    let after = format!(
        "after {} and {}",
        rounds(g.rounds.len()),
        minutes(worked_ms(g, now))
    );
    Some(match g.status {
        GoalStatus::Met => match spent(g, p) {
            Some(s) => format!("Met {after}, {s}"),
            None => format!("Met {after}"),
        },
        GoalStatus::Unmet => format!("It cannot be met, {after}"),
        GoalStatus::Ended => format!("It is over, {after}"),
        GoalStatus::Capped if at_money(g, p) => format!("At {}, {after}", stops_at(g, p)),
        GoalStatus::Capped => format!("Paused {after}"),
        GoalStatus::Stuck => format!("Stuck {after}"),
        GoalStatus::Failed => format!("Failed {after}"),
        GoalStatus::Working | GoalStatus::Paused | GoalStatus::Limited => return None,
    })
}

/// It used up its money or tokens, not only its rounds.
pub fn at_money(g: &Goal, p: Provider) -> bool {
    match by_money(g, p) {
        true => g.cents >= g.cap.cents,
        false => g.tokens >= g.cap.tokens,
    }
}

/// What `/goal` and the rest of a message asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Word<'a> {
    Show,
    Pause,
    Resume,
    Clear,
    Set(&'a str),
}

/// `text` as a `/goal` command.
pub fn command(text: &str) -> Option<Word<'_>> {
    let text = text.trim();
    let (head, rest) = text.split_at_checked(5)?;
    if !head.eq_ignore_ascii_case("/goal")
        || !(rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        return None;
    }
    Some(match rest.trim() {
        "" => Word::Show,
        "pause" => Word::Pause,
        "resume" => Word::Resume,
        "clear" => Word::Clear,
        text => Word::Set(text),
    })
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::GoalCap;

    use super::*;

    #[test]
    fn amounts_and_times() {
        assert_eq!([1000, 480, 5].map(money), ["$10", "$4.80", "$0.05"]);
        assert_eq!(
            [42, 362, 3900].map(|s| time(s * 1000)),
            ["42s", "6m 02s", "1h 05m"]
        );
        assert_eq!(
            [59, 1080, 3900].map(|s| minutes(s * 1000)),
            ["under 1m", "18m", "1h 05m"]
        );
        let mut g = Goal {
            thread_id: bunshn_protocol::ThreadId("t".into()),
            text: String::new(),
            status: GoalStatus::Capped,
            cap: GoalCap::default(),
            rounds: Vec::new(),
            cents: 0,
            tokens: 0,
        };
        let (claude, codex) = (Provider::ClaudeCode, Provider::Codex);
        assert_eq!(stops_at(&g, claude), "$10");
        assert_eq!(stops_at(&g, codex), "10M tokens");
        // Claude's work costs nothing here: its tokens count.
        g.tokens = g.cap.tokens;
        assert_eq!(stops_at(&g, claude), "10M tokens");
        assert!(at_money(&g, claude));
        (g.cents, g.tokens) = (342, 1_000);
        assert_eq!(spent(&g, claude).unwrap(), "$3.42");
    }

    #[test]
    fn typed_amounts() {
        for (text, cents) in [
            ("$20", Some(2000)),
            (" 7.50 ", Some(750)),
            ("0", None),
            ("-3", None),
            ("1e99", None),
            ("NaN", None),
            ("", None),
            ("ten", None),
        ] {
            assert_eq!(parse_money(text), cents, "{text}");
        }
        for (text, n) in [
            ("20M", Some(20_000_000)),
            ("1.5m tokens", Some(1_500_000)),
            ("500 k", Some(500_000)),
            ("800000", Some(800_000)),
            ("M", None),
            ("0k", None),
            ("é", None),
        ] {
            assert_eq!(parse_tokens(text), n, "{text}");
        }
    }

    #[test]
    fn only_goal_is_goal() {
        assert_eq!(command("/goal"), Some(Word::Show));
        assert_eq!(command(" \n/GOAL\tpause "), Some(Word::Pause));
        assert_eq!(
            command("/goal clear the table"),
            Some(Word::Set("clear the table"))
        );
        for other in ["/goals x", "goal x", "", "/goa", "x /goal y", "/géal"] {
            assert_eq!(command(other), None, "{other}");
        }
    }
}
