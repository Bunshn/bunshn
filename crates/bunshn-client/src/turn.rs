//! How one turn reads in the chat: the agent's words, under each one line that says what was done
//! for it, and what stays when the turn folds. The same in every Bunshn app, which only draw it.

use std::collections::{HashMap, HashSet};

use crate::goals::time;
use crate::words::{Described, UNFINISHED, ended_verb, script_of};

/// How much of a turn is open by itself. The user can open or fold any turn or line in all three.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detail {
    ShowAll,
    Summarised,
    Minimal,
}

impl Detail {
    pub const ALL: [Detail; 3] = [Self::ShowAll, Self::Summarised, Self::Minimal];

    pub fn label(self) -> &'static str {
        match self {
            Self::ShowAll => "Show all",
            Self::Summarised => "Summarised",
            Self::Minimal => "Minimal",
        }
    }

    /// The line under the choice in Settings.
    pub fn about(self) -> &'static str {
        match self {
            Self::ShowAll => "Every step, always open.",
            Self::Summarised => {
                "What the agent says, with one line for its steps. Folds when the turn ends."
            }
            Self::Minimal => "Only the answer. Open the turn to see the work.",
        }
    }
}

/// What a step does, in the words of [`crate::words::describe`].
#[derive(Debug, Clone, Copy)]
pub struct Did<'a> {
    pub icon: &'a str,
    pub verb: &'static str,
    pub target: &'a str,
    pub scope: Option<&'a str>,
    pub added: usize,
    pub removed: usize,
}

impl<'a> From<&'a Described> for Did<'a> {
    fn from(d: &'a Described) -> Self {
        Self {
            icon: d.icon,
            verb: d.verb,
            target: &d.target,
            scope: d.scope.as_deref(),
            added: d.added,
            removed: d.removed,
        }
    }
}

/// Something that happened in a turn. The output names each by its place in [`Turn::events`].
#[derive(Debug, Clone, Copy)]
pub enum Event<'a> {
    /// Words of the agent: a message, a paragraph of one, or the one that still streams.
    Text,
    /// `ms`: how long it took, `None` while it goes on.
    Thought { ms: Option<i64> },
    /// A tool call. Leave out one that only a card shows, such as a wait on a sub-thread. A script
    /// of the agent and the calls in it ([`script_of`]) have a line of their own.
    Step {
        call: &'a str,
        did: Did<'a>,
        /// `None` until it has ended.
        ok: Option<bool>,
        exit: Option<i32>,
        ms: Option<i64>,
    },
    /// A permission: `allowed` is `None` while it waits for the user. `did` is what it is for.
    Approval {
        call: Option<&'a str>,
        did: Did<'a>,
        allowed: Option<bool>,
    },
    /// The agent's questions, and once answered the user's answers.
    Question { answered: bool },
    /// The row of a sub-thread or helper, in place of the step (`call`) that began it.
    Worker { call: Option<&'a str> },
    /// The agent's plan.
    Plan,
    /// Anything else with a row of its own that always shows: a message the user put in, a note,
    /// links, the changed files.
    Aside,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State<'a> {
    Working,
    /// `error` as in [`crate::words::error_text`]; `None` if it ended well.
    Over {
        error: Option<&'a str>,
    },
}

/// One turn, without the prompt that began it.
#[derive(Debug, Clone, Copy)]
pub struct Turn<'a> {
    /// In order.
    pub events: &'a [Event<'a>],
    pub state: State<'a>,
    /// No turn came after it.
    pub latest: bool,
    /// How long it took, if that is known.
    pub ms: Option<i64>,
}

/// A turn as the chat shows it, from top to bottom: `head`, `why`, then [`Layout::shown`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// The line that opens and folds the turn. Without one all of it shows.
    pub head: Option<Head>,
    /// Why the turn failed, in the words of the harness. Shows also when folded.
    pub why: Option<String>,
    /// All there is, also what a folded turn hides.
    pub items: Vec<Item>,
    /// Steps and thoughts that go on: the working line above the message box says them. Also a
    /// thought that ended last: it gets its place with what follows it.
    pub running: Vec<usize>,
    /// The permissions given for steps in `running`. Each is on the row of its step once that ends.
    pub allowed: Vec<usize>,
}

impl Layout {
    pub fn open(&self) -> bool {
        self.head.as_ref().is_none_or(|h| h.open)
    }

    /// The items to draw now.
    pub fn shown(&self) -> impl Iterator<Item = &Item> {
        let open = self.open();
        self.items.iter().filter(move |i| open || i.stays)
    }
}

/// "Worked for 6m 12s".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    pub text: String,
    /// The turn itself failed or was stopped: red.
    pub bad: bool,
    pub open: bool,
    /// It hides something, so it has an arrow.
    pub folds: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub is: Is,
    /// Also shows when the turn is folded.
    pub stays: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Is {
    /// `past`: grey, said along the way of a turn that is over.
    Text { event: usize, past: bool },
    /// Belongs to the texts right above it, if there are any.
    Line(Line),
    /// A worker, a question, a permission that waits, the plan or an aside. `approval`: the
    /// permission that was given for it.
    Card {
        event: usize,
        approval: Option<usize>,
    },
}

/// What was done, in one line that opens to its steps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub parts: Vec<Part>,
    /// Which line it is, however it grows: the event of the first step or thought in it, also of a
    /// step that still runs and so has no row. Keep under it whether the user opened the line, by a
    /// key of your own if your events can move.
    pub id: usize,
    /// Never empty. Of a script: its calls, then the script itself.
    pub rows: Vec<Row>,
    /// Whether it is open until the user says otherwise.
    pub open: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Looked,
    Changed,
    Ran,
    Other,
    /// Only in a line without any step.
    Thought,
}

/// How many lines an edit added and removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Lines {
    pub added: usize,
    pub removed: usize,
}

impl Lines {
    /// "+52", or "".
    pub fn plus(self) -> String {
        counted('+', self.added)
    }

    /// "\u{2212}3", or "".
    pub fn minus(self) -> String {
        counted('\u{2212}', self.removed)
    }
}

fn counted(sign: char, n: usize) -> String {
    match n {
        0 => String::new(),
        n => format!("{sign}{n}"),
    }
}

/// `retry.rs, 2 more +52 \u{2212}3`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub kind: Kind,
    pub icon: String,
    pub name: String,
    /// "2 more", or "".
    pub more: String,
    pub lines: Lines,
    /// Something in it failed or was denied, and `name` is that: red, and the last to be cut short.
    pub bad: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    Done,
    Failed,
    /// The user said no.
    Denied,
    /// The turn ended before it did.
    Unfinished,
}

impl How {
    pub fn bad(self) -> bool {
        matches!(self, Self::Failed | Self::Denied)
    }
}

