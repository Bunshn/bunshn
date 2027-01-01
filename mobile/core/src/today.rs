//! What the agents did since midnight, on every paired computer (`Request::Overview`).

use std::cmp::Reverse;
use std::hash::{DefaultHasher, Hash, Hasher};

use bunshn_client::workers;
use bunshn_protocol::{Request, Response, Thread, ThreadActivity, ThreadStatus};

use crate::ask::{all_of, cannot};
use crate::live::shows;
use crate::model::State;
use crate::{Core, Inner, Link, id_of, lock, now_ms};

const MINUTE: i64 = 60 * 1000;
const DAY: i64 = 24 * 60 * MINUTE;
/// Threads that are named; the others are one line.
const NAMED: usize = 4;

/// The day as it was last asked for.
#[derive(Default)]
pub struct Day {
    /// Grows each time the computers are asked.
    no: u64,
    /// The phone's midnight.
    since: i64,
    of: Vec<Of>,
}

impl Day {
    /// Nothing of a computer is counted any more, nor what it still answers.
    pub fn forget(&mut self, computer: &str) {
        self.of.retain(|o| o.computer != computer);
    }

    #[cfg(test)]
    pub fn computers(&self) -> Vec<String> {
        self.of.iter().map(|o| o.computer.clone()).collect()
    }
}

/// What came of one computer.
struct Of {
    computer: String,
    name: String,
    /// It has not answered yet; `did` is what it said before.
    asked: bool,
    did: Option<Vec<Did>>,
    /// What it did instead of an answer.
    why: String,
}

/// What one thread did.
struct Did {
    thread: String,
    turns: u32,
    cost: f64,
    /// Apart from each other, the oldest first; the last one may go on.
    waits: Vec<(i64, Option<i64>)>,
}

/// Since midnight, on all computers that are there.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Today {
    /// Some computer has answered.
    pub known: bool,
    /// Some have not yet.
    pub waiting: bool,
    pub work: u32,
    pub need_you: u32,
    /// "$6.40"
    pub spent: String,
    /// "48 min"
    pub waited: String,
    pub costs: Vec<DayLine>,
    pub waits: Vec<DayLine>,
    /// Which computers are not counted, and why.
    pub away: Vec<String>,
    /// Another one when it is time to ask again: a turn began or ended, or a computer came.
    pub now: u64,
}

/// A thread, or all that are not named.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct DayLine {
    pub computer: String,
    /// "" for the others.
    pub thread_id: String,
    pub title: String,
    pub about: String,
    pub amount: String,
    /// Of the largest, from 0 to 1.
    pub part: f32,
    pub needs_you: bool,
}

/// The midnight before `now`, where the clock is `offset` minutes ahead of UTC at an instant.
pub fn midnight(now: i64, offset: &dyn Fn(i64) -> i32) -> i64 {
    let ahead = |at| i64::from(offset(at)) * MINUTE;
    let day = (now + ahead(now)).div_euclid(DAY) * DAY;
    // The clock may have been changed during the night.
    day - ahead(day - ahead(now))
}

fn money(v: f64) -> String {
    match v {
        v if v > 0. && v < 0.005 => "<$0.01".to_owned(),
        v if v < 100. => format!("${v:.2}"),
        v => format!("${v:.0}"),
    }
}

fn span(ms: i64) -> String {
    match ms / MINUTE {
        0 if ms >= 1000 => format!("{} s", ms / 1000),
        m if m < 60 => format!("{m} min"),
        m => format!("{} h {} min", m / 60, m % 60),
    }
}

impl Did {
    fn new(a: ThreadActivity) -> Self {
        let costs = a.turns.iter().filter_map(|t| t.usage.as_ref());
        let costs = costs
            .map(|u| u.cost_usd)
            .filter(|c| c.is_finite() && *c > 0.);
        let mut waits: Vec<(i64, Option<i64>)> = Vec::new();
        let mut all: Vec<_> = a.waits.iter().map(|w| (w.started_at, w.ended_at)).collect();
        all.sort_unstable();
        for (from, to) in all {
            match waits.last_mut() {
                // Two questions at once are one wait.
                Some((_, end)) if end.is_none_or(|end| from <= end) => {
                    *end = end.and_then(|end| Some(end.max(to?)));
                }
                _ => waits.push((from, to)),
            }
        }
        Did {
            thread: a.thread_id.0,
            turns: a.turns.len() as u32,
            cost: costs.sum(),
            waits,
        }
    }

