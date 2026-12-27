//! When to ask GitHub again after it refused because of its limit on requests: one rule for the
//! desktop, the server and the phone app (docs/RELEASING.md "Updates").

use std::time::Duration;

/// Never sooner than this, whatever the answer says.
const LEAST: Duration = Duration::from_secs(60);
/// Those behind one address do not all come back at once.
const SPREAD: Duration = Duration::from_secs(5 * 60);

/// An answer without what was asked for: its status, and its headers as they came.
#[derive(Debug, Clone, Copy, Default)]
pub struct Refusal<'a> {
    pub status: u16,
    pub retry_after: Option<&'a str>,
    /// `x-ratelimit-remaining`
    pub remaining: Option<&'a str>,
    /// `x-ratelimit-reset`
    pub reset: Option<&'a str>,
}

impl Refusal<'_> {
    /// When to ask again, if the headers prove that it was the limit and name a time before the
    /// next look, which is `every` from `now`. Both times are Unix seconds. `before` is how many
    /// looks in a row were refused like this before: each doubles the least wait. `random` is any
    /// number.
    pub fn again(&self, now: u64, every: Duration, before: u32, random: u16) -> Option<u64> {
        if !matches!(self.status, 403 | 429) {
            return None;
        }
        let wait = match self.retry_after {
            Some(secs) => secs.parse().ok()?,
            None if self.remaining == Some("0") => {
                self.reset?.parse::<u64>().ok()?.checked_sub(now)?
            }
            None => return None,
        };
        let every = every.as_secs();
        if wait == 0 || wait > every {
            return None;
        }
        let doubled = 1u64.checked_shl(before).unwrap_or(u64::MAX);
        let least = LEAST.as_secs().saturating_mul(doubled).min(every);
        let wait = wait.max(least) + u64::from(random) % SPREAD.as_secs();
        now.checked_add(wait.min(every))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;
    const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

    /// Seconds to wait.
    fn wait(r: Refusal<'_>, random: u16) -> Option<u64> {
        r.again(NOW, EVERY, 0, random).map(|at| at - NOW)
    }

    fn used_up(status: u16, reset: &str) -> Refusal<'_> {
        Refusal {
            status,
            remaining: Some("0"),
            reset: Some(reset),
            ..Default::default()
        }
    }

    fn after(retry_after: &str) -> Refusal<'_> {
        Refusal {
            status: 403,
            retry_after: Some(retry_after),
            ..Default::default()
        }
    }

    #[test]
    fn a_proven_limit_is_waited_for() {
        let reset = (NOW + 1800).to_string();
        for status in [403, 429] {
            assert_eq!(wait(used_up(status, &reset), 0), Some(1800));
        }
        assert_eq!(wait(after("120"), 0), Some(120));
        // Not all at once, and still soon.
        let waits: Vec<_> = (0..=u16::MAX)
            .filter_map(|n| wait(used_up(403, &reset), n))
            .collect();
        assert_eq!(waits.iter().min(), Some(&1800));
        assert_eq!(waits.iter().max(), Some(&2099));
        // GitHub's own order: `retry-after` first.
        let both = Refusal {
            retry_after: Some("600"),
            ..used_up(403, &reset)
        };
        assert_eq!(wait(both, 0), Some(600));
    }

    #[test]
    fn never_at_once_and_never_after_the_next_look() {
        assert_eq!(wait(after("1"), 0), Some(60));
        assert_eq!(wait(used_up(403, &(NOW + 1).to_string()), 0), Some(60));
        let every = EVERY.as_secs();
        assert_eq!(wait(after(&every.to_string()), 299), Some(every));
    }

    #[test]
    fn each_refusal_in_a_row_doubles_the_least_wait() {
        let nth = |r: Refusal<'_>, before| r.again(NOW, EVERY, before, 0).map(|at| at - NOW);
        let waits: Vec<_> = (0..5).filter_map(|n| nth(after("1"), n)).collect();
        assert_eq!(waits, [60, 120, 240, 480, 960]);
        for many in [9, 63, 64, u32::MAX] {
            assert_eq!(nth(after("1"), many), Some(EVERY.as_secs()));
        }
        // Only the least: a longer wait that GitHub names is still right.
        assert_eq!(nth(after("1800"), 3), Some(1800));
    }

    #[test]
    fn a_time_that_cannot_be_right_is_no_time() {
        let every = EVERY.as_secs();
        let (past, far) = ((NOW - 1).to_string(), (NOW + every + 1).to_string());
        let max = u64::MAX.to_string();
        for bad in [
            &past,
            &NOW.to_string(),
            &far,
            &max,
            "99999999999999999999999",
            "0",
            "-1",
            "",
            "soon",
            "1.8e9",
        ] {
            assert_eq!(wait(used_up(403, bad), 7), None, "reset {bad}");
        }
        for bad in [
            "0",
            "-5",
            "",
            "Sun, 27 Dec 2026 23:59:59 GMT",
            &max,
            &(every + 1).to_string(),
        ] {
            assert_eq!(wait(after(bad), 7), None, "retry-after {bad}");
        }
        // Neither does a clock at the end of time overflow.
        assert_eq!(after("60").again(u64::MAX, EVERY, 0, 7), None);
    }

    #[test]
    fn any_other_refusal_is_no_limit() {
        let reset = (NOW + 1800).to_string();
        let good = used_up(403, &reset);
        assert!(wait(good, 0).is_some());
        for other in [
            Refusal {
                remaining: Some("12"),
                ..good
            },
            Refusal {
                remaining: None,
                ..good
            },
            Refusal {
                reset: None,
                ..good
            },
            Refusal {
                status: 200,
                ..good
            },
            Refusal {
                status: 404,
                ..good
            },
            Refusal {
                status: 503,
                ..after("120")
            },
            Refusal {
                status: 403,
                ..Default::default()
            },
        ] {
            assert_eq!(wait(other, 0), None, "{other:?}");
        }
    }
}