/// One step or thought of an opened line. What is not there is "".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// What a tap opens.
    pub event: usize,
    /// The event of the user's word on it.
    pub approval: Option<usize>,
    /// The user allowed it: a shield.
    pub allowed: bool,
    pub kind: Kind,
    pub icon: String,
    pub name: String,
    /// Where it searched.
    pub scope: String,
    pub lines: Lines,
    /// It is about a file, which a line names without its folders.
    file: bool,
    /// "exit 101".
    pub exit: String,
    /// "18s"; "" under a second.
    pub time: String,
    pub how: How,
}

/// Lay out a turn.
///
/// `opened`: what the user made of it with its head, if anything. Forget that when the turn ends:
/// a finished turn folds, also one that was opened while it worked. What the user does after that
/// stays. Lines keep what the user made of them, by [`Line::id`].
///
/// The time is linear in the events, and every step allocates: keep the result until the turn or
/// the choice changes, and do not call this for each draw.
pub fn lay_out(turn: &Turn, detail: Detail, opened: Option<bool>) -> Layout {
    let waits = |e: &Event| {
        matches!(
            e,
            Event::Approval { allowed: None, .. } | Event::Question { answered: false }
        )
    };
    let over = match turn.state {
        // One that ended well and still asks goes on; an error is never hidden.
        State::Over { error }
            if error.is_some() || !(turn.latest && turn.events.iter().any(waits)) =>
        {
            Some(error)
        }
        _ => None,
    };
    let Gathered {
        blocks,
        running,
        allowed,
    } = gather(turn.events, over.is_some());
    let answer = over.and_then(|error| answer(&blocks, error.is_none()));
    let items = items(blocks, answer, over.is_some(), detail);
    let folds = items.iter().any(|i| !i.stays);
    Layout {
        head: head(turn, over, folds, detail, opened),
        why: over
            .flatten()
            .filter(|e| !matches!(*e, INTERRUPTED | UNFINISHED))
            .map(str::to_owned),
        items,
        running,
        allowed,
    }
}

const INTERRUPTED: &str = "interrupted";

/// `over`: the error of a turn that is over, if it has one.
fn head(
    turn: &Turn,
    over: Option<Option<&str>>,
    folds: bool,
    detail: Detail,
    opened: Option<bool>,
) -> Option<Head> {
    let bad = matches!(over, Some(Some(_)));
    let (word, open) = match over {
        None => ("Working", false),
        Some(None) => ("Worked", detail == Detail::ShowAll),
        Some(Some(error)) => {
            let word = match error {
                INTERRUPTED => "Stopped",
                UNFINISHED => "Unfinished",
                _ => "Failed",
            };
            let open = match detail {
                Detail::ShowAll => true,
                Detail::Summarised => turn.latest,
                Detail::Minimal => false,
            };
            (word, open)
        }
    };
    // While it works, only the smallest choice has something to open.
    let needed = bad || folds && (over.is_some() || detail == Detail::Minimal);
    let text = match (over, turn.ms) {
        (None, _) | (_, None) => word.to_owned(),
        (Some(None), Some(ms)) => format!("{word} for {}", time(ms.max(0))),
        (Some(Some(_)), Some(ms)) => format!("{word} after {}", time(ms.max(0))),
    };
    needed.then(|| Head {
        text,
        bad,
        open: opened.unwrap_or(open),
        folds,
    })
}

/// A row that shows as itself.
struct Card {
    event: usize,
    approval: Option<usize>,
    stays: bool,
    /// The words before it stay with it.
    asks: bool,
}

/// Texts in a row, what was done for them, and the cards that go below that. Or one script.
#[derive(Default)]
struct Block {
    /// The script itself. `rows` are its calls.
    script: Option<Row>,
    /// Thoughts from before the texts that no step followed, and no line above could take.
    lead: Vec<Row>,
    /// Thoughts that led to the texts. They are the first of `rows` in the end, but not under an
    /// answer.
    before: Vec<Row>,
    texts: Vec<usize>,
    /// The first in `rows`, or a step that still runs.
    first: Option<usize>,
    rows: Vec<Row>,
    cards: Vec<Card>,
    /// It has had a step, also one that still runs.
    worked: bool,
    /// What comes next stands below its cards.
    closed: bool,
}

impl Block {
    /// Only words so far.
    fn speaks(&self) -> bool {
        !self.worked && self.cards.is_empty()
    }

    fn add(&mut self, rows: impl IntoIterator<Item = Row>) {
        for row in rows {
            self.first.get_or_insert(row.event);
            self.rows.push(row);
        }
    }

    /// Put `before` in the line, over what is there.
    fn settle(&mut self) {
        if let Some(row) = self.before.first() {
            self.first = Some(row.event);
            self.rows.splice(0..0, self.before.drain(..));
        }
    }

    /// The step at `event` goes in here, once it has ended.
    fn work(&mut self, event: usize) {
        self.settle();
        self.worked = true;
        self.first.get_or_insert(event);
    }
}

struct Gathered {
    blocks: Vec<Block>,
    running: Vec<usize>,
    allowed: Vec<usize>,
}

/// What became of the permissions of a turn.
struct Permits {
    /// For each step or worker: the event of the user's word, and whether that was yes.
    of: Vec<Option<(usize, bool)>>,
    /// For each event: it is such a word, and shows with its step.
    told: Vec<bool>,
}

impl Permits {
    fn new(events: &[Event]) -> Self {
        let calls: HashMap<&str, usize> = (events.iter().enumerate())
            .filter_map(|(i, e)| match e {
                Event::Step { call, .. } | Event::Worker { call: Some(call) } => Some((*call, i)),
                _ => None,
            })
            .filter(|(call, _)| !call.is_empty())
            .collect();
        let mut out = Self {
            of: vec![None; events.len()],
            told: vec![false; events.len()],
        };
        for (i, e) in events.iter().enumerate() {
            let Event::Approval {
                call,
                allowed: Some(yes),
                ..
            } = e
            else {
                continue;
            };
            let its = match call {
                Some(call) => calls.get(call).copied(),
                None => i
                    .checked_sub(1)
                    .filter(|at| matches!(events[*at], Event::Step { .. } | Event::Worker { .. })),
            };
            if let Some(at) = its.filter(|at| out.of[*at].is_none()) {
                out.of[at] = Some((i, *yes));
                out.told[i] = true;
            }
        }
        out
    }
}

