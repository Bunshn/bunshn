//! The commands that the agent of a thread runs, and the desktop's terminal, to read: what they
//! wrote for a terminal of another width, as lines that the phone wraps. The phone types nothing in
//! them and does not answer what programs ask their terminal; it can stop a command.

use std::time::Instant;

use alacritty_terminal::{
    event::VoidListener,
    grid::Dimensions as _,
    index::{Column, Line as Row},
    term::{
        Config, Term, TermMode,
        cell::{Cell, Flags, LineLength as _},
        test::TermSize,
    },
    vte::ansi::{Color, NamedColor, Processor, Rgb},
};
use bunshn_client::words::shorten_cmd;
use bunshn_protocol::{
    EphemeralEvent, ProtoError, Request, Response, Run, RunOp, TerminalOf, ThreadId,
};

use crate::model::State;
use crate::{Core, CoreError, Inner, Link, Pending, failed, lock, now_ms};

/// The desktop's terminal, among the numbers of the commands.
const TERMINAL: u64 = 0;
/// The most lines that can be scrolled back to.
const HISTORY: usize = 2000;
/// A line that never ends is cut here, as the phone lays a line out whole.
const LONGEST: usize = 2000;
/// The most characters without a width of their own, such as accents, on one place.
const MARKS: usize = 8;
/// After this many bytes that may be such characters, the terminal is cleared of those over `MARKS`.
const SWEEP: usize = 256 * 1024;
/// The most of an unfinished synchronized update that is held back.
const HELD: usize = 64 * 1024;
/// The most outputs that are kept of commands that are not looked at.
const KEPT: usize = 3;
/// The largest terminal that is believed.
const LARGEST: (u16, u16) = (500, 300);

