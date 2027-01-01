//! The words of observability, and one data form for its blocks of figures, which the computer and
//! the phone draw. A block is what a widget would hold: once the widget API has the part `table`,
//! each can be put as one.

use bunshn_protocol::{EventKind, EventResult, Figures, ThreadEvent, ThreadId};

use crate::words::{cost, own_tool, tokens};

/// An older turn has no times at all, and a harness may pass on no thinking: neither is 0.
pub const NOT_RECORDED: &str = "not recorded";
pub const NOT_REPORTED: &str = "not reported";

#[derive(Debug, Clone, PartialEq)]
pub struct Fact {
    pub value: String,
    pub label: String,
    /// Something went wrong.
    pub bad: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    /// The totals, side by side.
    Tiles(Vec<Fact>),
    /// Parts of one time, in milliseconds.
    Split {
        title: String,
        parts: Vec<(Part, u64)>,
    },
    /// The first column names the row.
    Table {
        title: String,
        columns: Vec<String>,
        rows: Vec<Row>,
    },
    /// A name and a value each.
    Facts { title: String, facts: Vec<Fact> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Tools,
    Model,
    Waited,
    Thinking,
}

impl Part {
    pub fn label(self) -> &'static str {
        match self {
            Part::Tools => "Tools",
            Part::Model => "Model",
            Part::Waited => "Waited for you",
            Part::Thinking => "Thinking",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub cells: Vec<String>,
    /// The column that says something went wrong.
    pub bad: Option<usize>,
    /// The sub-thread the row stands for.
    pub thread: Option<ThreadId>,
}

/// "850ms", "4.2s", "1m 12s", "2h 05m".
pub fn took(ms: u64) -> String {
    match ms {
        0..=999 => format!("{ms}ms"),
        1000..=59_999 => format!("{:.1}s", ms as f64 / 1000.),
        60_000..=3_599_999 => format!("{}m {}s", ms / 60_000, (ms % 60_000) / 1000),
        _ => format!("{}h {:02}m", ms / 3_600_000, ms % 3_600_000 / 60_000),
    }
}

/// "1:09": how far into its turn an event began.
pub fn clock(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

/// A tool's name as shown.
pub fn tool_name(name: &str) -> &str {
    own_tool(name).unwrap_or(name)
}

/// What an event is called, and the words beside it.
pub fn event_words(e: &ThreadEvent) -> (String, String) {
    let line = e.line.clone();
    match e.kind {
        EventKind::Thought => ("Thought".to_owned(), line),
        EventKind::Reply => ("Reply".to_owned(), line),
        EventKind::Tool => (tool_name(&e.name).to_owned(), line),
        EventKind::Ask if e.name.is_empty() => ("Asked you".to_owned(), line),
        EventKind::Ask => (format!("Asked: {}", tool_name(&e.name)), line),
    }
}

pub fn result_word(r: EventResult) -> &'static str {
    match r {
        EventResult::Done => "Succeeded",
        EventResult::Failed => "Failed",
        EventResult::Running => "Running",
        EventResult::Allowed => "Allowed",
        EventResult::Denied => "Denied",
        EventResult::Waiting => "Waiting for you",
        EventResult::Dropped => "Not answered",
        EventResult::Unknown => NOT_RECORDED,
    }
}

fn fact(label: impl Into<String>, value: impl Into<String>) -> Fact {
    Fact {
        value: value.into(),
        label: label.into(),
        bad: false,
    }
}

/// The totals, in the order they stand in.
pub fn tiles(f: &Figures) -> Vec<Fact> {
    let t = &f.totals;
    let mut out = vec![
        fact("Worked", took(t.worked_ms)),
        fact("Waited for you", took(t.waited_ms)),
        fact("Tool calls", t.calls.to_string()),
        Fact {
            bad: t.failed > 0,
            ..fact("Failed", t.failed.to_string())
        },
    ];
    let spent = t.cost_usd.map_or_else(|| NOT_REPORTED.to_owned(), cost);
    out.push(match t.tokens {
        Some(n) => fact(format!("{} tokens", tokens(n)), spent),
        None => fact("Cost", spent),
    });
    if let Some(used) = t.context_used {
        let of = t.context_window.map_or_else(
            || "context".to_owned(),
            |w| format!("of {} context", tokens(w)),
        );
        out.push(fact(of, tokens(used)));
    }
    out
}

fn columns(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| (*n).to_owned()).collect()
}

/// The figures of a thread, block by block. `title` names a sub-thread.
pub fn blocks(f: &Figures, title: &dyn Fn(&ThreadId) -> String) -> Vec<Block> {
    let t = &f.totals;
    let mut out = vec![Block::Tiles(tiles(f))];
    if t.worked_ms > 0 {
        let parts = [
            (Part::Tools, t.tools_ms),
            (Part::Model, t.model_ms),
            (Part::Waited, t.waited_ms),
            (Part::Thinking, t.thinking_ms),
        ];
        out.push(Block::Split {
            title: "Where the time went".to_owned(),
            parts: parts.into_iter().filter(|p| p.1 > 0).collect(),
        });
    }
    if !f.tools.is_empty() {
        let rows = f.tools.iter().map(|x| Row {
            cells: vec![
                tool_name(&x.name).to_owned(),
                x.calls.to_string(),
                x.failed.to_string(),
                x.usual_ms.map_or_else(|| NOT_RECORDED.to_owned(), took),
                x.slowest_ms.map_or_else(|| NOT_RECORDED.to_owned(), took),
                took(x.total_ms),
            ],
            bad: (x.failed > 0).then_some(2),
            thread: None,
        });
        out.push(Block::Table {
            title: "Tools and latency".to_owned(),
            columns: columns(&["Tool", "Calls", "Failed", "Usually", "Slowest", "Total"]),
            rows: rows.collect(),
        });
    }
    if !f.turns.is_empty() {
        let or = |v: Option<String>| v.unwrap_or_else(|| NOT_REPORTED.to_owned());
        let rows = f.turns.iter().rev().map(|x| {
            let (begins, thinking) = match &x.times {
                Some(times) => (
                    or(times.begin_ms.map(took)),
                    or(times.thinking_ms.map(took)),
                ),
                None if x.running => ("–".to_owned(), "–".to_owned()),
                None => (NOT_RECORDED.to_owned(), NOT_RECORDED.to_owned()),
            };
            Row {
                cells: vec![
                    x.number.to_string(),
                    took(x.ms),
                    x.calls.to_string(),
                    or(x.cost_usd.map(cost)),
                    or(x.tokens.map(tokens)),
                    or(x.context.map(tokens)),
                    begins,
                    thinking,
                ],
                bad: x.failed.then_some(0),
                thread: None,
            }
        });
        out.push(Block::Table {
            title: "Turns and cost".to_owned(),
            columns: columns(&[
                "Turn",
                "Time",
                "Calls",
                "Cost",
                "Tokens",
                "Context",
                "Begins after",
                "Thinking",
            ]),
            rows: rows.collect(),
        });
    }
    let changed = match t.files_changed {
        0 => String::new(),
        n => format!("{n} · +{} −{}", t.additions, t.deletions),
    };
    let approvals = [
        (t.allowed, "allowed"),
        (t.denied, "denied"),
        (t.waiting, "waiting"),
    ];
    let approvals: Vec<String> = approvals
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, word)| format!("{n} {word}"))
        .collect();
    let n = |n: u32| match n {
        0 => String::new(),
        n => n.to_string(),
    };
    let touched: Vec<Fact> = [
        ("Files changed", changed),
        ("Commands run", n(t.commands)),
        ("Approvals", approvals.join(" · ")),
        ("Sub-threads started", n(t.started)),
        ("Web and MCP calls", n(t.web_calls)),
    ]
    .into_iter()
    .filter(|(_, value)| !value.is_empty())
    .map(|(label, value)| fact(label, value))
    .collect();
    if !touched.is_empty() {
        out.push(Block::Facts {
            title: "What it touched".to_owned(),
            facts: touched,
        });
    }
    if !f.sub_threads.is_empty() {
        let rows = f.sub_threads.iter().map(|s| Row {
            cells: vec![
                title(&s.thread_id),
                s.calls.to_string(),
                took(s.ms),
                s.cost_usd.map_or_else(|| NOT_REPORTED.to_owned(), cost),
            ],
            bad: None,
            thread: Some(s.thread_id.clone()),
        });
        out.push(Block::Table {
            title: "Sub-threads".to_owned(),
            columns: columns(&["Sub-thread", "Calls", "Time", "Cost"]),
            rows: rows.collect(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{Totals, TurnFigures, TurnId, TurnTimes};

    use super::*;

    #[test]
    fn what_was_not_measured_is_said_and_never_0() {
        let turn = |number: u32, times| TurnFigures {
            turn_id: TurnId(number.to_string()),
            number,
            started_at: 0,
            ms: 70_000,
            running: false,
            failed: false,
            prompt: String::new(),
            message: None,
            calls: 1,
            cost_usd: None,
            tokens: None,
            context: None,
            times,
        };
        let silent = TurnTimes {
            turn_id: TurnId("2".into()),
            begin_ms: Some(900),
            thinking_ms: None,
        };
        let f = Figures {
            thread_id: ThreadId("t".into()),
            subs: false,
            totals: Totals::default(),
            turns: vec![turn(1, None), turn(2, Some(silent))],
            tools: Vec::new(),
            sub_threads: Vec::new(),
        };
        let blocks = blocks(&f, &|_| String::new());
        let Some(Block::Table { rows, .. }) =
            blocks.iter().find(|b| matches!(b, Block::Table { .. }))
        else {
            panic!("the turns")
        };
        // Newest first.
        assert_eq!(rows[0].cells[6..], ["900ms", NOT_REPORTED]);
        assert_eq!(rows[1].cells[6..], [NOT_RECORDED, NOT_RECORDED]);
        assert_eq!(rows[1].cells[3], NOT_REPORTED);
        assert_eq!(
            (took(129_000), clock(69_000)),
            ("2m 9s".into(), "1:09".into())
        );
        // Nothing worked, nothing touched: only the totals and the turns.
        assert_eq!(blocks.len(), 2);
    }
}