    fn waited(&self, since: i64, now: i64) -> i64 {
        let long = |(from, to): &(i64, Option<i64>)| {
            let to = to.unwrap_or(now).min(now);
            to.saturating_sub(*from.max(&since)).max(0)
        };
        self.waits.iter().map(long).sum()
    }
}

/// One thread's amount, before it is known who is named.
struct Entry<'a> {
    of: &'a Of,
    state: &'a State,
    did: &'a Did,
    thread: Option<&'a Thread>,
    much: f64,
}

/// The largest by name, and the others together.
fn lines(
    mut all: Vec<Entry>,
    amount: fn(f64) -> String,
    about: fn(&Entry, &Thread) -> String,
) -> Vec<DayLine> {
    all.retain(|e| e.much > 0.);
    // One that is not known here cannot be opened.
    all.sort_by_key(|e| (e.thread.is_none(), Reverse(e.much.to_bits())));
    let known = all.iter().filter(|e| e.thread.is_some()).count();
    // The line of the others is not for one alone that has a name.
    let named = match all.len() == known && known == NAMED + 1 {
        true => known,
        false => known.min(NAMED),
    };
    let others = all.split_off(named);
    let rest: f64 = others.iter().map(|e| e.much).sum();
    let most = all.iter().map(|e| e.much).fold(rest, f64::max);
    let part = |much: f64| (much / most) as f32;
    let line = |e: &Entry| {
        let t = e.thread?;
        Some(DayLine {
            computer: e.of.computer.clone(),
            thread_id: t.id.0.clone(),
            title: t.title.clone(),
            about: about(e, t),
            amount: amount(e.much),
            part: part(e.much),
            needs_you: t.status == ThreadStatus::NeedsYou,
        })
    };
    let mut lines: Vec<_> = all.iter().filter_map(line).collect();
    if !others.is_empty() {
        let s = if others.len() == 1 { "" } else { "s" };
        lines.push(DayLine {
            computer: String::new(),
            thread_id: String::new(),
            title: format!("{} other{s}", others.len()),
            about: String::new(),
            amount: amount(rest),
            part: part(rest),
            needs_you: false,
        });
    }
    lines
}

fn project(s: &State, t: &Thread) -> Option<String> {
    let mut all = s.projects.iter();
    let p = all.find(|p| p.id == t.project_id && p.main_thread().is_some())?;
    Some(p.name.clone())
}

