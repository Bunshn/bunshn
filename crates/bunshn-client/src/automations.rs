//! Automations in words.

use bunshn_protocol::{ThreadId, Trigger};

/// Monday first, as the bits of `Trigger::Daily`.
pub const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// When an automation runs: "Weekdays at 09:00". `title_of` names a thread.
pub fn trigger_text(t: &Trigger, title_of: impl Fn(&ThreadId) -> String) -> String {
    match t {
        Trigger::Every { minutes } if minutes % 60 == 0 => match minutes / 60 {
            1 => "Every hour".into(),
            h => format!("Every {h} hours"),
        },
        Trigger::Every { minutes } => format!("Every {minutes} min"),
        Trigger::Daily { minute, days } => {
            let on = match *days {
                0 | 0x7f => "Daily".to_owned(),
                0x1f => "Weekdays".to_owned(),
                days => (0..7)
                    .filter(|d| days & (1 << d) != 0)
                    .map(|d| DAYS[d])
                    .collect::<Vec<_>>()
                    .join(", "),
            };
            format!("{on} at {:02}:{:02}", minute / 60, minute % 60)
        }
        Trigger::TurnEnded {
            source,
            children,
            ok,
        } => format!(
            "When {}{} {}",
            title_of(source),
            if *children { " or a sub-thread" } else { "" },
            match ok {
                Some(true) => "finishes a turn",
                Some(false) => "fails a turn",
                None => "ends a turn",
            }
        ),
        Trigger::NeedsApproval { source, children } => format!(
            "When {}{} needs approval",
            title_of(source),
            if *children { " or a sub-thread" } else { "" }
        ),
    }
}
