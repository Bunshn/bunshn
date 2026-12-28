//! The places that agents show the user, start or write on: cards in the chat, and a strip over the
//! message box for the last one. Nothing opens by itself unless the user wants that (the app's
//! settings).

use bunshn_client::asks::turn_goes_on;
use bunshn_client::words::{
    BEING_WRITTEN, own_tool, scratch_page, shorten, shown_place, written_place,
};
use bunshn_protocol::{EphemeralEvent, ShownPlace, ThreadId, TurnId, TurnInfo};

use crate::chat::{Item, changes};
use crate::log::{Log, Row, step};
use crate::model::State;
use crate::model::relative;
use crate::runs::CommandIs;
use crate::{Core, Inner, lock};

/// Where a card or the strip leads.
#[derive(uniffi::Enum, Debug, Clone, PartialEq)]
pub enum Spot {
    /// For `Core::file`.
    File {
        path: String,
        line: Option<u32>,
    },
    /// What a turn changed, at one of its files. `title` is "Turn 3".
    Change {
        turn_id: String,
        title: String,
        path: Option<String>,
    },
    Page {
        id: i64,
    },
    Command {
        run: u64,
    },
}

/// The strip: "Claude shows you a change", and which.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Pointing {
    /// Goes up with each place.
    pub nth: u32,
    pub says: String,
    pub what: String,
    pub spot: Spot,
    /// The user was looking at the chat when it came.
    pub live: bool,
}

/// What a finished step leads to.
#[derive(Debug, Clone, PartialEq)]
pub enum Lead {
    /// A page that it wrote on.
    Page(i64),
    /// A command that it started.
    Run { id: u64 },
    /// What it showed. The turn is not known here: "".
    Shown(ShownPlace),
}

impl Lead {
    pub fn new(name: &str, input: &str, output: &str, root: &str) -> Option<Self> {
        let nowhere = TurnId(String::new());
        match own_tool(name)? {
            "show" => shown_place(name, input, root, Some(&nowhere)).map(Self::Shown),
            "run_command" => Some(Self::Run {
                id: run_id(output)?,
            }),
            "scratchpad_write" | "scratchpad_edit" => {
                scratch_page(name, input, Some(output)).map(|(id, _)| Self::Page(id))
            }
            _ => None,
        }
    }

    /// The command that it started.
    pub fn started(&self) -> Option<u64> {
        match self {
            Self::Run { id } => Some(*id),
            _ => None,
        }
    }

    fn page(&self) -> Option<i64> {
        match self {
            Self::Page(id) | Self::Shown(ShownPlace::Page(id)) => Some(*id),
            _ => None,
        }
    }

    fn run(&self) -> Option<u64> {
        match self {
            Self::Run { id } | Self::Shown(ShownPlace::Run(id)) => Some(*id),
            _ => None,
        }
    }
}

/// The number of a command, in what `run_command` returns: "Command 7 runs, …".
fn run_id(output: &str) -> Option<u64> {
    let (_, rest) = output.split_once("Command ")?;
    rest.split(' ').next()?.parse().ok()
}

/// As much of what a step returned as its card needs, for the phone's storage.
pub fn kept_output(name: &str, input: &str, output: &str) -> Option<String> {
    match Lead::new(name, input, output, "")? {
        Lead::Run { id } => Some(format!("Command {id} ")),
        Lead::Page(id) => Some(format!("{{\"page\":{id}}}")),
        Lead::Shown(_) => None,
    }
}

/// The last place an agent showed.
pub struct Pointed {
    thread: ThreadId,
    place: ShownPlace,
    nth: u32,
    /// Whether the user was looking, once there was something to open.
    live: Option<bool>,
}

fn leads(log: &Log) -> impl Iterator<Item = &Lead> {
    log.rows.iter().filter_map(|r| match r {
        Row::Step(s) => s.lead.as_deref(),
        _ => None,
    })
}

impl State {
    /// A thread writes this document now: a file, whatever its line, or a page.
    pub fn being_written(&self, by: &ThreadId, place: &ShownPlace) -> bool {
        let Some((t, log)) = self.thread(by).zip(self.logs.get(by)) else {
            return false;
        };
        let root = self.place(by).root();
        let same = |p: ShownPlace| match (&p, place) {
            (ShownPlace::File { path: a, .. }, ShownPlace::File { path: b, .. }) => {
                relative(a, root) == relative(b, root)
            }
            _ => p == *place,
        };
        let mut steps = log.rows[log.latest()..].iter().filter_map(step);
        turn_goes_on(t.status, log.asks.iter().map(|a| &*a.tool_name))
            && steps.any(|s| {
                let its = written_place(&s.name, &s.input, root);
                s.ok != Some(false) && its.is_some_and(same)
            })
    }