impl Inner {
    pub(crate) fn today(&self, now: i64) -> Today {
        let day = &self.day;
        let mut change = DefaultHasher::new();
        let (mut work, mut need_you) = (0, 0);
        let mut away = Vec::new();
        let mut all = Vec::new();
        let mut known = false;
        for of in &day.of {
            // It was removed meanwhile.
            if self.computers.get(&of.computer).is_none() {
                continue;
            }
            let state = self.state_of(&of.computer);
            let there = state.filter(|s| s.conn == Link::Online);
            if let Some(s) = there {
                of.computer.hash(&mut change);
                let works = workers::works_below(&s.threads);
                let busy = |t: &&Thread| t.status != ThreadStatus::Idle || shows(t, s, &works);
                let busy = s.threads.iter().filter(busy);
                busy.for_each(|t| (&t.id.0, t.status == ThreadStatus::NeedsYou).hash(&mut change));
            }
            // While it is asked again, what it said before stands.
            let (Some(s), Some(did)) = (state.filter(|_| of.asked).or(there), &of.did) else {
                if !of.asked {
                    let name = &of.name;
                    let why = state.and_then(|s| cannot(name, &s.conn, "count", "counted"));
                    let short = match of.why.is_empty() {
                        true => "is away",
                        false => &of.why,
                    };
                    away.push(why.unwrap_or_else(|| format!("{name} {short}: not counted")));
                }
                continue;
            };
            known = true;
            let works = workers::works_below(&s.threads);
            for t in s.threads.iter().filter(|t| shows(t, s, &works)) {
                match t.status == ThreadStatus::NeedsYou {
                    true => need_you += 1,
                    false => work += 1,
                }
            }
            all.extend(did.iter().map(|d| {
                let thread = s.threads.iter().find(|t| t.id.0 == d.thread);
                (of, s, d, thread)
            }));
        }
        let of = |much: &dyn Fn(&Did) -> f64| -> Vec<Entry> {
            let one = |&(of, state, did, thread): &(_, _, _, _)| Entry {
                of,
                state,
                did,
                thread,
                much: much(did),
            };
            all.iter().map(one).collect()
        };
        let costs = of(&|d| d.cost);
        // One that was answered at once was no wait.
        let waited = |d: &Did| Some(d.waited(day.since, now)).filter(|ms| *ms >= 1000);
        let waits = of(&|d| waited(d).unwrap_or(0) as f64);
        // The sum of nothing is -0.
        let sum = |all: &[Entry]| all.iter().map(|e| e.much).sum::<f64>() + 0.;
        Today {
            known,
            waiting: day.of.iter().any(|o| o.asked),
            work,
            need_you,
            spent: money(sum(&costs)),
            waited: span(sum(&waits) as i64),
            costs: lines(costs, money, |e, t| {
                let s = if e.did.turns == 1 { "" } else { "s" };
                let turns = format!("{} turn{s}", e.did.turns);
                project(e.state, t).map_or(turns.clone(), |p| format!("{p} · {turns}"))
            }),
            waits: lines(
                waits,
                |ms| span(ms as i64),
                |e, t| match t.status {
                    ThreadStatus::NeedsYou => e.state.asks_for(&t.id),
                    _ => project(e.state, t).unwrap_or_default(),
                },
            ),
            away,
            now: change.finish(),
        }
    }
}

impl Core {
    async fn day_of(&self, no: u64, computer: String, since: i64) {
        let answer = self.ask_one(&computer, &Request::Overview { since }).await;
        let did = match answer {
            Ok(Response::Overview(all)) => Ok(all.into_iter().map(Did::new).collect()),
            Ok(_) => Err("did not answer".to_owned()),
            Err(why) => Err(why.unwrap_or_else(|e| format!("could not say ({e})"))),
        };
        {
            let day = &mut lock(&self.inner).day;
            let mut its = day.of.iter_mut();
            let its = its.find(|o| o.computer == computer);
            let Some(of) = its.filter(|_| day.no == no) else {
                return;
            };
            of.asked = false;
            (of.did, of.why) = match did {
                Ok(did) => (Some(did), String::new()),
                Err(why) => (None, why),
            };
        }
        self.listener.changed();
    }
}

#[uniffi::export]
impl Core {
    /// Ask every paired computer about today. `today` has what is known so far; this ends when all
    /// have answered or were given up. Dropped, it stops waiting.
    pub async fn ask_today(&self) {
        let since = midnight(now_ms(), &|at| self.listener.offset(at));
        let (no, all) = {
            let mut me = lock(&self.inner);
            let mut old = std::mem::take(&mut me.day);
            if old.since != since {
                old.of.clear();
            }
            let list = me.computers.list.iter();
            let of = list.map(|c| {
                let computer = id_of(&c.pairing);
                let before = old.of.iter_mut().find(|o| o.computer == computer);
                Of {
                    computer,
                    name: c.name.clone(),
                    asked: true,
                    did: before.and_then(|o| o.did.take()),
                    why: String::new(),
                }
            });
            let of: Vec<_> = of.collect();
            let all: Vec<_> = of.iter().map(|o| o.computer.clone()).collect();
            let no = old.no + 1;
            me.day = Day { no, since, of };
            (no, all)
        };
        self.listener.changed();
        all_of(all.into_iter().map(|id| self.day_of(no, id, since))).await;
    }

    pub fn today(&self) -> Today {
        lock(&self.inner).today(now_ms())
    }
}