fn gather(events: &[Event], over: bool) -> Gathered {
    let permits = Permits::new(events);
    let (mut running, mut allowed) = (Vec::new(), Vec::new());
    let mut blocks = vec![Block::default()];
    let scripts: HashMap<&str, usize> = (events.iter().enumerate())
        .filter_map(|(i, e)| match e {
            Event::Step { call, .. } => script_of(call).filter(|s| !s.1).map(|s| (s.0, i)),
            _ => None,
        })
        .collect();
    // The blocks of those that have begun.
    let mut begun: HashMap<usize, usize> = HashMap::new();
    // Thoughts whose place is known with what follows them.
    let mut late: Vec<Row> = Vec::new();
    for (i, e) in events.iter().enumerate() {
        match *e {
            Event::Thought { ms: None } if !over => {
                running.push(i);
                continue;
            }
            Event::Thought { ms } => {
                late.push(thought(i, ms));
                continue;
            }
            _ if permits.told[i] => continue,
            _ => {}
        }
        let script = match e {
            Event::Step { call, .. } => script_of(call).and_then(|s| scripts.get(s.0)).copied(),
            _ => None,
        };
        if let (
            Some(whole),
            &Event::Step {
                did, ok, exit, ms, ..
            },
        ) = (script, e)
        {
            let at = *begun.entry(whole).or_insert_with(|| {
                let mut block = Block {
                    first: Some(whole),
                    worked: true,
                    closed: true,
                    ..Block::default()
                };
                block.add(late.drain(..));
                blocks.push(block);
                blocks.len() - 1
            });
            let word = permits.of[i];
            let how = match (ok, word) {
                (_, Some((_, false))) => How::Denied,
                (Some(true), _) => How::Done,
                (Some(false), _) => How::Failed,
                (None, _) if i != whole && !over => {
                    running.push(i);
                    allowed.extend(word.map(|(at, _)| at));
                    continue;
                }
                (None, _) => How::Unfinished,
            };
            let row = step(i, &did, how, word, exit, ms);
            match i == whole {
                true => blocks[at].script = Some(row),
                false => blocks[at].add([row]),
            }
            continue;
        }
        let last = &blocks[blocks.len() - 1];
        if last.closed || matches!(e, Event::Text) && !last.speaks() {
            blocks.push(Block::default());
        }
        let at = blocks.len() - 1;
        let block = &mut blocks[at];
        match *e {
            Event::Text => block.before.append(&mut late),
            _ => block.add(late.drain(..)),
        }
        let mut card = |approval, stays, asks| {
            block.cards.push(Card {
                event: i,
                approval,
                stays,
                asks,
            });
        };
        match *e {
            Event::Text => block.texts.push(i),
            // Placed above.
            Event::Thought { .. } => {}
            Event::Step {
                did, ok, exit, ms, ..
            } => {
                block.work(i);
                let word = permits.of[i];
                let how = match (ok, word) {
                    (_, Some((_, false))) => How::Denied,
                    (Some(true), _) => How::Done,
                    (Some(false), _) => How::Failed,
                    (None, _) if over => How::Unfinished,
                    (None, _) => {
                        running.push(i);
                        allowed.extend(word.map(|(at, _)| at));
                        continue;
                    }
                };
                block.add([step(i, &did, how, word, exit, ms)]);
            }
            Event::Approval { allowed: None, .. } => card(None, true, true),
            Event::Approval { did, allowed, .. } => {
                block.work(i);
                let yes = allowed == Some(true);
                let how = if yes { How::Done } else { How::Denied };
                let mut row = step(i, &did, how, None, None, None);
                row.allowed = yes;
                block.add([row]);
            }
            Event::Worker { .. } => card(permits.of[i].map(|(at, _)| at), true, false),
            Event::Plan => card(None, false, false),
            Event::Question { .. } => {
                card(None, true, true);
                block.closed = true;
            }
            Event::Aside => {
                card(None, true, false);
                block.closed = true;
            }
        }
    }
    if !over {
        running.extend(late.iter().map(|t| t.event));
        running.sort_unstable();
    } else if !late.is_empty() {
        if blocks[blocks.len() - 1].closed {
            blocks.push(Block::default());
        }
        let at = blocks.len() - 1;
        let block = &mut blocks[at];
        match block.speaks() {
            true => block.before.append(&mut late),
            false => block.add(late),
        }
    }
    settle(&mut blocks, over);
    Gathered {
        blocks,
        running,
        allowed,
    }
}

/// Give the thoughts that led to words without a step a line. While the turn works it is the one
/// under the words, where a step may follow. Then it is the one above, so that the answer has none.
fn settle(blocks: &mut [Block], over: bool) {
    for i in 0..blocks.len() {
        if !over {
            blocks[i].settle();
            continue;
        }
        let thoughts = std::mem::take(&mut blocks[i].before);
        match i.checked_sub(1).filter(|above| !blocks[*above].closed) {
            Some(above) => blocks[above].add(thoughts),
            None => blocks[i].lead = thoughts,
        }
    }
}

/// The block whose words are the answer: the last ones. Those of a turn that did not end `well`
/// only if it did nothing after them.
fn answer(blocks: &[Block], well: bool) -> Option<usize> {
    let last = blocks.iter().rposition(|b| !b.texts.is_empty())?;
    (well || !blocks[last..].iter().any(|b| b.worked)).then_some(last)
}

fn items(blocks: Vec<Block>, answer: Option<usize>, over: bool, detail: Detail) -> Vec<Item> {
    // From the end up: whether a card further down still wants the words before it.
    let mut wanted = false;
    let mut stay = vec![false; blocks.len()];
    for (i, b) in blocks.iter().enumerate().rev() {
        wanted |= b.cards.iter().any(|c| c.asks);
        if !b.texts.is_empty() {
            stay[i] = std::mem::take(&mut wanted) || answer == Some(i);
        }
    }
    let line = |first: Option<usize>, rows: Vec<Row>| {
        let id = first.filter(|_| !rows.is_empty())?;
        Some(Item {
            is: Is::Line(Line {
                parts: parts(&rows),
                id,
                rows,
                open: detail == Detail::ShowAll,
            }),
            stays: false,
        })
    };
    let mut out = Vec::new();
    for (i, b) in blocks.into_iter().enumerate() {
        if let Some(script) = b.script {
            out.push(Item {
                is: Is::Line(of_script(script, b.rows, detail)),
                stays: false,
            });
            continue;
        }
        out.extend(line(b.lead.first().map(|r| r.event), b.lead));
        out.extend(b.texts.into_iter().map(|event| Item {
            is: Is::Text {
                event,
                past: over && answer != Some(i),
            },
            stays: stay[i],
        }));
        out.extend(line(b.first, b.rows));
        out.extend(b.cards.into_iter().map(|c| Item {
            is: Is::Card {
                event: c.event,
                approval: c.approval,
            },
            stays: c.stays,
        }));
    }
    out
}