    /// The card of a place; `None` if there is nothing to open any more. `turn`: the one it is in.
    fn place_card(&self, lead: &Lead, turn: Option<(usize, &TurnInfo)>, on: bool) -> Option<Item> {
        let id = &self.open_thread()?.id;
        let place = match lead {
            Lead::Page(page) => Some(ShownPlace::Page(*page)),
            Lead::Shown(place) => Some(place.clone()),
            Lead::Run { .. } => None,
        };
        let written = place.is_some_and(|p| self.being_written(id, &p));
        let card = |spot, title, line: String, is| Item::Place {
            spot,
            title,
            line: match written {
                true => BEING_WRITTEN.to_owned(),
                false => line,
            },
            is,
            written,
        };
        let plain = CommandIs::Ended;
        if let Lead::Shown(ShownPlace::Run(run)) = lead {
            let run = *run;
            let spot = Spot::Command { run };
            return Some(match self.commands.about(id, run, self.place(id).root()) {
                Ok(c) if on => card(spot, c.title, c.line, c.is),
                Ok(c) if c.is == CommandIs::Running => {
                    card(spot, c.title, "Was running".to_owned(), plain)
                }
                Ok(c) => card(spot, c.title, c.line, c.is),
                Err(true) => return None,
                Err(false) => card(spot, format!("Command {run}"), "Command".to_owned(), plain),
            });
        }
        if let Some(id_of) = lead.page() {
            let spot = Spot::Page { id: id_of };
            return Some(match self.pads.about(&self.top(id), id_of) {
                Ok((title, _, 0)) => card(spot, title, "Scratchpad".to_owned(), plain),
                Ok((title, done, all)) => {
                    let line = format!("Scratchpad \u{b7} {done} of {all} tasks done");
                    card(spot, title, line, plain)
                }
                Err(true) => return None,
                Err(false) => card(
                    spot,
                    format!("Page {id_of}"),
                    "Scratchpad".to_owned(),
                    plain,
                ),
            });
        }
        match lead {
            Lead::Shown(ShownPlace::File { path, line }) => {
                let spot = Spot::File {
                    path: path.clone(),
                    line: *line,
                };
                let line = line.map_or("File".to_owned(), |n| format!("Line {n}"));
                Some(card(spot, path.clone(), line, plain))
            }
            // Without a file of its own, the card of the turn's changes is the same.
            Lead::Shown(ShownPlace::Diff { path, .. }) => {
                let path = path.clone()?;
                let (n, turn) = turn.filter(|(_, t)| changes(t))?;
                let spot = Spot::Change {
                    turn_id: turn.turn_id.0.clone(),
                    title: format!("Turn {n}"),
                    path: Some(path.clone()),
                };
                Some(card(spot, path, "Change".to_owned(), plain))
            }
            _ => None,
        }
    }

    /// The cards of the places that `leads` name in a turn, each place once.
    pub fn places(
        &self,
        leads: &[&Lead],
        turn: Option<(usize, &TurnInfo)>,
        online: bool,
    ) -> Vec<Item> {
        let mut out: Vec<Item> = Vec::new();
        let started: Vec<_> = leads.iter().filter_map(|l| l.started()).collect();
        // One that was started here has a row of its own.
        let own = |l: &&&Lead| l.run().is_none_or(|run| !started.contains(&run));
        for lead in leads.iter().filter(own) {
            let spot = |i: &Item| match i {
                Item::Place { spot, .. } => Some(spot.clone()),
                _ => None,
            };
            if let Some(card) = self.place_card(lead, turn, online)
                && !out.iter().any(|i| spot(i) == spot(&card))
            {
                out.push(card);
            }
        }
        out
    }

    /// The open chat has a card for this command.
    pub fn shows_run(&self, thread: &ThreadId, run: u64) -> bool {
        let log = self.log().filter(|_| self.is_open(thread));
        log.is_some_and(|log| leads(log).any(|l| l.run() == Some(run)))
    }

