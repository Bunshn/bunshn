//! Observability: the totals, figures and events of a thread, worked out over the whole of it from
//! what the store keeps. No event carries its input or output; `event_detail` reads one.
//!
//! Replies and thoughts have a length only in turns that this server watched (`spans`,
//! `turn_clock.rs`).

use std::collections::HashMap;

use bunshn_client::words::{RUN_SCRIPT, own_tool};
use bunshn_protocol::{
    EVENT_PAGE, EventAsk, EventCursor, EventDetail, EventFilter, EventKind, EventResult, Events,
    Figures, ProtoError, Role, SubFigures, Thread, ThreadEvent, ThreadId, ThreadOrigin,
    ThreadStatus, ToolFigures, Totals, TurnFigures, TurnId, TurnInfo, TurnTimes,
};
use rusqlite::{OptionalExtension, params};

use crate::shared::clean_text;
use crate::store::{Store, internal, now_ms, role_to_i};

/// The most of an input or an output that one answer carries.
const DETAIL: usize = 64 * 1024;
/// The most of the line that names an event.
const LINE: usize = 200;

type Span = (i64, i64);

/// The parts of `spans`, in order and without overlaps.
fn union(mut spans: Vec<Span>) -> Vec<Span> {
    spans.sort_unstable();
    let mut out: Vec<Span> = Vec::new();
    for (a, b) in spans {
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ if b > a => out.push((a, b)),
            _ => {}
        }
    }
    out
}

/// How long two unions run at the same time.
fn both(a: &[Span], b: &[Span]) -> i64 {
    let (mut i, mut j, mut sum) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        sum += (a[i].1.min(b[j].1) - a[i].0.max(b[j].0)).max(0);
        match a[i].1 < b[j].1 {
            true => i += 1,
            false => j += 1,
        }
    }
    sum
}

fn len(a: &[Span]) -> i64 {
    a.iter().map(|(a, b)| b - a).sum()
}

/// `whole` split into waiting, tools, thinking and the rest. Where two run side by side, the one
/// named first counts.
fn split(whole: Vec<Span>, waits: Vec<Span>, tools: Vec<Span>, thoughts: Vec<Span>) -> [i64; 4] {
    let whole = union(whole);
    let mut taken: Vec<Span> = Vec::new();
    let mut before = 0;
    let parts = [waits, tools, thoughts].map(|spans| {
        taken.extend(spans);
        let so_far = both(&whole, &union(taken.clone()));
        let part = so_far - before;
        before = so_far;
        part
    });
    [parts[0], parts[1], parts[2], len(&whole) - before]
}

fn median(sorted: &[u64]) -> u64 {
    let n = sorted.len();
    match n {
        0 => 0,
        _ => (sorted[(n - 1) / 2] + sorted[n / 2]) / 2,
    }
}

fn is_shell(name: &str) -> bool {
    let n = name.to_lowercase();
    ["bash", "shell", "command", "exec", "terminal"]
        .iter()
        .any(|w| n.contains(w))
        // Bunshn's own tools that only read or stop a command.
        && !n.ends_with("read_command")
        && !n.ends_with("stop_command")
}

fn is_web_or_mcp(name: &str) -> bool {
    let n = name.to_lowercase();
    n.starts_with("mcp__") || n.contains("web") || n.contains("fetch")
}

/// It starts a sub-thread or agent, writes to one or waits for one.
fn is_sub(name: &str) -> bool {
    let tails = ["spawn_thread", "send_message", "wait_thread"];
    let n = name.to_lowercase();
    (n.contains("bunshn") && tails.iter().any(|t| n.ends_with(t)))
        || matches!(n.as_str(), "task" | "agent" | "subagent")
}

fn first_line(text: &str) -> String {
    let line = text.trim_start().lines().next().unwrap_or_default();
    line.chars().take(LINE).collect()
}

/// One thread's part of the figures.
struct Part {
    thread: Thread,
    turns: Vec<TurnInfo>,
    /// When each turn ended, or now if it runs.
    ends: Vec<i64>,
    running: bool,
    events: Vec<ThreadEvent>,
}

impl Part {
    fn spans(&self) -> impl Iterator<Item = Span> {
        self.turns
            .iter()
            .zip(&self.ends)
            .map(|(t, &end)| (t.started_at, end))
    }