/// "Count the fixes, 12 calls in 48s".
fn of_script(mut script: Row, mut rows: Vec<Row>, detail: Detail) -> Line {
    let n = rows.iter().filter(|r| r.kind != Kind::Thought).count();
    let calls = if n == 1 { "call" } else { "calls" };
    let more = match (script.how, script.time.as_str()) {
        (How::Unfinished, _) if n == 0 => String::new(),
        (How::Unfinished, _) => format!("{n} {calls} so far"),
        (_, "") => format!("{n} {calls}"),
        (_, time) => format!("{n} {calls} in {time}"),
    };
    let part = Part {
        kind: Kind::Other,
        icon: script.icon.clone(),
        name: std::mem::replace(&mut script.name, "Script".to_owned()),
        more,
        lines: Lines::default(),
        bad: script.how.bad(),
    };
    let id = script.event;
    rows.push(script);
    Line {
        parts: vec![part],
        id,
        rows,
        open: detail == Detail::ShowAll,
    }
}

fn thought(event: usize, ms: Option<i64>) -> Row {
    Row {
        event,
        approval: None,
        allowed: false,
        kind: Kind::Thought,
        icon: "brain".to_owned(),
        name: "Thought".to_owned(),
        scope: String::new(),
        lines: Lines::default(),
        file: false,
        exit: String::new(),
        time: took(ms),
        how: How::Done,
    }
}

fn step(
    event: usize,
    did: &Did,
    how: How,
    word: Option<(usize, bool)>,
    exit: Option<i32>,
    ms: Option<i64>,
) -> Row {
    let kind = match did.icon {
        "file-text" | "search" | "globe" => Kind::Looked,
        "file-pen" => Kind::Changed,
        "terminal" => Kind::Ran,
        _ => Kind::Other,
    };
    // The icon says what was done, but not for the tools that share one.
    let verb = ended_verb(did.verb, !how.bad());
    let name = match (kind, did.target) {
        (_, target) if did.icon == "code" && !target.is_empty() => target.to_owned(),
        (_, "") => verb.to_owned(),
        (Kind::Other, target) if verb != "Used" => format!("{verb} {target}"),
        (_, target) => target.to_owned(),
    };
    Row {
        event,
        approval: word.map(|(at, _)| at),
        allowed: word.is_some_and(|(_, yes)| yes),
        kind,
        icon: match how {
            How::Failed => "circle-x",
            How::Denied => "ban",
            How::Done | How::Unfinished => did.icon,
        }
        .to_owned(),
        name,
        scope: did.scope.unwrap_or_default().to_owned(),
        // What did not end well changed nothing that is known.
        lines: match how {
            How::Done => Lines {
                added: did.added,
                removed: did.removed,
            },
            _ => Lines::default(),
        },
        file: matches!(did.icon, "file-text" | "file-pen"),
        exit: match (how, exit) {
            (How::Failed, Some(code)) => format!("exit {code}"),
            _ => String::new(),
        },
        time: took(ms),
        how,
    }
}

fn took(ms: Option<i64>) -> String {
    ms.filter(|ms| *ms >= 1000).map(time).unwrap_or_default()
}

/// The parts of a line, in the order they first happened.
fn parts(rows: &[Row]) -> Vec<Part> {
    let mut kinds: Vec<Kind> = Vec::new();
    for r in rows.iter().filter(|r| r.kind != Kind::Thought) {
        if !kinds.contains(&r.kind) {
            kinds.push(r.kind);
        }
    }
    if kinds.is_empty() {
        kinds.push(Kind::Thought);
    }
    let of = |kind: Kind| rows.iter().filter(move |r| r.kind == kind);
    kinds.into_iter().map(|k| part(k, of(k))).collect()
}

fn part<'a>(kind: Kind, rows: impl Iterator<Item = &'a Row> + Clone) -> Part {
    // The first to fail speaks for it, else the first; a file before what was searched for.
    let rank = |r: &&Row| (!r.how.bad(), !r.file);
    let first = rows.clone().min_by_key(rank);
    let names: HashSet<&str> = rows.clone().map(|r| r.name.as_str()).collect();
    let more = match names.len() {
        0 | 1 => String::new(),
        n => format!("{} more", n - 1),
    };
    let lines = rows.fold(Lines::default(), |sum, r| Lines {
        added: sum.added + r.lines.added,
        removed: sum.removed + r.lines.removed,
    });
    Part {
        kind,
        icon: first.map_or(String::new(), |r| r.icon.clone()),
        name: first.map_or(String::new(), |r| short(r).to_owned()),
        more,
        lines,
        bad: first.is_some_and(|r| r.how.bad()),
    }
}