#[derive(uniffi::Record, Debug, Clone, PartialEq, Default)]
pub struct CommandList {
    /// The computer has said which there are.
    pub known: bool,
    pub running: u32,
    /// The newest that runs first, then the desktop's terminal, then the newest that ended.
    pub list: Vec<Command>,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Command {
    /// 0 is the desktop's terminal.
    pub run: u64,
    pub title: String,
    /// "Running · 12 min", "Ended with exit code 1".
    pub line: String,
    pub is: CommandIs,
    /// When what is shown of it was last known to be all (Unix milliseconds); `None` while it is
    /// followed, and without any output.
    pub seen_at: Option<i64>,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum CommandIs {
    Running,
    /// By itself, without an error, or because it was stopped.
    Ended,
    Failed,
    /// The desktop's terminal: to read only.
    Terminal,
}

/// What a command wrote.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Output {
    /// For the next `Core::output`.
    pub version: u32,
    /// `None` before it is here.
    pub lines: Option<Vec<Line>>,
    /// A program that draws the whole screen: its lines do not wrap.
    pub screen: bool,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Line {
    /// Stays the same while more is written.
    pub key: u64,
    pub text: String,
    pub inks: Vec<Ink>,
}

/// How a stretch of a line looks, where it is not plain. `start` and `end` count UTF-16 units;
/// colours are 0xRRGGBB.
#[derive(uniffi::Record, Debug, Clone, Copy, PartialEq, Default)]
pub struct Ink {
    pub start: u32,
    pub end: u32,
    pub colour: Option<u32>,
    pub behind: Option<u32>,
    pub faint: bool,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

/// The colours of the app, 0xRRGGBB.
#[derive(uniffi::Record, Debug, Clone, Copy, PartialEq)]
pub struct Colours {
    pub dark: bool,
    pub text: u32,
    pub back: u32,
    pub cursor: u32,
}

/// As in the desktop's `TermPalette`: Catppuccin's, dark and light.
#[rustfmt::skip]
const ANSI: [[u32; 16]; 2] = [
    [
        0x45475a, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xbac2de,
        0x585b70, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xa6adc8,
    ],
    [
        0x5c5f77, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0xacb0be,
        0x6c6f85, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0xbcc0cc,
    ],
];

/// A terminal as wide as the one that the program writes for.
struct Screen {
    term: Term<VoidListener>,
    parser: Processor,
    /// Where the next output starts in all of it.
    end: u64,
    /// The lines that went out of the history.
    dropped: u64,
    /// The bytes since the last sweep that are no ASCII: of its plain screen, and of the one for
    /// programs that draw all of it. Only the one in use can be swept.
    wide: [usize; 2],
    /// Everything it writes comes here. If not, `seen_at` is when that ended.
    live: bool,
    seen_at: i64,
}

fn size(cols: u16, rows: u16) -> TermSize {
    let (most_cols, most_rows) = LARGEST;
    TermSize::new(
        cols.clamp(2, most_cols).into(),
        rows.clamp(1, most_rows).into(),
    )
}

impl Screen {
    /// From the end of the output, which was written for this size.
    fn new(size: TermSize, output: &[u8], end: u64) -> Self {
        let config = Config {
            // A slice of `feed` never fills it.
            scrolling_history: 2 * HISTORY,
            ..Config::default()
        };
        let mut screen = Self {
            term: Term::new(config, &size, VoidListener),
            parser: Processor::new(),
            end: end.saturating_sub(output.len() as u64),
            dropped: 0,
            wide: [0; 2],
            live: true,
            seen_at: 0,
        };
        screen.feed(screen.end, output);
        screen
    }

    /// Add output that starts at `offset`; what is already here is skipped. False if some is missing
    /// before it.
    fn feed(&mut self, offset: u64, data: &[u8]) -> bool {
        if offset > self.end {
            return false;
        }
        let new = data.get((self.end - offset) as usize..).unwrap_or_default();
        self.end += new.len() as u64;
        // A line takes a byte or more, so what goes out of the history is counted.
        for part in new.chunks(HISTORY) {
            self.parser.advance(&mut self.term, part);
            if self.parser.sync_bytes_count() > HELD {
                self.parser.stop_sync(&mut self.term);
            }
            self.trim();
            let wide = part.iter().filter(|b| !b.is_ascii()).count();
            self.wide = self.wide.map(|n| n + wide);
            if self.wide[usize::from(self.whole())] > SWEEP {
                self.sweep();
            }
        }
        true
    }

    fn trim(&mut self) {
        let over = self.term.history_size().saturating_sub(HISTORY);
        if over > 0 {
            self.dropped += over as u64;
            self.term.grid_mut().update_history(HISTORY);
            self.term.grid_mut().update_history(2 * HISTORY);
        }
    }

    /// The terminal keeps as many marks in a cell as a program writes.
    fn sweep(&mut self) {
        self.wide[usize::from(self.whole())] = 0;
        let grid = self.term.grid_mut();
        for row in -(grid.history_size() as i32)..grid.screen_lines() as i32 {
            for col in 0..grid.columns() {
                let cell = &mut grid[Row(row)][Column(col)];
                if cell.zerowidth().is_some_and(|z| z.len() > MARKS) {
                    unburden(cell);
                }
            }
        }
    }

    /// Until when an unfinished synchronized update is held back.
    fn held(&self) -> Option<Instant> {
        self.parser.sync_timeout().sync_timeout()
    }

    /// Show what there is of it.
    fn release(&mut self) {
        self.parser.stop_sync(&mut self.term);
        self.trim();
    }

    /// This screen, with what the computer sent of it. When that goes on where this one ends, the
    /// lines keep their keys.
    fn renew(old: Option<Self>, size: TermSize, output: &[u8], end: u64) -> Self {
        let start = end.saturating_sub(output.len() as u64);
        let same = |s: &Self| {
            let now = (s.term.columns(), s.term.screen_lines());
            now == (size.columns, size.screen_lines) && (start..=end).contains(&s.end)
        };
        match old.filter(same) {
            Some(mut s) => {
                s.feed(start, output);
                s.live = true;
                s
            }
            None => Self::new(size, output, end),
        }
    }

    fn whole(&self) -> bool {
        self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    /// Its lines, those that the terminal had to break as one. The cursor shows while the program
    /// `runs`.
    fn lines(&self, look: &Colours, runs: bool) -> Vec<Line> {
        let grid = self.term.grid();
        let top = -(grid.history_size() as i32);
        let length = |row: i32| grid[Row(row)].line_length().0;
        let cursor = grid.cursor.point;
        let cursor = (cursor.line.0, cursor.column.0);
        let cursor = (runs && self.term.mode().contains(TermMode::SHOW_CURSOR)).then_some(cursor);
        let mut last = grid.screen_lines() as i32 - 1;
        while last >= top && length(last) == 0 && cursor.is_none_or(|(row, _)| row < last) {
            last -= 1;
        }
        let mut out: Vec<Line> = Vec::new();
        let (mut goes_on, mut units) = (false, 0);
        for row in top..=last {
            if !goes_on {
                units = 0;
                out.push(Line {
                    key: self.dropped + (row - top) as u64,
                    text: String::new(),
                    inks: Vec::new(),
                });
            }
            let Some(line) = out.last_mut() else {
                break;
            };
            let here = cursor.filter(|(at, _)| *at == row).map(|(_, col)| col);
            let cells = &grid[Row(row)];
            let len = here.map_or(0, |col| col + 1).max(length(row));
            for col in 0..len.min(cells.len()) {
                let cell = &cells[Column(col)];
                let spacers = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
                if cell.flags.intersects(spacers) {
                    continue;
                }
                let mut ink = self.ink(cell.fg, cell.bg, cell.flags, look);
                if here == Some(col) {
                    (ink.colour, ink.behind) = (Some(look.back), Some(look.cursor));
                }
                let hidden = cell.flags.contains(Flags::HIDDEN) || cell.c.is_control();
                let from = units;
                // Whatever it holds, a line gets no longer than `LONGEST` and one row.
                let most = if line.text.len() < LONGEST { MARKS } else { 0 };
                let more = cell.zerowidth().unwrap_or_default().iter().take(most);
                for c in std::iter::once(&cell.c).chain(more) {
                    let c = if hidden { ' ' } else { *c };
                    units += c.len_utf16() as u32;
                    line.text.push(c);
                }
                if ink == Ink::default() {
                    continue;
                }
                ink = Ink {
                    start: from,
                    end: units,
                    ..ink
                };
                match line.inks.last_mut() {
                    Some(last) if last.end == from && same(last, &ink) => last.end = units,
                    _ => line.inks.push(ink),
                }
            }
            let wraps = cells[Column(cells.len() - 1)]
                .flags
                .contains(Flags::WRAPLINE);
            goes_on = wraps && !self.whole() && line.text.len() < LONGEST;
        }
        out
    }

    fn ink(&self, fg: Color, bg: Color, flags: Flags, look: &Colours) -> Ink {
        let mut colour = self.colour(fg, look);
        let mut behind = self.colour(bg, look);
        if flags.contains(Flags::INVERSE) {
            let was = colour.unwrap_or(look.text);
            colour = Some(behind.unwrap_or(look.back));
            behind = Some(was);
        }
        let dim = matches!(fg, Color::Named(n) if n as usize >= NamedColor::DimBlack as usize
            && n != NamedColor::BrightForeground);
        Ink {
            colour,
            behind,
            faint: dim || flags.contains(Flags::DIM),
            bold: flags.contains(Flags::BOLD),
            italic: flags.contains(Flags::ITALIC),
            underline: flags.intersects(Flags::ALL_UNDERLINES),
            ..Ink::default()
        }
    }

    /// `None` is the app's own.
    fn colour(&self, c: Color, look: &Colours) -> Option<u32> {
        let set = self.term.colors();
        let rgb = |c: Rgb| u32::from(c.r) << 16 | u32::from(c.g) << 8 | u32::from(c.b);
        let ansi = &ANSI[usize::from(!look.dark)];
        match c {
            Color::Spec(c) => Some(rgb(c)),
            Color::Indexed(i) => Some(set[i as usize].map_or_else(|| indexed(i, ansi), rgb)),
            Color::Named(n) => {
                let i = n as usize;
                let dim = i.wrapping_sub(NamedColor::DimBlack as usize);
                set[n]
                    .map(rgb)
                    .or_else(|| ansi.get(i).copied())
                    .or_else(|| ansi[..8].get(dim).copied())
            }
        }
    }
}

/// Leave the first `MARKS` marks in a cell.
fn unburden(cell: &mut Cell) {
    let marks = cell.zerowidth().unwrap_or_default();
    let marks: Vec<char> = marks.iter().take(MARKS).copied().collect();
    let (link, line) = (cell.hyperlink(), cell.underline_color());
    cell.extra = None;
    for c in marks {
        cell.push_zerowidth(c);
    }
    cell.set_hyperlink(link);
    cell.set_underline_color(line);
}

/// They differ only in where they are.
fn same(a: &Ink, b: &Ink) -> bool {
    let (start, end) = (b.start, b.end);
    Ink { start, end, ..*a } == *b
}

/// Of the 256 colours: the theme's 16, a cube, and greys.
fn indexed(i: u8, ansi: &[u32; 16]) -> u32 {
    let i = u32::from(i);
    match i {
        0..16 => ansi[i as usize],
        16..232 => {
            let level = |v: u32| if v == 0 { 0 } else { 55 + 40 * v };
            let i = i - 16;
            level(i / 36) << 16 | level(i / 6 % 6) << 8 | level(i % 6)
        }
        _ => (8 + 10 * (i - 232)) * 0x010101,
    }
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Shell {
    #[default]
    Closed,
    Open,
    /// While it is looked at.
    Ended,
}

/// The commands of one thread, and what was seen of their output.
#[derive(Default)]
pub struct Commands {
    of: Option<ThreadId>,
    runs: Option<Vec<Run>>,
    /// This connection was asked for them, for the cards of the chat.
    asked: bool,
    shell: Shell,
    /// They are on screen, and of them this one, if there is any.
    looking: bool,
    at: Option<u64>,
    /// The last one that was looked at is the last.
    screens: Vec<(u64, Screen)>,
    /// Goes up with what `Core::output` shows; those who wait for that are dropped then.
    version: u32,
    waiting: Vec<smol::channel::Sender<()>>,
}

impl Commands {
    /// The terminals whose output the phone wants: the one on screen, and until there is one the
    /// desktop's, which shows that it was opened.
    pub fn follows(&self) -> Vec<TerminalOf> {
        let Some(thread) = self.of.as_ref().filter(|_| self.looking) else {
            return Vec::new();
        };
        let mut runs: Vec<_> = self.at.into_iter().collect();
        if self.shell != Shell::Open && !runs.contains(&TERMINAL) {
            runs.push(TERMINAL);
        }
        let of = |run| TerminalOf {
            thread_id: thread.clone(),
            run: (run != TERMINAL).then_some(run),
        };
        runs.into_iter().map(of).collect()
    }

    fn drew(&mut self) {
        self.version += 1;
        self.waiting.clear();
    }

    fn is(&mut self, thread: &ThreadId) {
        if self.of.as_ref() != Some(thread) {
            *self = Self {
                of: Some(thread.clone()),
                version: self.version + 1,
                ..Self::default()
            };
        }
    }

    fn screen(&mut self, run: u64) -> Option<&mut Screen> {
        let mut all = self.screens.iter_mut();
        all.find(|(id, _)| *id == run).map(|(_, s)| s)
    }

    /// Nothing comes any more.
    pub fn pause(&mut self) {
        for (_, s) in self.screens.iter_mut().filter(|(_, s)| s.live) {
            s.live = false;
            s.seen_at = now_ms();
        }
        self.drew();
    }

    /// The desktop's terminal, and the commands that are listed.
    fn tidy(&mut self) {
        let (runs, shell) = (self.runs.as_deref().unwrap_or_default(), self.shell);
        self.screens.retain(|(id, _)| match *id {
            TERMINAL => shell != Shell::Closed,
            id => runs.iter().any(|r| r.id == id),
        });
        let over = self.screens.len().saturating_sub(KEPT);
        self.screens.drain(..over);
    }

    /// A script that the user just started, which may not have been told of yet.
    pub fn started(&mut self, thread: &ThreadId, run: Run) {
        if self.of.as_ref() == Some(thread)
            && let Some(runs) = &mut self.runs
            && !runs.iter().any(|r| r.id == run.id)
        {
            runs.push(run);
            self.drew();
        }
    }

    pub fn listed(&mut self, thread: &ThreadId, reply: Result<Response, ProtoError>) {
        if let Ok(Response::Runs(runs)) = reply
            && self.of.as_ref() == Some(thread)
        {
            self.runs = Some(runs);
            self.tidy();
            self.drew();
        }
    }

    pub fn opened(&mut self, thread: &ThreadId, run: u64, reply: Result<Response, ProtoError>) {
        if self.of.as_ref() != Some(thread) {
            return;
        }
        match reply {
            Ok(Response::RunOpened {
                scrollback,
                end,
                cols,
                rows,
            }) => {
                if run == TERMINAL {
                    self.shell = Shell::Open;
                }
                let at = self.screens.iter().position(|(id, _)| *id == run);
                let old = at.map(|at| self.screens.remove(at).1);
                let mut screen = Screen::renew(old, size(cols, rows), &scrollback, end);
                // The user may look at another one by now.
                screen.live = self.looking && self.at == Some(run);
                screen.seen_at = now_ms();
                self.screens.push((run, screen));
            }
            // There is none, or not any more.
            _ if run == TERMINAL => self.shell = Shell::Closed,
            _ => {
                if let Some(runs) = &mut self.runs {
                    runs.retain(|r| r.id != run);
                }
            }
        }
        self.tidy();
        self.drew();
    }

    fn list(&self, root: &str) -> CommandList {
        let runs = self.runs.as_deref().unwrap_or_default();
        let seen_at = |run| {
            let screen = self.screens.iter().find(|(id, _)| *id == run);
            screen.filter(|(_, s)| !s.live).map(|(_, s)| s.seen_at)
        };
        let command = |r: &Run| Command {
            seen_at: seen_at(r.id),
            ..told(r, root)
        };
        let (on, over): (Vec<_>, Vec<_>) = runs.iter().rev().partition(|r| r.ended_at.is_none());
        let mut list: Vec<_> = on.iter().map(|r| command(r)).collect();
        if self.shell != Shell::Closed {
            let ended = self.shell == Shell::Ended;
            list.push(Command {
                run: TERMINAL,
                title: "Desktop terminal".to_owned(),
                line: if ended { "Ended" } else { "Read only" }.to_owned(),
                is: CommandIs::Terminal,
                seen_at: seen_at(TERMINAL),
            });
        }
        list.extend(over.iter().map(|r| command(r)));
        CommandList {
            known: self.runs.is_some(),
            running: on.len() as u32,
            list,
        }
    }

    /// The commands of `thread`, as far as they are known.
    pub fn of(&self, thread: &ThreadId) -> &[Run] {
        let its = self.runs.as_deref();
        its.filter(|_| self.of.as_ref() == Some(thread))
            .unwrap_or_default()
    }

    /// A command of `thread`, for its card in the chat; else whether it is known not to be there.
    pub fn about(&self, thread: &ThreadId, run: u64, root: &str) -> Result<Command, bool> {
        let runs = self
            .runs
            .as_ref()
            .filter(|_| self.of.as_ref() == Some(thread));
        let run = runs.ok_or(false)?.iter().find(|r| r.id == run);
        let run = run.ok_or(true)?;
        let mut c = told(run, root);
        if c.is == CommandIs::Running {
            let last: String = run.last_line.trim().chars().take(200).collect();
            if !last.is_empty() {
                c.line += &format!(" \u{b7} {last}");
            }
        }
        Ok(c)
    }

    fn on_screen(&mut self) -> Option<&mut Screen> {
        self.screen(self.at?)
    }

    fn held(&mut self) -> Option<Instant> {
        self.on_screen()?.held()
    }

    fn release(&mut self) {
        if let Some(s) = self.on_screen() {
            s.release();
            self.drew();
        }
    }

    /// The most marks in one cell of what is on screen.
    #[cfg(test)]
    pub fn most_marks(&mut self) -> usize {
        let Some(s) = self.on_screen() else { return 0 };
        let cells = s.term.grid().display_iter();
        let marks = cells.map(|c| c.cell.zerowidth().map_or(0, <[char]>::len));
        marks.max().unwrap_or(0)
    }

    fn draw(&self, look: &Colours) -> Output {
        let screen = self.screens.iter().find(|(id, _)| Some(*id) == self.at);
        let runs = match self.at {
            Some(TERMINAL) => self.shell == Shell::Open,
            at => {
                let mut runs = self.runs.iter().flatten();
                runs.any(|r| Some(r.id) == at && r.ended_at.is_none())
            }
        };
        Output {
            version: self.version,
            lines: screen.map(|(_, s)| s.lines(look, runs && s.live)),
            screen: screen.is_some_and(|(_, s)| s.whole()),
        }
    }
}

/// A command in one line, as its thread's folder at `root` sees it.
pub fn title(command: &str, root: &str) -> String {
    let title = shorten_cmd(command, root);
    let mut lines = title.trim().lines();
    let mut title: String = lines.next().unwrap_or_default().chars().take(200).collect();
    if lines.next().is_some() {
        title += " \u{2026}";
    }
    title
}

fn told(r: &Run, root: &str) -> Command {
    let (is, line) = match (r.ended_at, r.code) {
        (None, _) => (CommandIs::Running, running(now_ms() - r.started_at)),
        (_, None) => (CommandIs::Ended, "Stopped".to_owned()),
        (_, Some(0)) => (CommandIs::Ended, "Ended with exit code 0".to_owned()),
        (_, Some(n)) => (CommandIs::Failed, format!("Ended with exit code {n}")),
    };
    Command {
        run: r.id,
        title: title(&r.command, root),
        line,
        is,
        seen_at: None,
    }
}

/// "Running · 2 h 5 min", in whole minutes.
fn running(ms: i64) -> String {
    let min = ms / 60_000;
    let time = match (min / 60, min % 60) {
        (0, 0) => return "Running".to_owned(),
        (0, min) => format!("{min} min"),
        (h, min) if h < 24 => format!("{h} h {min} min"),
        (h, _) => format!("{} d {} h", h / 24, h % 24),
    };
    format!("Running \u{b7} {time}")
}

impl State {
    fn command_list(&self, thread: &ThreadId) -> CommandList {
        let c = &self.commands;
        if c.of.as_ref() != Some(thread) {
            return CommandList::default();
        }
        let t = self.thread(thread);
        let project = t.and_then(|t| self.projects.iter().find(|p| p.id == t.project_id));
        let root = project.and_then(|p| p.folders.first());
        c.list(root.map_or("", |r| r))
    }
}

impl Inner {
    fn ask_runs(&mut self, thread_id: &ThreadId) {
        if self.state.conn == Link::Online {
            let thread_id = thread_id.clone();
            let req = Request::GetRuns {
                thread_id: thread_id.clone(),
            };
            self.request(req, Pending::Runs(thread_id));
        }
    }

    /// Ask for what a command has written until now. What it writes from then on has to be followed
    /// already.
    fn ask_output(&mut self, run: u64) {
        let c = &self.state.commands;
        let Some(thread) = c.of.clone().filter(|_| self.state.conn == Link::Online) else {
            return;
        };
        let asked = |p: &Pending| matches!(p, Pending::Output(t, r) if *t == thread && *r == run);
        if self.pending.values().any(asked) {
            return;
        }
        let thread_id = thread.clone();
        let req = match run {
            TERMINAL => Request::WatchTerminal { thread_id },
            id => Request::Run {
                thread_id,
                id,
                op: RunOp::Watch,
            },
        };
        self.request(req, Pending::Output(thread, run));
    }

    /// The same, once for each connection.
    pub(crate) fn ask_runs_once(&mut self, thread: &ThreadId) {
        self.state.commands.is(thread);
        if self.online() && !std::mem::replace(&mut self.state.commands.asked, true) {
            self.ask_runs(thread);
        }
    }

    /// There is a connection again.
    pub(crate) fn commands_back(&mut self) {
        let c = &mut self.state.commands;
        c.asked = false;
        let Some(thread) = c.of.clone().filter(|_| c.looking) else {
            return;
        };
        let at = c.at;
        self.ask_runs(&thread);
        self.ask_output(TERMINAL);
        if let Some(run) = at {
            self.ask_output(run);
        }
    }

    /// Whether what a command did is news for the list; `None` if it is about something else.
    pub(crate) fn command_event(&mut self, e: &EphemeralEvent) -> Option<bool> {
        // Its last line comes every second, and only its card in the chat shows that.
        let card = match e {
            EphemeralEvent::RunChanged { thread_id, run } => {
                self.state.shows_run(thread_id, run.id)
            }
            _ => false,
        };
        let c = &mut self.state.commands;
        let (thread_id, news) = match e {
            EphemeralEvent::RunOutput {
                thread_id,
                id,
                offset,
                data,
            } => {
                let mine = c.of.as_ref() == Some(thread_id);
                return mine.then(|| self.wrote(*id, *offset, data));
            }
            EphemeralEvent::TerminalOutput {
                thread_id,
                offset,
                data,
            } => {
                let mine = c.of.as_ref() == Some(thread_id);
                return mine.then(|| self.wrote(TERMINAL, *offset, data));
            }
            EphemeralEvent::TerminalExited { thread_id, .. } => (thread_id, None),
            EphemeralEvent::RunChanged { thread_id, run } => (thread_id, Some((run.id, Some(run)))),
            EphemeralEvent::RunRemoved { thread_id, id } => (thread_id, Some((*id, None))),
            _ => return None,
        };
        if c.of.as_ref() != Some(thread_id) {
            return None;
        }
        match (news, &mut c.runs) {
            (None, _) => {
                let on_screen = c.looking && c.at == Some(TERMINAL);
                c.shell = match c.shell {
                    Shell::Open if on_screen => Shell::Ended,
                    _ => Shell::Closed,
                };
            }
            (Some((id, None)), Some(runs)) => runs.retain(|r| r.id != id),
            (Some((id, Some(run))), Some(runs)) => match runs.iter_mut().find(|r| r.id == id) {
                Some(r) => {
                    let news = r.ended_at != run.ended_at;
                    *r = run.clone();
                    if !news {
                        return Some(card);
                    }
                }
                None => runs.push(run.clone()),
            },
            (Some(_), None) => return Some(false),
        }
        c.tidy();
        c.drew();
        self.follow();
        Some(true)
    }

    /// A terminal wrote something. True if it is one that was not there before.
    fn wrote(&mut self, run: u64, offset: u64, data: &[u8]) -> bool {
        let c = &mut self.state.commands;
        let new = run == TERMINAL && c.looking && c.shell != Shell::Open;
        if new {
            c.shell = Shell::Open;
        }
        let on_screen = c.looking && c.at == Some(run);
        if new && on_screen {
            // A new shell counts from the start.
            self.ask_output(run);
        } else if let Some(s) = c.screen(run).filter(|s| on_screen && s.live) {
            if s.feed(offset, data) {
                c.drew();
            } else {
                s.live = false;
                self.ask_output(run);
            }
        }
        if new {
            self.follow();
        }
        new
    }
}

#[uniffi::export]
impl Core {
    /// Ask which commands a thread has. From then on `commands` knows them.
    pub fn read_commands(&self, thread_id: String) {
        let thread = ThreadId(thread_id);
        let mut me = lock(&self.inner);
        me.state.commands.is(&thread);
        me.ask_runs(&thread);
    }

    pub fn commands(&self, thread_id: String) -> CommandList {
        lock(&self.inner).state.command_list(&ThreadId(thread_id))
    }

    /// The commands of a thread are on screen, with the output of `run`.
    pub fn watch_command(&self, thread_id: String, run: Option<u64>) {
        let thread = ThreadId(thread_id);
        let mut me = lock(&self.inner);
        me.state.commands.is(&thread);
        let c = &mut me.state.commands;
        let first = !std::mem::replace(&mut c.looking, true);
        if c.at != run {
            c.pause();
            if c.shell == Shell::Ended {
                c.shell = Shell::Closed;
            }
        }
        c.at = run;
        c.drew();
        let live = run.is_some_and(|run| c.screen(run).is_some_and(|s| s.live));
        me.follow();
        if first {
            me.ask_runs(&thread);
            me.ask_output(TERMINAL);
        }
        if let Some(run) = run.filter(|_| !live) {
            me.ask_output(run);
        }
    }

    /// They are not on screen any more, so nothing of them has to come.
    pub fn leave_commands(&self) {
        let mut me = lock(&self.inner);
        let c = &mut me.state.commands;
        c.pause();
        (c.looking, c.at) = (false, None);
        me.follow();
    }

    /// The output of the command on screen, once there is something newer than `after` (0 at
    /// first).
    pub async fn output(&self, after: u32, look: Colours) -> Output {
        loop {
            let (news, held) = {
                let mut me = lock(&self.inner);
                let c = &mut me.state.commands;
                // A program that began to draw, and does not say that it is done, is shown as far
                // as it is.
                let mut held = c.held();
                if held.is_some_and(|until| until <= Instant::now()) {
                    c.release();
                    held = None;
                }
                if c.version != after {
                    return c.draw(&look);
                }
                let (tx, rx) = smol::channel::bounded::<()>(1);
                c.waiting.retain(|w| !w.is_closed());
                c.waiting.push(tx);
                (rx, held)
            };
            let news = async {
                let _ = news.recv().await;
            };
            match held {
                Some(until) => {
                    let over = async {
                        smol::Timer::at(until).await;
                    };
                    smol::future::or(news, over).await;
                }
                None => news.await,
            }
        }
    }

    /// Stop a command: Ctrl+C, and what still runs a moment later is killed. The list says when it
    /// has ended.
    pub async fn stop_command(&self, thread_id: String, run: u64) -> Result<(), CoreError> {
        let req = Request::Run {
            thread_id: ThreadId(thread_id),
            id: run,
            op: RunOp::Stop,
        };
        match self.ask(req).await? {
            Response::Ok => Ok(()),
            _ => Err(failed("Unexpected answer")),
        }
    }
}