    /// The number of the turn that `at` is in.
    fn turn_at(turns: &[TurnInfo], at: i64) -> Option<u32> {
        let n = turns.partition_point(|t| t.started_at <= at);
        (n > 0).then_some(n as u32)
    }
}

impl Store {
    /// `id` and, with `subs`, every thread under it that `may` be read. A side chat is no part of
    /// the work.
    fn family(
        &self,
        id: &ThreadId,
        subs: bool,
        may: &dyn Fn(&Thread) -> bool,
    ) -> Result<Vec<Thread>, ProtoError> {
        let mut out = vec![self.ctx(id)?.thread];
        if !subs {
            return Ok(out);
        }
        let all = self.threads()?;
        let mut at = 0;
        while let Some(parent) = out.get(at).map(|t| t.id.clone()) {
            let work = all.iter().filter(|t| t.origin != Some(ThreadOrigin::Side));
            out.extend(
                work.filter(|t| t.parent_id.as_ref() == Some(&parent) && may(t))
                    .cloned(),
            );
            at += 1;
        }
        Ok(out)
    }

    fn rows<T>(
        &self,
        sql: &str,
        thread: &ThreadId,
        row: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>, ProtoError> {
        self.db
            .prepare(sql)
            .map_err(internal)?
            .query_map([&thread.0], row)
            .map_err(internal)?
            .collect::<rusqlite::Result<_>>()
            .map_err(internal)
    }

    /// Every event of one thread, oldest first.
    fn part(&self, thread: Thread) -> Result<Part, ProtoError> {
        let id = thread.id.clone();
        let now = now_ms();
        let turns = self.turns(&id)?;
        // A turn that a restart cut off has no end, and its thread is idle.
        let running = thread.status != ThreadStatus::Idle
            && turns.last().is_some_and(|t| t.finished_at.is_none());
        let live = if running {
            self.clocks.spans(&id)
        } else {
            Vec::new()
        };
        let mut events: Vec<ThreadEvent> = Vec::new();
        let event = |key: String, kind, at, ms: Option<i64>| ThreadEvent {
            id: key,
            thread_id: id.clone(),
            kind,
            at,
            ms: ms.map(|ms| ms.max(0) as u64),
            name: String::new(),
            line: String::new(),
            result: EventResult::Done,
            turn: Part::turn_at(&turns, at),
            call_id: None,
            message: None,
        };
        let open = |at: i64| {
            let last = turns.last().map_or(i64::MAX, |t| t.started_at);
            (running && at >= last).then_some(now - at)
        };

        events.extend(self.rows(
            "SELECT call_id, name, input_summary, ok, started_at, finished_at FROM tool_calls
             WHERE thread_id = ?1 AND started_at > 0",
            &id,
            |r| {
                let (call, at): (String, i64) = (r.get(0)?, r.get(4)?);
                let ok: Option<bool> = r.get(3)?;
                let end: Option<i64> = r.get(5)?;
                let mut e = event(
                    format!("t:{call}"),
                    EventKind::Tool,
                    at,
                    end.map(|e| e - at),
                );
                e.name = r.get(1)?;
                e.line = first_line(&r.get::<_, String>(2)?);
                e.result = match (ok, end, open(at)) {
                    (Some(false), ..) => EventResult::Failed,
                    (None, None, Some(so_far)) => {
                        e.ms = Some(so_far.max(0) as u64);
                        EventResult::Running
                    }
                    (None, None, None) => EventResult::Dropped,
                    _ => EventResult::Done,
                };
                e.call_id = Some(call);
                Ok(e)
            },
        )?);
        // The event of the script says what it did.
        events.retain(|e| own_tool(&e.name) != Some(RUN_SCRIPT) || e.result == EventResult::Failed);

        events.extend(self.rows(
            "SELECT approval_id, tool_name, summary, question, decision, started_at, ended_at
             FROM waits WHERE thread_id = ?1",
            &id,
            |r| {
                let (key, at): (String, i64) = (r.get(0)?, r.get(5)?);
                let (question, decision): (bool, Option<i64>) = (r.get(3)?, r.get(4)?);
                let end: Option<i64> = r.get(6)?;
                let ms = Some(end.unwrap_or(now) - at);
                let mut e = event(format!("w:{key}"), EventKind::Ask, at, ms);
                // Empty for a question, which has no tool to name.
                e.name = if question { String::new() } else { r.get(1)? };
                e.line = first_line(&r.get::<_, String>(2)?);
                e.result = match (decision, end) {
                    (Some(2), _) => EventResult::Denied,
                    (Some(_), _) if question => EventResult::Done,
                    (Some(_), _) => EventResult::Allowed,
                    (None, None) => EventResult::Waiting,
                    // Neither was kept of one from before.
                    (None, Some(_)) if !question && e.name.is_empty() => EventResult::Unknown,
                    (None, Some(_)) => EventResult::Dropped,
                };
                Ok(e)
            },
        )?);

        // Thoughts, and the lengths of replies.
        let mut said: HashMap<String, Span> = HashMap::new();
        let mut spans = self.rows(
            "SELECT id, reply, at, ms, key, substr(text, 1, 400) FROM spans WHERE thread_id = ?1",
            &id,
            |r| {
                Ok((
                    format!("s:{}", r.get::<_, i64>(0)?),
                    r.get::<_, bool>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            },
        )?;
        let live = live.into_iter();
        spans.extend(live.map(|s| {
            let text = s.text.chars().take(400).collect();
            (format!("l:{}", s.at), s.reply, s.at, s.ms, s.key, text)
        }));
        let secrets = self.shared_secrets();
        for (key, reply, at, ms, message, mut text) in spans {
            if reply {
                said.insert(message, (at, ms));
            } else {
                let mut e = event(key, EventKind::Thought, at, Some(ms));
                clean_text(&mut text, &secrets);
                e.line = first_line(&text);
                events.push(e);
            }
        }

        events.extend(self.rows(
            &format!(
                "SELECT id, substr(text, 1, 400), created_at, message_id FROM messages
                 WHERE thread_id = ?1 AND role = {}",
                role_to_i(Role::Assistant)
            ),
            &id,
            |r| {
                let (key, created): (i64, i64) = (r.get(0)?, r.get(2)?);
                let span = r.get::<_, Option<String>>(3)?.and_then(|m| said.remove(&m));
                let (at, ms) = span.map_or((created, None), |(at, ms)| (at, Some(ms)));
                let mut e = event(format!("m:{key}"), EventKind::Reply, at, ms);
                e.line = first_line(&r.get::<_, String>(1)?);
                e.message = Some(key);
                Ok(e)
            },
        )?);
        events.sort_by(|a, b| (a.at, &a.id).cmp(&(b.at, &b.id)));

        let ends = turns
            .iter()
            .enumerate()
            .map(|(i, t)| match t.finished_at {
                Some(end) => end,
                None if running && i + 1 == turns.len() => now,
                // Cut off: as far as its last event.
                None => events
                    .iter()
                    .filter(|e| e.turn == Some(i as u32 + 1))
                    .map(|e| e.at + e.ms.unwrap_or(0) as i64)
                    .fold(t.started_at, i64::max),
            })
            .collect();
        Ok(Part {
            thread,
            turns,
            ends,
            running,
            events,
        })
    }

    /// `Request::GetFigures`.
    pub(crate) fn figures(
        &self,
        id: &ThreadId,
        subs: bool,
        turn: Option<&TurnId>,
        may: &dyn Fn(&Thread) -> bool,
    ) -> Result<Figures, ProtoError> {
        let family = self.family(id, true, may)?;
        let parts: Vec<Part> = family
            .into_iter()
            .map(|t| self.part(t))
            .collect::<Result<_, _>>()?;
        let (own, below) = parts.split_first().ok_or_else(|| internal("no thread"))?;
        // A picked turn's work is this thread's alone: a sub-thread's is tied to no turn of it.
        let picked = match turn {
            None => None,
            Some(turn) => {
                let i = own.turns.iter().position(|t| &t.turn_id == turn);
                Some(i.ok_or_else(|| internal("that turn is not of this thread"))?)
            }
        };
        let counted = match subs && picked.is_none() {
            true => &parts[..],
            false => &parts[..1],
        };
        let in_picked = |e: &&ThreadEvent| picked.is_none_or(|i| e.turn == Some(i as u32 + 1));
        let events = || counted.iter().flat_map(|p| &p.events).filter(in_picked);
        let turns = || {
            counted
                .iter()
                .flat_map(|p| p.turns.iter().zip(&p.ends).enumerate())
                .filter(|(i, _)| picked.is_none_or(|p| p == *i))
                .map(|(_, t)| t)
        };
        let spans_of = |kind| {
            events()
                .filter(|e| e.kind == kind)
                .map(|e| (e.at, e.at + e.ms.unwrap_or(0) as i64))
                .collect::<Vec<_>>()
        };
        let whole: Vec<Span> = turns().map(|(t, &end)| (t.started_at, end)).collect();
        let [waited, tools_ms, thinking, model] = split(
            whole,
            spans_of(EventKind::Ask),
            spans_of(EventKind::Tool),
            spans_of(EventKind::Thought),
        );
        let mut totals = Totals {
            worked_ms: (waited + tools_ms + thinking + model) as u64,
            waited_ms: waited as u64,
            tools_ms: tools_ms as u64,
            thinking_ms: thinking as u64,
            model_ms: model as u64,
            started: below
                .iter()
                .filter(|p| match picked {
                    // Those it started while the turn ran.
                    Some(i) => {
                        let next = own.turns.get(i + 1).map_or(i64::MAX, |t| t.started_at);
                        p.thread.created_at >= own.turns[i].started_at && p.thread.created_at < next
                    }
                    None => subs || p.thread.parent_id.as_ref() == Some(id),
                })
                .count() as u32,
            ..Totals::default()
        };
        for e in events() {
            match (e.kind, e.result) {
                (EventKind::Tool, result) => {
                    totals.calls += 1;
                    totals.failed += u32::from(result == EventResult::Failed);
                    totals.commands += u32::from(is_shell(&e.name));
                    totals.web_calls += u32::from(is_web_or_mcp(&e.name));
                }
                (EventKind::Ask, EventResult::Allowed) => totals.allowed += 1,
                (EventKind::Ask, EventResult::Denied) => totals.denied += 1,
                (EventKind::Ask, EventResult::Waiting) => totals.waiting += 1,
                _ => {}
            }
        }
        for (t, _) in turns() {
            totals.files_changed += t.files_changed;
            totals.additions += t.additions;
            totals.deletions += t.deletions;
            if let Some(u) = &t.usage {
                *totals.cost_usd.get_or_insert_default() += u.cost_usd;
                *totals.tokens.get_or_insert_default() += u.input_tokens + u.output_tokens;
            }
        }
        let last = picked.map_or(own.turns.len(), |i| i + 1);
        let mut used = own.turns[..last]
            .iter()
            .rev()
            .filter_map(|t| t.usage.as_ref());
        if let Some(u) = used.find(|u| u.context_used.is_some()) {
            totals.context_used = u.context_used;
            totals.context_window = u.context_window;
        }

        let mut by: Vec<(&str, u32, u32, Vec<u64>)> = Vec::new();
        for e in events().filter(|e| e.kind == EventKind::Tool) {
            let i = match by.iter().position(|b| b.0 == e.name) {
                Some(i) => i,
                None => {
                    by.push((&e.name, 0, 0, Vec::new()));
                    by.len() - 1
                }
            };
            by[i].1 += 1;
            by[i].2 += u32::from(e.result == EventResult::Failed);
            // A call that never closed has no length, but is one.
            by[i].3.extend(e.ms);
        }
        let mut tools: Vec<ToolFigures> = by
            .into_iter()
            .map(|(name, calls, failed, mut ms)| {
                ms.sort_unstable();
                ToolFigures {
                    name: name.to_owned(),
                    calls,
                    failed,
                    usual_ms: (!ms.is_empty()).then(|| median(&ms)),
                    slowest_ms: ms.last().copied(),
                    total_ms: ms.iter().sum(),
                }
            })
            .collect();
        tools.sort_by(|a, b| (b.calls, b.total_ms, &a.name).cmp(&(a.calls, a.total_ms, &b.name)));

        let sub_threads = below
            .iter()
            .map(|p| {
                let usage = p.turns.iter().filter_map(|t| t.usage.as_ref());
                SubFigures {
                    thread_id: p.thread.id.clone(),
                    calls: p
                        .events
                        .iter()
                        .filter(|e| e.kind == EventKind::Tool)
                        .count() as u32,
                    ms: len(&union(p.spans().collect())) as u64,
                    cost_usd: usage.map(|u| u.cost_usd).reduce(|a, b| a + b),
                }
            })
            .collect();

        Ok(Figures {
            thread_id: id.clone(),
            subs,
            totals,
            turns: self.turn_figures(own)?,
            tools,
            sub_threads,
        })
    }

    fn turn_figures(&self, part: &Part) -> Result<Vec<TurnFigures>, ProtoError> {
        let id = &part.thread.id;
        let prompts = self.rows(
            &format!(
                "SELECT id, substr(text, 1, 400), created_at FROM messages
                 WHERE thread_id = ?1 AND role = {} AND message_id IS NULL ORDER BY id",
                role_to_i(Role::User)
            ),
            id,
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        )?;
        let times: HashMap<String, TurnTimes> = self
            .rows(
                "SELECT turn_id, begin_ms, thinking_ms FROM turns
                 WHERE thread_id = ?1 AND begin_ms IS NOT NULL",
                id,
                |r| {
                    let ms = |i| r.get::<_, i64>(i).map(|ms| u64::try_from(ms).ok());
                    let turn: String = r.get(0)?;
                    Ok((
                        turn.clone(),
                        TurnTimes {
                            turn_id: TurnId(turn),
                            begin_ms: ms(1)?,
                            thinking_ms: ms(2)?,
                        },
                    ))
                },
            )?
            .into_iter()
            .collect();
        let mut after = 0;
        Ok(part
            .turns
            .iter()
            .zip(&part.ends)
            .enumerate()
            .map(|(i, (t, &end))| {
                let number = i as u32 + 1;
                // The message that began it: the last one since the turn before.
                let found = prompts.partition_point(|p| p.2 <= t.started_at);
                let prompt = prompts[..found].last().filter(|p| p.2 >= after);
                after = t.started_at + 1;
                let calls = part
                    .events
                    .iter()
                    .filter(|e| e.kind == EventKind::Tool && e.turn == Some(number));
                let usage = t.usage.as_ref();
                TurnFigures {
                    turn_id: t.turn_id.clone(),
                    number,
                    started_at: t.started_at,
                    ms: (end - t.started_at).max(0) as u64,
                    running: part.running && i + 1 == part.turns.len(),
                    failed: t.ok == Some(false),
                    prompt: prompt.map_or_else(String::new, |p| first_line(&p.1)),
                    message: prompt.map(|p| p.0),
                    calls: calls.count() as u32,
                    cost_usd: usage.map(|u| u.cost_usd),
                    tokens: usage.map(|u| u.input_tokens + u.output_tokens),
                    context: usage.and_then(|u| u.context_used),
                    times: times.get(&t.turn_id.0).cloned(),
                }
            })
            .collect())
    }

    /// `Request::GetEvents`.
    pub(crate) fn events(
        &self,
        id: &ThreadId,
        ask: &EventAsk,
        may: &dyn Fn(&Thread) -> bool,
    ) -> Result<Events, ProtoError> {
        let mut parts = Vec::new();
        for thread in self.family(id, ask.subs, may)? {
            parts.push(self.part(thread)?);
        }
        let mut events: Vec<ThreadEvent> = Vec::new();
        // The picked turn's own time, in which the sub-threads' events count too.
        let within = match &ask.turn {
            None => None,
            Some(turn) => {
                let own = &parts[0];
                let i = own.turns.iter().position(|t| &t.turn_id == turn);
                let i = i.ok_or_else(|| internal("that turn is not of this thread"))?;
                let next = own.turns.get(i + 1).map_or(i64::MAX, |t| t.started_at);
                Some((i as u32 + 1, own.turns[i].started_at, next))
            }
        };
        for (n, part) in parts.into_iter().enumerate() {
            events.extend(part.events.into_iter().filter(|e| {
                let of_turn = within.is_none_or(|(number, from, to)| match n {
                    0 => e.turn == Some(number),
                    _ => e.at >= from && e.at < to,
                });
                of_turn
                    && match ask.filter {
                        EventFilter::All => true,
                        EventFilter::Tools => e.kind == EventKind::Tool,
                        EventFilter::Model => e.kind == EventKind::Reply,
                        EventFilter::Thinking => e.kind == EventKind::Thought,
                        EventFilter::Questions => e.kind == EventKind::Ask,
                        EventFilter::SubThreads => e.kind == EventKind::Tool && is_sub(&e.name),
                        EventFilter::Errors => e.result == EventResult::Failed,
                    }
            }));
        }
        let total = events.len() as u32;
        let key = |e: &ThreadEvent| match ask.slowest {
            true => e.ms.unwrap_or(0) as i64,
            false => e.at,
        };
        events.sort_by(|a, b| (key(b), &b.id).cmp(&(key(a), &a.id)));
        if let Some(c) = &ask.after {
            events.retain(|e| (key(e), &e.id) < (c.key, &c.id));
        }
        let limit = ask.limit.clamp(1, EVENT_PAGE) as usize;
        let more = events.len() > limit;
        events.truncate(limit);
        let next = events.last().filter(|_| more).map(|e| EventCursor {
            key: key(e),
            id: e.id.clone(),
        });
        Ok(Events {
            events,
            next,
            total,
        })
    }

    /// `Request::GetEventDetail`.
    pub(crate) fn event_detail(
        &self,
        thread: &ThreadId,
        id: &str,
    ) -> Result<EventDetail, ProtoError> {
        self.ctx(thread)?;
        let (kind, key) = id.split_once(':').unwrap_or_default();
        let two = |sql: &str| {
            self.db
                .query_row(sql, params![thread.0, key], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    ))
                })
                .optional()
                .map_err(internal)
        };
        let found = match kind {
            "t" => two("SELECT input_json, output_excerpt FROM tool_calls
                        WHERE thread_id = ?1 AND call_id = ?2")?,
            "w" => two("SELECT input_json, '' FROM waits
                        WHERE thread_id = ?1 AND approval_id = ?2")?,
            "m" => two("SELECT '', text FROM messages WHERE thread_id = ?1 AND id = ?2")?,
            "s" => two("SELECT '', text FROM spans WHERE thread_id = ?1 AND id = ?2")?,
            "l" => {
                let live = self.clocks.spans(thread).into_iter();
                let mut found = live.filter(|s| s.at.to_string() == key);
                found.next().map(|s| (String::new(), s.text))
            }
            _ => None,
        };
        let (mut input, mut output) = found.ok_or_else(|| internal("that event is gone"))?;
        let secrets = self.shared_secrets();
        for text in [&mut input, &mut output] {
            clean_text(text, &secrets);
            if text.len() > DETAIL {
                let mut end = DETAIL;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                text.truncate(end);
                text.push('…');
            }
        }
        Ok(EventDetail {
            id: id.to_owned(),
            input,
            output,
        })
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{
        ApprovalDecision, ApprovalId, EphemeralEvent, Event, Request, Response, Usage,
    };

    use super::*;

    fn store() -> (Store, ThreadId) {
        let dir = crate::temp::temp_dir("figures");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        (s, p.default_thread_id)
    }

    #[test]
    fn time_is_split_once() {
        let whole = vec![(0, 100), (50, 120)];
        let parts = split(
            whole,
            vec![(10, 20)],
            vec![(0, 30), (25, 40), (200, 300)],
            vec![(35, 60)],
        );
        assert_eq!(parts, [10, 30, 20, 60]);
        assert_eq!((median(&[3]), median(&[10, 20]), median(&[])), (3, 15, 0));
    }

    #[test]
    fn figures_and_events_cover_the_whole_thread() {
        let (mut s, t) = store();
        let (_, turn) = s.begin_turn(&t, "fix it\nplease").unwrap();
        s.clocks.handed(&t);
        s.ephemeral(EphemeralEvent::ReasoningDelta {
            thread_id: t.clone(),
            message_id: "a".into(),
            text: "Hm.\nMore.".into(),
        });
        s.ephemeral(EphemeralEvent::TextDelta {
            thread_id: t.clone(),
            message_id: "a".into(),
            text: "Done".into(),
        });
        let call = |id: &str, name: &str, ok: bool| {
            vec![
                Event::ToolCallStarted {
                    thread_id: t.clone(),
                    call_id: id.into(),
                    name: name.into(),
                    input_summary: format!("run {id}"),
                    input_json: "{\"in\":1}".into(),
                },
                Event::ToolCallFinished {
                    thread_id: t.clone(),
                    call_id: id.into(),
                    ok,
                    output_excerpt: format!("out {id}"),
                },
            ]
        };
        s.emit(&t, None, call("c1", "Bash", false)).unwrap();
        s.emit(&t, None, call("c2", "Bash", true)).unwrap();
        // What the script did has events of its own.
        let run = call("c3", "mcp__bunshn__run_script", true);
        s.emit(&t, None, run).unwrap();
        s.emit(
            &t,
            None,
            vec![
                Event::ApprovalRequested {
                    thread_id: t.clone(),
                    approval_id: ApprovalId("p".into()),
                    tool_name: "Edit".into(),
                    input_summary: "ci.yml".into(),
                    input_json: "{}".into(),
                    call_id: None,
                },
                Event::ApprovalResolved {
                    approval_id: ApprovalId("p".into()),
                    decision: ApprovalDecision::Deny,
                    thread_id: t.clone(),
                },
                Event::MessageAppended {
                    thread_id: t.clone(),
                    role: Role::Assistant,
                    text: "Done.".into(),
                    message_id: Some("a".into()),
                },
            ],
        )
        .unwrap();
        let usage = Usage {
            input_tokens: 90,
            output_tokens: 10,
            cost_usd: 0.25,
            context_used: Some(50),
            context_window: Some(200),
        };
        let idle = Some(ThreadStatus::Idle);
        s.finish_turn(&t, &turn, true, None, (1, 3, 2), Some(&usage), idle, vec![])
            .unwrap();

        let f = s.figures(&t, false, None, &|_| true).unwrap();
        let one = s.figures(&t, true, Some(&turn), &|_| true).unwrap();
        assert_eq!((one.totals.calls, one.turns.len()), (2, 1));
        let n = &f.totals;
        assert_eq!((n.calls, n.failed, n.commands, n.denied), (2, 1, 2, 1));
        assert_eq!((n.cost_usd, n.tokens), (Some(0.25), Some(100)));
        assert_eq!((n.context_used, n.context_window), (Some(50), Some(200)));
        assert_eq!((n.files_changed, n.additions, n.deletions), (1, 3, 2));
        assert_eq!(
            n.worked_ms,
            n.waited_ms + n.tools_ms + n.thinking_ms + n.model_ms
        );
        assert_eq!(f.tools.len(), 1);
        assert_eq!((f.tools[0].calls, f.tools[0].failed), (2, 1));
        let turn_row = &f.turns[0];
        assert_eq!((turn_row.number, turn_row.calls), (1, 2));
        assert_eq!(turn_row.prompt, "fix it");
        assert!(turn_row.message.is_some());
        assert!(turn_row.times.as_ref().unwrap().thinking_ms.is_some());

        let ask = EventAsk {
            limit: 3,
            ..Default::default()
        };
        let first = s.events(&t, &ask, &|_| true).unwrap();
        assert_eq!((first.total, first.events.len()), (5, 3));
        let rest = s
            .events(
                &t,
                &EventAsk {
                    after: first.next.clone(),
                    ..ask.clone()
                },
                &|_| true,
            )
            .unwrap();
        assert_eq!((rest.events.len(), &rest.next), (2, &None));
        let all: Vec<&ThreadEvent> = first.events.iter().chain(&rest.events).collect();
        let mut ids: Vec<&str> = all.iter().map(|e| e.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 5, "no event is on two pages");
        assert!(all.windows(2).all(|w| w[0].at >= w[1].at), "newest first");
        let find = |kind| *all.iter().find(|e| e.kind == kind).unwrap();
        let thought = find(EventKind::Thought);
        assert_eq!(thought.line, "Hm.");
        assert_eq!(
            s.event_detail(&t, &thought.id).unwrap().output,
            "Hm.\nMore."
        );
        let reply = find(EventKind::Reply);
        assert!(reply.ms.is_some() && reply.message.is_some());
        assert_eq!(find(EventKind::Ask).result, EventResult::Denied);
        let detail = s.event_detail(&t, "t:c1").unwrap();
        assert_eq!((&*detail.input, &*detail.output), ("{\"in\":1}", "out c1"));

        let only = |filter| {
            let ask = EventAsk {
                filter,
                limit: 100,
                turn: Some(turn.clone()),
                ..Default::default()
            };
            s.events(&t, &ask, &|_| true).unwrap().total
        };
        assert_eq!(
            (only(EventFilter::Errors), only(EventFilter::Tools)),
            (1, 2)
        );
        assert_eq!(only(EventFilter::SubThreads), 0);
        assert!(s.event_detail(&t, "t:nope").is_err());
        assert!(
            s.figures(&ThreadId("gone".into()), false, None, &|_| true)
                .is_err()
        );
    }

    #[test]
    fn a_sub_thread_that_may_not_be_read_is_left_out() {
        let (mut s, t) = store();
        let project = s.ctx(&t).unwrap().thread.project_id;
        let new = Request::CreateThread {
            project_id: project,
            title: "sub".into(),
            provider: bunshn_protocol::Provider::ClaudeCode,
            model: None,
            permission_mode: bunshn_protocol::PermissionMode::Default,
        };
        let Response::Thread(sub) = s.handle(new).unwrap() else {
            panic!("thread")
        };
        let below = "UPDATE threads SET parent_id = ?1 WHERE id = ?2";
        s.db.execute(below, params![t.0, sub.id.0]).unwrap();
        s.begin_turn(&sub.id, "go").unwrap();
        let call = Event::ToolCallStarted {
            thread_id: sub.id.clone(),
            call_id: "c".into(),
            name: "Bash".into(),
            input_summary: "run".into(),
            input_json: "{}".into(),
        };
        s.emit(&sub.id, None, vec![call]).unwrap();
        let ask = EventAsk {
            subs: true,
            limit: 10,
            ..Default::default()
        };
        assert_eq!(s.events(&t, &ask, &|_| true).unwrap().total, 1);
        assert_eq!(s.events(&t, &ask, &|_| false).unwrap().total, 0);
        let f = s.figures(&t, true, None, &|_| false).unwrap();
        assert_eq!((f.totals.calls, f.sub_threads.len()), (0, 0));
    }

    /// Not run with the others: `cargo test -p bunshn-server --lib figures:: -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement"]
    fn measure_5000_events() {
        let (mut s, t) = store();
        for turn_n in 0..50 {
            let (_, turn) = s.begin_turn(&t, "go").unwrap();
            let mut events = Vec::new();
            for i in 0..100 {
                let id = format!("c{turn_n}-{i}");
                events.push(Event::ToolCallStarted {
                    thread_id: t.clone(),
                    call_id: id.clone(),
                    name: ["Bash", "Read", "Edit", "Grep"][i % 4].into(),
                    input_summary: "cargo test -p shop --lib fetch::".into(),
                    input_json: "x".repeat(2000),
                });
                events.push(Event::ToolCallFinished {
                    thread_id: t.clone(),
                    call_id: id,
                    ok: true,
                    output_excerpt: "y".repeat(4000),
                });
            }
            s.emit(&t, None, events).unwrap();
            let idle = Some(ThreadStatus::Idle);
            s.finish_turn(&t, &turn, true, None, (0, 0, 0), None, idle, Vec::new())
                .unwrap();
        }
        let size = |r: &Response| postcard::to_stdvec(r).unwrap().len();
        for round in 0..2 {
            let now = std::time::Instant::now();
            let f = s.figures(&t, true, None, &|_| true).unwrap();
            let figures = now.elapsed();
            assert_eq!(f.totals.calls, 5000);
            let now = std::time::Instant::now();
            let page = s
                .events(
                    &t,
                    &EventAsk {
                        subs: true,
                        limit: 100,
                        ..Default::default()
                    },
                    &|_| true,
                )
                .unwrap();
            let events = now.elapsed();
            let now = std::time::Instant::now();
            s.event_detail(&t, &page.events[0].id).unwrap();
            println!(
                "round {round}: figures {figures:?} ({} bytes), page {events:?} ({} bytes), \
                 detail {:?}",
                size(&Response::Figures(Box::new(f))),
                size(&Response::Events(page)),
                now.elapsed()
            );
        }
    }
}