/// A file without its folders.
fn short(r: &Row) -> &str {
    match r.name.rsplit(['/', '\\']).next() {
        Some(leaf) if r.file && !leaf.is_empty() => leaf,
        _ => &r.name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn did(verb: &'static str, target: &'static str) -> Did<'static> {
        let icon = match verb {
            "Read" => "file-text",
            "Searched" => "search",
            "Edited" => "file-pen",
            "Ran" => "terminal",
            _ => "wrench",
        };
        Did {
            icon,
            verb,
            target,
            scope: None,
            added: 0,
            removed: 0,
        }
    }

    fn step(verb: &'static str, target: &'static str, ok: Option<bool>) -> Event<'static> {
        Event::Step {
            call: target,
            did: did(verb, target),
            ok,
            exit: None,
            ms: None,
        }
    }

    fn done(verb: &'static str, target: &'static str) -> Event<'static> {
        step(verb, target, Some(true))
    }

    fn edit(target: &'static str, added: usize, removed: usize) -> Event<'static> {
        Event::Step {
            call: "",
            did: Did {
                added,
                removed,
                ..did("Edited", target)
            },
            ok: Some(true),
            exit: None,
            ms: None,
        }
    }

    fn ran(target: &'static str, exit: i32, secs: i64) -> Event<'static> {
        Event::Step {
            call: target,
            did: did("Ran", target),
            ok: Some(exit == 0),
            exit: Some(exit).filter(|e| *e != 0),
            ms: Some(secs * 1000),
        }
    }

    fn thought(secs: i64) -> Event<'static> {
        Event::Thought {
            ms: Some(secs * 1000),
        }
    }

    fn asked(target: &'static str, allowed: Option<bool>) -> Event<'static> {
        Event::Approval {
            call: Some(target),
            did: did("Ran", target),
            allowed,
        }
    }

    const WORKER: Event = Event::Worker { call: None };
    const WELL: State = State::Over { error: None };
    const STOPPED: State = State::Over {
        error: Some("interrupted"),
    };

    /// The turn of the design, without its prompt.
    fn of_the_design() -> Vec<Event<'static>> {
        vec![
            thought(4),
            Event::Text,
            done("Searched", "retry|backoff"),
            done("Read", "src/fetch.rs"),
            done("Read", "src/client.rs"),
            done("Read", "src/error.rs"),
            done("Searched", "fetch("),
            done("Read", "Cargo.toml"),
            done("Read", "README.md"),
            thought(12),
            Event::Text, // 10
            WORKER,
            edit("src/retry.rs", 42, 0),
            edit("src/fetch.rs", 9, 3),
            edit("src/lib.rs", 1, 0),
            ran("cargo test -p shop", 101, 18),
            thought(6),
            Event::Text, // 17
            done("Read", "tests/fetch.rs"),
            done("Searched", "expect_calls"),
            done("Read", "src/testing.rs"),
            edit("tests/fetch.rs", 6, 2),
            edit("src/fetch.rs", 2, 1),
            thought(3),
            Event::Text, // 24
            ran("cargo test --features net", 0, 34),
            asked("cargo test --features net", Some(true)),
            edit("CHANGELOG.md", 1, 0),
            Event::Text, // 28
            Event::Aside,
        ]
    }

    fn turn<'a>(events: &'a [Event<'a>], state: State<'a>) -> Turn<'a> {
        Turn {
            events,
            state,
            latest: true,
            ms: Some(125_000),
        }
    }

    fn join(words: &[&str]) -> String {
        let words: Vec<_> = words.iter().filter(|w| !w.is_empty()).copied().collect();
        words.join(" ")
    }

    /// What is on the screen, a line for each thing.
    fn drawn(l: &Layout) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(h) = &l.head {
            let arrow = match (h.folds, h.open) {
                (false, _) => "",
                (true, true) => "v",
                (true, false) => ">",
            };
            out.push(join(&[if h.bad { "!" } else { "" }, &h.text, arrow]));
        }
        out.extend(l.why.clone());
        for item in l.shown() {
            match &item.is {
                Is::Text { event, past } => {
                    out.push(format!("{} {event}", if *past { "past" } else { "say" }));
                }
                Is::Card { event, .. } => out.push(format!("card {event}")),
                Is::Line(line) => {
                    let part = |p: &Part| {
                        let bad = if p.bad { "!" } else { "" };
                        join(&[
                            bad,
                            &p.icon,
                            &p.name,
                            &p.more,
                            &p.lines.plus(),
                            &p.lines.minus(),
                        ])
                    };
                    let parts: Vec<_> = line.parts.iter().map(part).collect();
                    out.push(format!("- {}", parts.join(" | ")));
                    for r in line.rows.iter().filter(|_| line.open) {
                        let bad = if r.how.bad() { "!" } else { "" };
                        let shield = if r.allowed { "allowed" } else { "" };
                        let (plus, minus) = (r.lines.plus(), r.lines.minus());
                        let words = [
                            bad, &r.icon, &r.name, &r.scope, shield, &plus, &minus, &r.exit,
                            &r.time,
                        ];
                        out.push(format!("  {}", join(&words)));
                    }
                }
            }
        }
        out
    }

    fn draw(t: &Turn, detail: Detail) -> Vec<String> {
        drawn(&lay_out(t, detail, None))
    }

    /// Every event is in the opened turn, once, whatever is chosen.
    fn nothing_is_lost(t: &Turn) {
        for detail in Detail::ALL {
            let l = lay_out(t, detail, Some(true));
            assert!(l.open());
            let mut all = [l.running.clone(), l.allowed.clone()].concat();
            for item in l.shown() {
                match &item.is {
                    Is::Text { event, .. } => all.push(*event),
                    Is::Card { event, approval } => {
                        all.push(*event);
                        all.extend(*approval);
                    }
                    Is::Line(line) => {
                        assert!(!line.parts.is_empty() && !line.rows.is_empty());
                        for r in &line.rows {
                            all.push(r.event);
                            all.extend(r.approval);
                        }
                    }
                }
            }
            all.sort_unstable();
            assert_eq!(all, (0..t.events.len()).collect::<Vec<_>>(), "{detail:?}");
        }
    }

    #[test]
    fn the_finished_turn_of_the_design() {
        let events = of_the_design();
        let t = Turn {
            ms: Some(372_000),
            ..turn(&events, WELL)
        };
        nothing_is_lost(&t);
        // No word of the step that failed: the turn did not.
        let folded = ["Worked for 6m 12s >", "card 11", "say 28", "card 29"];
        assert_eq!(draw(&t, Detail::Summarised), folded);
        assert_eq!(draw(&t, Detail::Minimal), folded);
        let opened = [
            "Worked for 6m 12s v",
            "past 1",
            "- file-text fetch.rs 6 more",
            "past 10",
            "- file-pen retry.rs 2 more +52 \u{2212}3 | ! circle-x cargo test -p shop",
            "card 11",
            "past 17",
            "- file-text fetch.rs 2 more | file-pen fetch.rs 1 more +8 \u{2212}3",
            "past 24",
            "- terminal cargo test --features net | file-pen CHANGELOG.md +1",
            "say 28",
            "card 29",
        ];
        for detail in [Detail::Summarised, Detail::Minimal] {
            assert_eq!(drawn(&lay_out(&t, detail, Some(true))), opened);
        }
        let all = draw(&t, Detail::ShowAll);
        let lines: Vec<_> = all.iter().filter(|l| !l.starts_with("  ")).collect();
        assert_eq!(lines, opened.iter().collect::<Vec<_>>());
        assert_eq!(
            all[13..18],
            [
                "  brain Thought 12s",
                "  file-pen src/retry.rs +42",
                "  file-pen src/fetch.rs +9 \u{2212}3",
                "  file-pen src/lib.rs +1",
                "  ! circle-x cargo test -p shop exit 101 18s",
            ]
        );
        assert!(all.contains(&"  terminal cargo test --features net allowed 34s".to_owned()));
        assert_eq!(drawn(&lay_out(&t, Detail::ShowAll, Some(false))), folded);
    }

    #[test]
    fn the_turn_of_the_design_while_it_works() {
        let mut events = of_the_design();
        events.truncate(20);
        events.push(step("Read", "src/testing.rs", None));
        let t = turn(&events, State::Working);
        nothing_is_lost(&t);
        let short = [
            "say 1",
            "- file-text fetch.rs 6 more",
            "say 10",
            "- file-pen retry.rs 2 more +52 \u{2212}3 | ! circle-x cargo test -p shop",
            "card 11",
            "say 17",
            // The step that runs is not in it.
            "- file-text fetch.rs 1 more",
        ];
        assert_eq!(draw(&t, Detail::Summarised), short);
        assert_eq!(draw(&t, Detail::Minimal), ["Working >", "card 11"]);
        let opened = drawn(&lay_out(&t, Detail::Minimal, Some(true)));
        assert_eq!(opened[0], "Working v");
        assert_eq!(opened[1..], short);
        let all = draw(&t, Detail::ShowAll);
        let lines: Vec<_> = all.iter().filter(|l| !l.starts_with("  ")).collect();
        assert_eq!(lines, short.iter().collect::<Vec<_>>());
        assert_eq!(lay_out(&t, Detail::ShowAll, None).running, [20]);
    }

    #[test]
    fn a_turn_without_a_word() {
        let mut events = vec![
            done("Read", "a.rs"),
            done("Read", "b.rs"),
            done("Read", "a.rs"),
            edit("c.rs", 0, 0),
            done("Fetched the", "thing"),
        ];
        let line = "- file-text a.rs 1 more | file-pen c.rs | wrench Fetched the thing";
        let t = turn(&events, State::Working);
        nothing_is_lost(&t);
        assert_eq!(draw(&t, Detail::Summarised), [line]);
        assert_eq!(draw(&t, Detail::ShowAll).len(), 6);
        assert_eq!(draw(&t, Detail::Minimal), ["Working >"]);
        let t = turn(&events, WELL);
        assert_eq!(draw(&t, Detail::Summarised), ["Worked for 2m 05s >"]);
        assert_eq!(draw(&t, Detail::Minimal), ["Worked for 2m 05s >"]);
        assert_eq!(
            draw(&t, Detail::ShowAll)[..2],
            ["Worked for 2m 05s v", line]
        );
        // With only an answer there is nothing to open.
        events = vec![Event::Text];
        for detail in Detail::ALL {
            assert_eq!(draw(&turn(&events, WELL), detail), ["say 0"]);
        }
    }

    #[test]
    fn a_script_has_a_line_of_its_own() {
        const S: &str = "bunshn-script-a";
        const ONE: &str = "bunshn-script-a/1";
        const TWO: &str = "bunshn-script-a/2";
        let whole = |ok, secs: i64| Event::Step {
            call: S,
            did: Did {
                icon: "code",
                ..did("Ran script", "Count the fixes")
            },
            ok,
            exit: None,
            ms: ok.map(|_| secs * 1000),
        };
        let part = |call, ok| Event::Step {
            call,
            did: did("Ran", "git log"),
            ok,
            exit: None,
            ms: None,
        };
        let mut events = vec![
            Event::Text,
            done("Read", "a.rs"),
            thought(3),
            whole(None, 0),
            part(ONE, Some(true)),
            part(TWO, None),
            Event::Approval {
                call: Some(TWO),
                did: did("Ran", "git log"),
                allowed: None,
            },
        ];
        let first = [whole(None, 0), part(TWO, None), events[6].clone()];
        let first = draw(&turn(&first, State::Working), Detail::Summarised);
        assert_eq!(first, ["- code Count the fixes", "card 2"]);
        // While it works, its line is there, and what it waits for is a card.
        let t = turn(&events, State::Working);
        let now = [
            "say 0",
            "- file-text a.rs",
            "- code Count the fixes 1 call so far",
            "card 6",
        ];
        assert_eq!(draw(&t, Detail::Summarised), now);
        assert_eq!(lay_out(&t, Detail::Summarised, None).running, [5]);
        nothing_is_lost(&t);

        events[3] = whole(Some(true), 48);
        events[5] = part(TWO, Some(false));
        events[6] = Event::Approval {
            call: Some(TWO),
            did: did("Ran", "git log"),
            allowed: Some(false),
        };
        // Not in it: what the agent did itself, also meanwhile.
        events.insert(5, done("Read", "b.rs"));
        events.push(Event::Text);
        let t = turn(&events, WELL);
        nothing_is_lost(&t);
        assert_eq!(
            draw(&t, Detail::ShowAll)[1..],
            [
                "past 0",
                "- file-text a.rs",
                "  file-text a.rs",
                "- code Count the fixes 2 calls in 48s",
                "  brain Thought 3s",
                "  terminal git log",
                "  ! ban git log",
                "  code Script 48s",
                "- file-text b.rs",
                "  file-text b.rs",
                "say 8",
            ]
        );
        assert_eq!(
            draw(&t, Detail::Summarised),
            ["Worked for 2m 05s >", "say 8"]
        );
        // An app asks again for one line, with its rows as they stand there, and for one row.
        let again = [thought(3), part(ONE, Some(true)), whole(Some(true), 48)];
        let t = turn(&again, WELL);
        let all = drawn(&lay_out(&t, Detail::Summarised, Some(true)));
        assert_eq!(all[1..], ["- code Count the fixes 1 call in 48s"]);
        let alone = [part(ONE, Some(true))];
        let all = draw(&turn(&alone, WELL), Detail::ShowAll);
        assert_eq!(all[1..], ["- terminal git log", "  terminal git log"]);
    }

    #[test]
    fn what_failed_is_named_first() {
        let events = [
            Event::Text,
            done("Ran", "cargo build"),
            step("Edited", "src/a.rs", Some(false)),
            ran("cargo test", 1, 0),
            edit("src/b.rs", 5, 1),
            Event::Text,
        ];
        let line = "- ! circle-x cargo test 1 more | ! circle-x a.rs 1 more +5 \u{2212}1";
        let t = turn(&events, State::Working);
        nothing_is_lost(&t);
        assert_eq!(draw(&t, Detail::Summarised), ["say 0", line, "say 5"]);
        assert_eq!(draw(&t, Detail::Minimal), ["Working >"]);
        assert_eq!(
            draw(&t, Detail::ShowAll),
            [
                "say 0",
                line,
                "  terminal cargo build",
                "  ! circle-x src/a.rs",
                "  ! circle-x cargo test exit 1",
                "  file-pen src/b.rs +5 \u{2212}1",
                "say 5",
            ]
        );
        let folded = ["Worked for 2m 05s >", "say 5"];
        let t = turn(&events, WELL);
        assert_eq!(draw(&t, Detail::Summarised), folded);
        assert_eq!(draw(&t, Detail::Minimal), folded);
        assert_eq!(draw(&t, Detail::ShowAll)[2], line);
    }

    #[test]
    fn allowed_and_denied() {
        let events = [
            Event::Text,
            ran("make", 0, 2),
            asked("make", Some(true)),
            // The harness gives no result for what was denied.
            step("Ran", "rm x", None),
            asked("rm x", Some(false)),
            // One that no step was listed for.
            asked("curl y", Some(false)),
            Event::Text,
        ];
        let line = "- ! ban rm x 2 more";
        for state in [State::Working, WELL] {
            let t = turn(&events, state);
            nothing_is_lost(&t);
            let l = drawn(&lay_out(&t, Detail::Summarised, Some(true)));
            assert!(l.contains(&line.to_owned()), "{l:?}");
            let all = draw(&t, Detail::ShowAll);
            let rows: Vec<_> = all.iter().filter(|l| l.starts_with("  ")).collect();
            assert_eq!(
                rows,
                [
                    "  terminal make allowed 2s",
                    "  ! ban rm x",
                    "  ! ban curl y"
                ]
            );
        }
        let t = turn(&events, WELL);
        for detail in [Detail::Summarised, Detail::Minimal] {
            assert_eq!(draw(&t, detail), ["Worked for 2m 05s >", "say 6"]);
        }
        // Without a call it is about the step right before it.
        let word = Event::Approval {
            call: None,
            did: did("Ran", "make"),
            allowed: Some(true),
        };
        let events = [ran("make", 0, 2), word];
        let t = turn(&events, State::Working);
        nothing_is_lost(&t);
        assert_eq!(
            draw(&t, Detail::ShowAll),
            ["- terminal make", "  terminal make allowed 2s"]
        );
    }

    #[test]
    fn a_worker_in_the_middle() {
        let events = [
            Event::Text,
            done("Read", "a.rs"),
            Event::Worker { call: Some("w") },
            asked("w", Some(true)),
            done("Read", "b.rs"),
            Event::Text,
        ];
        let t = turn(&events, State::Working);
        nothing_is_lost(&t);
        // It does not cut the line in two.
        let short = ["say 0", "- file-text a.rs 1 more", "card 2", "say 5"];
        assert_eq!(draw(&t, Detail::Summarised), short);
        assert_eq!(draw(&t, Detail::Minimal), ["Working >", "card 2"]);
        assert_eq!(draw(&t, Detail::ShowAll).len(), 6);
        let folded = ["Worked for 2m 05s >", "card 2", "say 5"];
        let t = turn(&events, WELL);
        assert_eq!(draw(&t, Detail::Summarised), folded);
        assert_eq!(draw(&t, Detail::Minimal), folded);
        assert_eq!(draw(&t, Detail::ShowAll).len(), 7);
    }

    #[test]
    fn a_stopped_turn() {
        let events = [
            Event::Text,
            done("Read", "a.rs"),
            step("Ran", "sleep 9", None),
        ];
        let t = turn(&events, STOPPED);
        nothing_is_lost(&t);
        let line = "- file-text a.rs | terminal sleep 9";
        let open = ["! Stopped after 2m 05s v", "past 0", line];
        assert_eq!(draw(&t, Detail::Summarised), open);
        assert_eq!(draw(&t, Detail::ShowAll)[..3], open);
        let folded = ["! Stopped after 2m 05s >"];
        assert_eq!(draw(&t, Detail::Minimal), folded);
        // Until the next one starts.
        let old = Turn { latest: false, ..t };
        assert_eq!(draw(&old, Detail::Summarised), folded);
        assert_eq!(draw(&old, Detail::ShowAll)[..3], open);
        // The words it was stopped in are the last there are.
        let events = [done("Read", "a.rs"), Event::Text];
        let t = turn(&events, STOPPED);
        assert_eq!(
            draw(&t, Detail::Minimal),
            ["! Stopped after 2m 05s >", "say 1"]
        );
    }

    #[test]
    fn a_failed_turn_says_why() {
        let events = [Event::Text, done("Read", "a.rs")];
        let failed = |error| State::Over { error: Some(error) };
        let t = turn(&events, failed("no credit"));
        nothing_is_lost(&t);
        let folded = ["! Failed after 2m 05s >", "no credit"];
        assert_eq!(draw(&t, Detail::Minimal), folded);
        for detail in [Detail::ShowAll, Detail::Summarised] {
            let l = draw(&t, detail);
            assert_eq!(l[..2], ["! Failed after 2m 05s v", "no credit"]);
            assert_eq!(l[2], "past 0");
        }
        let t = turn(&events, failed(UNFINISHED));
        assert_eq!(draw(&t, Detail::Minimal), ["! Unfinished after 2m 05s >"]);
        // Also when nothing came of it at all.
        let t = Turn {
            ms: None,
            ..turn(&[], failed("no credit"))
        };
        for detail in Detail::ALL {
            assert_eq!(draw(&t, detail), ["! Failed", "no credit"]);
        }
    }

    #[test]
    fn a_turn_that_waits_for_the_user() {
        let mut events = vec![
            Event::Text,
            done("Read", "a.rs"),
            Event::Text,
            step("Ran", "make", None),
            asked("make", None),
        ];
        let short = ["say 0", "- file-text a.rs", "say 2", "card 4"];
        // Also if the thread does not count as working.
        for state in [State::Working, WELL] {
            let t = turn(&events, state);
            nothing_is_lost(&t);
            assert_eq!(draw(&t, Detail::Summarised), short);
            assert_eq!(draw(&t, Detail::ShowAll).len(), 5);
            assert_eq!(draw(&t, Detail::Minimal), ["Working >", "say 2", "card 4"]);
        }
        // Questions stay with their answers, and the words before them.
        events.truncate(3);
        events.push(Event::Question { answered: false });
        let t = turn(&events, State::Working);
        assert_eq!(draw(&t, Detail::Minimal), ["Working >", "say 2", "card 3"]);
        events[3] = Event::Question { answered: true };
        events.extend([done("Read", "b.rs"), Event::Text]);
        let t = turn(&events, WELL);
        nothing_is_lost(&t);
        let folded = ["Worked for 2m 05s >", "past 2", "card 3", "say 5"];
        assert_eq!(draw(&t, Detail::Minimal), folded);
        assert_eq!(draw(&t, Detail::Summarised), folded);
        // What came after the answer is under it.
        let l = drawn(&lay_out(&t, Detail::Summarised, Some(true)));
        assert_eq!(l[3..], ["past 2", "card 3", "- file-text b.rs", "say 5"]);
    }

    #[test]
    fn what_the_user_puts_in_cuts_the_work() {
        let events = [
            Event::Text,
            done("Read", "a.rs"),
            Event::Aside,
            done("Read", "b.rs"),
            Event::Plan,
        ];
        let t = turn(&events, State::Working);
        nothing_is_lost(&t);
        assert_eq!(
            draw(&t, Detail::Summarised),
            [
                "say 0",
                "- file-text a.rs",
                "card 2",
                "- file-text b.rs",
                "card 4"
            ]
        );
        assert_eq!(draw(&t, Detail::Minimal), ["Working >", "card 2"]);
    }

    #[test]
    fn the_answer_stays_with_all_its_paragraphs_and_what_follows() {
        let events = [
            Event::Text,
            done("Read", "a.rs"),
            Event::Text,
            thought(2),
            Event::Text,
            done("Updated", "the plan"),
        ];
        let t = turn(&events, WELL);
        nothing_is_lost(&t);
        let folded = ["Worked for 2m 05s >", "say 2", "say 4"];
        assert_eq!(draw(&t, Detail::Summarised), folded);
    }

    #[test]
    fn a_thought_is_found_wherever_it_was() {
        // Before the first words, with no step after it.
        let events = [thought(2), Event::Text];
        let t = turn(&events, WELL);
        nothing_is_lost(&t);
        assert_eq!(
            draw(&t, Detail::ShowAll),
            [
                "Worked for 2m 05s v",
                "- brain Thought",
                "  brain Thought 2s",
                "say 1"
            ]
        );
        // Before the answer: with the steps above it.
        let events = [done("Read", "a.rs"), thought(2), Event::Text];
        let t = turn(&events, WELL);
        nothing_is_lost(&t);
        assert_eq!(draw(&t, Detail::ShowAll)[3], "  brain Thought 2s");
        // Between anything else.
        let kinds = [
            Event::Text,
            done("Read", "a.rs"),
            WORKER,
            Event::Aside,
            Event::Question { answered: true },
            thought(1),
            Event::Thought { ms: None },
        ];
        for a in kinds {
            for b in kinds {
                for c in kinds {
                    let events = [thought(1), a, thought(1), b, thought(1), c, thought(1)];
                    nothing_is_lost(&turn(&events, State::Working));
                    nothing_is_lost(&turn(&events, WELL));
                }
            }
        }
    }

    /// The events in the opened turn from top to bottom, and the id and rows of each line.
    fn places(l: &Layout) -> (Vec<usize>, Vec<(usize, Vec<usize>)>) {
        let (mut all, mut lines) = (Vec::new(), Vec::new());
        for item in &l.items {
            match &item.is {
                Is::Text { event, .. } | Is::Card { event, .. } => all.push(*event),
                Is::Line(line) => {
                    let rows: Vec<_> = line.rows.iter().map(|r| r.event).collect();
                    all.extend(&rows);
                    lines.push((line.id, rows));
                }
            }
        }
        (all, lines)
    }

    /// `new` has all of `old`, in the same order.
    fn grew(old: &[usize], new: &[usize]) -> bool {
        let mut new = new.iter();
        old.iter().all(|o| new.any(|n| n == o))
    }

    /// While a turn works, nothing in it moves and every line keeps its id.
    fn only_grows(events: &[Event]) {
        let at = |n: usize| lay_out(&turn(&events[..n], State::Working), Detail::ShowAll, None);
        for n in 0..events.len() {
            let ((old, lines), (new, now)) = (places(&at(n)), places(&at(n + 1)));
            assert!(grew(&old, &new), "{old:?} {new:?} {events:?}");
            for (id, rows) in &lines {
                let same = now.iter().find(|(i, _)| i == id);
                let same = same.unwrap_or_else(|| panic!("line {id} went: {events:?}"));
                assert!(grew(rows, &same.1));
            }
            let mut ids: Vec<_> = now.iter().map(|(id, _)| id).collect();
            ids.sort_unstable();
            ids.dedup();
            assert_eq!(ids.len(), now.len());
        }
    }

    #[test]
    fn a_line_keeps_its_id_when_a_later_step_ends_first() {
        let line = |events: &[Event]| {
            let l = lay_out(&turn(events, State::Working), Detail::Summarised, None);
            places(&l).1
        };
        let b = done("Read", "b.rs");
        let runs = [Event::Text, step("Read", "a.rs", None), b];
        let ended = [Event::Text, done("Read", "a.rs"), b];
        assert_eq!(line(&runs), [(1, vec![2])]);
        assert_eq!(line(&ended), [(1, vec![1, 2])]);
        let t = turn(&ended, WELL);
        let over = lay_out(&t, Detail::Summarised, None);
        assert_eq!(places(&over).1, [(1, vec![1, 2])]);
    }

    #[test]
    fn a_thought_does_not_move_while_the_turn_works() {
        let mut events = vec![Event::Text, done("Read", "a.rs"), thought(2)];
        // Until something follows it, it has no place yet.
        let l = lay_out(&turn(&events, State::Working), Detail::ShowAll, None);
        assert_eq!((places(&l).0, l.running), (vec![0, 1], vec![2]));
        events.push(Event::Text);
        let t = turn(&events, State::Working);
        assert_eq!(places(&lay_out(&t, Detail::ShowAll, None)).0, [0, 1, 3, 2]);
        // The answer has no line under it.
        let t = turn(&events, WELL);
        assert_eq!(places(&lay_out(&t, Detail::ShowAll, None)).0, [0, 1, 2, 3]);
        only_grows(&of_the_design());
        let kinds = [
            Event::Text,
            done("Read", "a.rs"),
            step("Read", "b.rs", None),
            WORKER,
            Event::Aside,
            Event::Question { answered: true },
            thought(1),
        ];
        for a in kinds {
            for b in kinds {
                for c in kinds {
                    for d in kinds {
                        only_grows(&[a, b, c, d]);
                        only_grows(&[thought(1), a, thought(1), b, thought(1), c, d]);
                    }
                }
            }
        }
    }

    #[test]
    fn the_error_wins_over_an_open_question() {
        let events = [
            Event::Text,
            done("Read", "a.rs"),
            Event::Question { answered: false },
        ];
        let error = Some("no credit");
        let t = turn(&events, State::Over { error });
        nothing_is_lost(&t);
        let head = "! Failed after 2m 05s >";
        assert_eq!(
            draw(&t, Detail::Minimal),
            [head, "no credit", "past 0", "card 2"]
        );
        for detail in [Detail::ShowAll, Detail::Summarised] {
            let l = draw(&t, detail);
            assert_eq!(l[..2], ["! Failed after 2m 05s v", "no credit"]);
            assert_eq!(l.last().unwrap(), "card 2");
        }
        let t = turn(&events, STOPPED);
        assert_eq!(draw(&t, Detail::Minimal)[0], "! Stopped after 2m 05s >");
    }

    #[test]
    fn an_allowed_step_that_runs_is_not_lost() {
        let mut events = [
            Event::Text,
            step("Ran", "make", None),
            asked("make", Some(true)),
        ];
        let t = turn(&events, State::Working);
        nothing_is_lost(&t);
        let l = lay_out(&t, Detail::Summarised, None);
        assert_eq!((l.running, l.allowed), (vec![1], vec![2]));
        events[1] = ran("make", 0, 2);
        let t = turn(&events, State::Working);
        nothing_is_lost(&t);
        assert!(lay_out(&t, Detail::Summarised, None).allowed.is_empty());
    }

    #[test]
    fn a_turn_opened_while_it_works_folds_when_it_ends() {
        let events = [done("Read", "a.rs"), Event::Text];
        let working = turn(&events, State::Working);
        assert!(lay_out(&working, Detail::Minimal, Some(true)).open());
        // The app has forgotten the choice, as `lay_out` says.
        for detail in [Detail::Summarised, Detail::Minimal] {
            let ended = lay_out(&turn(&events, WELL), detail, None);
            assert_eq!(drawn(&ended), ["Worked for 2m 05s >", "say 1"]);
        }
    }
}