    /// What the agent of a thread is called.
    pub fn agent_of(&self, id: &ThreadId) -> &'static str {
        self.thread(id).map_or("The agent", |t| t.provider.agent())
    }

    /// Where the place that was shown last is: `None` while it is not known, `Some(None)` if it is
    /// not there.
    fn spot(&self, p: &Pointed) -> Option<Option<(Spot, String)>> {
        let root = self.place(&p.thread).root();
        match &p.place {
            ShownPlace::File { path, line } => {
                let path = shorten(path, root).replace('\\', "/");
                let what = match line {
                    Some(n) => format!("{path}, line {n}"),
                    None => path.clone(),
                };
                let line = *line;
                Some(Some((Spot::File { path, line }, what)))
            }
            ShownPlace::Diff { turn_id, path } => {
                let turns = &self.log()?.turns;
                let n = turns.iter().position(|t| t.turn_id == *turn_id)?;
                if turns[n].has_checkpoint && turns[n].files_changed == 0 {
                    return Some(None);
                }
                changes(&turns[n]).then_some(())?;
                let title = format!("Turn {}", n + 1);
                let what = path.clone().unwrap_or_else(|| title.clone());
                let spot = Spot::Change {
                    turn_id: turn_id.0.clone(),
                    title,
                    path: path.clone(),
                };
                Some(Some((spot, what)))
            }
            ShownPlace::Page(id) => match self.pads.about(&self.top(&p.thread), *id) {
                Ok((title, ..)) => Some(Some((Spot::Page { id: *id }, title))),
                Err(gone) => gone.then_some(None),
            },
            ShownPlace::Run(run) => match self.commands.about(&p.thread, *run, root) {
                Ok(c) => Some(Some((Spot::Command { run: *run }, c.title))),
                Err(gone) => gone.then_some(None),
            },
        }
    }
}

impl Inner {
    /// An agent shows a place. True if its chat is open: in another one nothing is said of it.
    pub(crate) fn place_shown(&mut self, e: &EphemeralEvent) -> Option<bool> {
        let EphemeralEvent::Shown { thread_id, place } = e else {
            return None;
        };
        let open = self.state.is_open(thread_id);
        if open {
            self.pointed += 1;
            self.state.pointed = Some(Pointed {
                thread: thread_id.clone(),
                place: place.clone(),
                nth: self.pointed,
                live: None,
            });
        }
        Some(open)
    }

    /// Ask for what the cards and the strip of the open chat say, and see if what was shown is
    /// there by now.
    pub(crate) fn see_places(&mut self) {
        let Some(id) = self.state.open_thread().map(|t| t.id.clone()) else {
            self.state.pointed = None;
            return;
        };
        self.state.pointed.take_if(|p| p.thread != id);
        let shown = self.state.pointed.as_ref().map(|p| &p.place);
        let log = self.state.shown_log();
        let any = |its: fn(&Lead) -> bool| log.is_some_and(|log| leads(log).any(its));
        let pages = matches!(shown, Some(ShownPlace::Page(_)))
            || any(|l| l.page().is_some())
            || log.is_some_and(|log| self.state.reports_page(log));
        if pages {
            let top = self.state.top(&id);
            self.ask_pad(&top);
        }
        // The working line counts them.
        self.ask_runs_once(&id);
        let Some(p) = &self.state.pointed else {
            return;
        };
        if p.live.is_none() {
            let spot = self.state.spot(p);
            let looking = self.looking;
            match (spot, &mut self.state.pointed) {
                (Some(Some(_)), Some(p)) => p.live = Some(looking),
                (Some(None), pointed) => *pointed = None,
                _ => {}
            }
        }
    }
}

#[uniffi::export]
impl Core {
    /// The place that the agent of the open chat showed last, until `point_away`.
    pub fn pointed(&self) -> Option<Pointing> {
        let me = lock(&self.inner);
        let p = me.state.pointed.as_ref()?;
        let live = p.live.filter(|_| me.state.is_open(&p.thread))?;
        let (spot, what) = me.state.spot(p)??;
        let kind = match &spot {
            Spot::File { .. } => "a file",
            Spot::Change { .. } => "a change",
            Spot::Page { .. } => "a page",
            Spot::Command { .. } => "a command",
        };
        Some(Pointing {
            nth: p.nth,
            says: format!("{} shows you {kind}", me.state.agent_of(&p.thread)),
            what,
            spot,
            live,
        })
    }

    /// The user has opened what was shown, or does not want to.
    pub fn point_away(&self, nth: u32) {
        let mut me = lock(&self.inner);
        me.state.pointed.take_if(|p| p.nth == nth);
        drop(me);
        self.listener.changed();
    }

    /// Under the card of a command that runs: its time goes on.
    pub fn command_line(&self, run: u64) -> Option<String> {
        let me = lock(&self.inner);
        let id = &me.state.open_thread()?.id;
        let c = me.state.commands.about(id, run, "").ok()?;
        (me.online() && c.is == CommandIs::Running).then_some(c.line)
    }
}
