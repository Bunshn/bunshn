//! The terminal drawer: the server runs the shell, and the commands of agents (`runs.rs`), on
//! pseudo-terminals; here `alacritty_terminal` parses their output into a grid, drawn as styled
//! text runs.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use alacritty_terminal::{
    event::{Event as TermEvent, EventListener},
    grid::{Dimensions as _, Scroll},
    index::{Column, Line, Point as GridPoint, Side},
    selection::{Selection, SelectionType},
    term::{Config, Term, TermMode, cell::Flags, test::TermSize},
    vte::ansi::{Color, NamedColor, Processor, Rgb},
};
use bunshn_protocol::{EphemeralEvent, Request, Response, RunOp, Thread, ThreadId};
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, ThemeMode,
    button::{Button, ButtonVariants as _},
    input::{Copy, Paste},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::env::EnvId;
use crate::sidebar::icon;
use crate::theme::{self, palette};

/// Answers the terminal owes the shell (cursor position reports and the like).
#[derive(Clone, Default)]
pub struct Replies(Arc<Mutex<Vec<u8>>>);

impl EventListener for Replies {
    fn send_event(&self, ev: TermEvent) {
        if let TermEvent::PtyWrite(s) = ev {
            self.0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend_from_slice(s.as_bytes());
        }
    }
}

impl Replies {
    pub fn take(&self) -> Vec<u8> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

/// A thread's own shell (0), or the command of its agent with this number.
pub(crate) type TermId = (ThreadId, u64);

/// A terminal as this client sees it.
pub struct TermView {
    term: Term<Replies>,
    parser: Processor,
    replies: Replies,
    /// Offset of the next output byte expected from the server.
    pub end: u64,
    /// `Some(code)` once the shell has ended.
    pub exited: Option<Option<i32>>,
    pub cols: u16,
    pub rows: u16,
    /// Last cell a drag reported, so motion goes out once per cell.
    last_mouse: Option<(usize, usize)>,
}

impl TermView {
    pub fn new(cols: u16, rows: u16) -> Self {
        let replies = Replies::default();
        let config = Config {
            scrolling_history: 5000,
            ..Config::default()
        };
        Self {
            term: Term::new(
                config,
                &TermSize::new(cols as usize, rows as usize),
                replies.clone(),
            ),
            parser: Processor::new(),
            replies,
            end: 0,
            exited: None,
            cols,
            rows,
            last_mouse: None,
        }
    }

    /// Feed output that starts at byte `offset`; whatever this view already has is skipped.
    /// Returns the bytes the terminal answers with, to send back as input.
    pub fn feed(&mut self, offset: u64, data: &[u8]) -> Vec<u8> {
        let skip = self.end.saturating_sub(offset) as usize;
        if skip < data.len() {
            self.parser.advance(&mut self.term, &data[skip..]);
            self.term.scroll_display(Scroll::Bottom);
        }
        self.end = self.end.max(offset + data.len() as u64);
        self.replies.take()
    }

    /// A new view of a shell that already runs, from its output up to `end`, and what to answer
    /// to the part after `seen`. The rest was answered when it was new: a second answer would be
    /// typed into the shell.
    fn replay(cols: u16, rows: u16, output: &[u8], end: u64, seen: u64) -> (Self, Vec<u8>) {
        let start = end.saturating_sub(output.len() as u64);
        let seen = seen.clamp(start, end);
        let (old, new) = output.split_at((seen - start) as usize);
        let mut v = Self::new(cols, rows);
        v.feed(start, old);
        let answer = v.feed(seen, new);
        (v, answer)
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.cols = cols;
        self.rows = rows;
        self.term
            .resize(TermSize::new(cols as usize, rows as usize));
    }

    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    /// The grid point under screen cell (`col`, `row`), allowing for scrollback.
    fn point(&self, col: usize, row: usize) -> GridPoint {
        let offset = self.term.grid().display_offset() as i32;
        let row = row.min(self.term.screen_lines().saturating_sub(1));
        let col = col.min(self.term.columns().saturating_sub(1));
        GridPoint::new(Line(row as i32 - offset), Column(col))
    }

    pub fn select_start(&mut self, col: usize, row: usize) {
        let p = self.point(col, row);
        self.term.selection = Some(Selection::new(SelectionType::Simple, p, Side::Left));
    }

    pub fn select_to(&mut self, col: usize, row: usize) {
        let p = self.point(col, row);
        if let Some(s) = &mut self.term.selection {
            s.update(p, Side::Right);
        }
    }

    pub fn clear_selection(&mut self) {
        self.term.selection = None;
    }

    /// The selected text, if anything is selected.
    pub fn selected_text(&self) -> Option<String> {
        self.term.selection_to_string().filter(|s| !s.is_empty())
    }

    /// The visible screen as lines of styled runs. Once its program is `over`, it has no cursor.
    pub fn lines(
        &self,
        pal: &TermPalette,
        font: &Font,
        over: bool,
    ) -> Vec<(SharedString, Vec<TextRun>)> {
        let content = self.term.renderable_content();
        let rows = self.term.screen_lines();
        let offset = content.display_offset as i32;
        let cursor = content.cursor.point;
        let show_cursor = content.mode.contains(TermMode::SHOW_CURSOR) && offset == 0 && !over;
        let selection = content.selection;
        let mut out: Vec<(String, Vec<TextRun>)> = vec![(String::new(), Vec::new()); rows];
        for ix in content.display_iter {
            let row = (ix.point.line.0 + offset) as usize;
            let Some((text, runs)) = out.get_mut(row) else {
                continue;
            };
            let cell = ix.cell;
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let mut fg = pal.resolve(cell.fg, content.colors, true);
            let mut bg = match cell.bg {
                Color::Named(NamedColor::Background) => None,
                c => Some(pal.resolve(c, content.colors, false)),
            };
            if cell.flags.contains(Flags::INVERSE) {
                let b = bg.unwrap_or(pal.bg);
                bg = Some(fg);
                fg = b;
            }
            if cell.flags.contains(Flags::DIM) {
                fg = fg.opacity(0.7);
            }
            if selection.is_some_and(|s| s.contains(ix.point)) {
                bg = Some(pal.selection);
            }
            if show_cursor && ix.point == cursor {
                bg = Some(pal.cursor);
                fg = pal.bg;
            }
            let c = if cell.flags.contains(Flags::HIDDEN) {
                ' '
            } else {
                cell.c
            };
            let len = c.len_utf8();
            text.push(c);
            let bold = cell.flags.contains(Flags::BOLD);
            let underline = cell
                .flags
                .intersects(Flags::ALL_UNDERLINES)
                .then(|| UnderlineStyle {
                    thickness: px(1.),
                    color: Some(fg),
                    wavy: false,
                });
            let font = Font {
                weight: if bold {
                    FontWeight::BOLD
                } else {
                    FontWeight::NORMAL
                },
                style: if cell.flags.contains(Flags::ITALIC) {
                    FontStyle::Italic
                } else {
                    FontStyle::Normal
                },
                ..font.clone()
            };
            match runs.last_mut() {
                Some(r)
                    if r.color == fg
                        && r.background_color == bg
                        && r.font == font
                        && r.underline == underline =>
                {
                    r.len += len
                }
                _ => runs.push(TextRun {
                    len,
                    font,
                    color: fg,
                    background_color: bg,
                    underline,
                    strikethrough: None,
                }),
            }
        }
        out.into_iter()
            .map(|(t, r)| (SharedString::from(t), r))
            .collect()
    }
}

/// Colours for one theme: the 16 ANSI colours plus foreground, background and cursor.
pub struct TermPalette {
    pub ansi: [Hsla; 16],
    pub fg: Hsla,
    pub bg: Hsla,
    pub cursor: Hsla,
    pub selection: Hsla,
}

fn hex(v: u32) -> Hsla {
    rgb(v).into()
}

impl TermPalette {
    /// Catppuccin's terminal colours (Mocha when dark, Latte when light).
    pub fn catppuccin(dark: bool, fg: Hsla, bg: Hsla) -> Self {
        let ansi = if dark {
            [
                0x45475a, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xbac2de,
                0x585b70, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xa6adc8,
            ]
        } else {
            [
                0x5c5f77, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0xacb0be,
                0x6c6f85, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0xbcc0cc,
            ]
        };
        Self {
            ansi: ansi.map(hex),
            fg,
            bg,
            cursor: if dark { hex(0xf5e0dc) } else { hex(0xdc8a78) },
            selection: if dark { hex(0x585b70) } else { hex(0xacb0be) },
        }
    }

    fn resolve(
        &self,
        c: Color,
        overrides: &alacritty_terminal::term::color::Colors,
        fg: bool,
    ) -> Hsla {
        let from_rgb = |r: Rgb| -> Hsla {
            rgb(((r.r as u32) << 16) | ((r.g as u32) << 8) | r.b as u32).into()
        };
        match c {
            Color::Spec(r) => from_rgb(r),
            Color::Indexed(i) => match overrides[i as usize] {
                Some(r) => from_rgb(r),
                None => indexed(i, &self.ansi),
            },
            Color::Named(n) => {
                if let Some(r) = overrides[n] {
                    return from_rgb(r);
                }
                let i = n as usize;
                match n {
                    _ if i < 16 => self.ansi[i],
                    NamedColor::Background => self.bg,
                    NamedColor::Cursor => self.cursor,
                    NamedColor::Foreground | NamedColor::BrightForeground => self.fg,
                    NamedColor::DimForeground => self.fg.opacity(0.7),
                    // DimBlack..DimWhite follow Foreground, Background and Cursor.
                    _ => {
                        let base = i.saturating_sub(NamedColor::DimBlack as usize).min(7);
                        if fg {
                            self.ansi[base].opacity(0.7)
                        } else {
                            self.ansi[base]
                        }
                    }
                }
            }
        }
    }
}

/// xterm's 256 colours: 16 ANSI, a 6x6x6 cube, 24 greys.
fn indexed(i: u8, ansi: &[Hsla; 16]) -> Hsla {
    match i {
        0..=15 => ansi[i as usize],
        16..=231 => {
            let n = i - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v as u32 };
            let (r, g, b) = (level(n / 36), level((n / 6) % 6), level(n % 6));
            rgb((r << 16) | (g << 8) | b).into()
        }
        _ => {
            let v = 8 + 10 * (i as u32 - 232);
            rgb((v << 16) | (v << 8) | v).into()
        }
    }
}

#[derive(Clone, Copy)]
enum MouseAct {
    Down,
    Drag,
    Up,
}

/// A mouse report for cell (`col`, `row`): SGR (`ESC [ < b ; x ; y M|m`) when the program
/// asked for it, else the classic `ESC [ M` form (which can't say which button was released,
/// nor reach past column 223).
fn mouse_report(
    mode: TermMode,
    button: u8,
    col: usize,
    row: usize,
    pressed: bool,
) -> Option<Vec<u8>> {
    let (x, y) = (col + 1, row + 1);
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if pressed { 'M' } else { 'm' };
        return Some(format!("\x1b[<{button};{x};{y}{end}").into_bytes());
    }
    if x > 223 || y > 223 {
        return None;
    }
    let b = if pressed { button } else { 3 };
    Some(vec![0x1b, b'[', b'M', 32 + b, 32 + x as u8, 32 + y as u8])
}

/// What the wheel sends, or `None` to scroll the scrollback. `lines` > 0 is up.
fn wheel_bytes(mode: TermMode, lines: i32, col: usize, row: usize) -> Option<Vec<u8>> {
    let n = lines.unsigned_abs() as usize;
    if mode.intersects(TermMode::MOUSE_MODE) {
        let button = if lines > 0 { 64 } else { 65 };
        let one = mouse_report(mode, button, col, row, true)?;
        return Some(one.repeat(n));
    }
    if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
        let key = match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
            (true, true) => "\x1bOA",
            (true, false) => "\x1b[A",
            (false, true) => "\x1bOB",
            (false, false) => "\x1b[B",
        };
        return Some(key.repeat(n).into_bytes());
    }
    None
}

/// Bytes a key press sends to the shell, as xterm does. `None` for keys it ignores.
pub fn key_bytes(ks: &Keystroke, app_cursor: bool) -> Option<Vec<u8>> {
    let m = &ks.modifiers;
    let csi = |c: &str| -> Vec<u8> {
        // Modified cursor keys: ESC [ 1 ; <mod> <c>.
        let code = 1 + (m.shift as u8) + 2 * (m.alt as u8) + 4 * (m.control as u8);
        if code > 1 {
            format!("\x1b[1;{code}{c}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{c}").into_bytes()
        } else {
            format!("\x1b[{c}").into_bytes()
        }
    };
    let tilde = |n: u8| format!("\x1b[{n}~").into_bytes();
    let bytes = match ks.key.as_str() {
        "enter" => b"\r".to_vec(),
        "backspace" if m.control => b"\x08".to_vec(),
        "backspace" => b"\x7f".to_vec(),
        "tab" if m.shift => b"\x1b[Z".to_vec(),
        "tab" => b"\t".to_vec(),
        "escape" => b"\x1b".to_vec(),
        "up" => csi("A"),
        "down" => csi("B"),
        "right" => csi("C"),
        "left" => csi("D"),
        "home" => csi("H"),
        "end" => csi("F"),
        "insert" => tilde(2),
        "delete" => tilde(3),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "f1" => b"\x1bOP".to_vec(),
        "f2" => b"\x1bOQ".to_vec(),
        "f3" => b"\x1bOR".to_vec(),
        "f4" => b"\x1bOS".to_vec(),
        "space" if m.control => vec![0],
        k if m.control && !m.alt && k.len() == 1 => {
            let c = k.as_bytes()[0].to_ascii_lowercase();
            match c {
                b'a'..=b'z' => vec![c - b'a' + 1],
                b'[' => vec![0x1b],
                b'\\' => vec![0x1c],
                b']' => vec![0x1d],
                _ => return None,
            }
        }
        _ => {
            let text = ks.key_char.clone()?;
            let mut b = Vec::new();
            if m.alt {
                b.push(0x1b);
            }
            b.extend_from_slice(text.as_bytes());
            b
        }
    };
    Some(bytes)
}

/// Text to paste, wrapped for bracketed paste when the shell asked for it. Control characters are
/// left out: copied text could hold the mark that ends a paste, and then run what follows.
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let mut text = text.replace("\r\n", "\r").replace('\n', "\r");
    text.retain(|c| matches!(c, '\t' | '\r') || !c.is_control());
    if bracketed {
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.into_bytes()
    }
}

// ---- the drawer -----------------------------------------------------------------------------

const FONT_SIZE: f32 = 13.;
const LINE_H: f32 = 18.;
/// The shortest gap between redraws caused by terminal output (about 30 per second).
const TERM_FRAME: std::time::Duration = std::time::Duration::from_millis(33);
const DRAWER_MIN: f32 = 120.;

impl BunshnApp {
    pub(crate) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, front)) = self.term_at().filter(|_| self.draft.is_none()) else {
            return;
        };
        if !self.in_main_window(window) {
            return self.show_in_main(window, cx, |app, window, cx| {
                app.toggle_terminal(window, cx)
            });
        }
        if !self.term_open {
            return self.pick_terminal(front, window, cx);
        }
        self.term_open = false;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// The terminal that is in front in the open thread.
    pub(crate) fn term_at(&self) -> Option<TermId> {
        let id = self.selected.clone()?;
        let front = self.term_front.get(&id).copied();
        let front = front.filter(|run| self.run_here(*run).is_some());
        Some((id, front.unwrap_or(0)))
    }

    /// Bring one of the open thread's terminals to the front, but not the keyboard to it.
    pub(crate) fn show_terminal(&mut self, front: u64, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        self.term_front.insert(id, front);
        self.term_open = true;
        self.offers.run.take_if(|run| *run == front);
        let ix = self.runs_here().iter().position(|r| r.id == front);
        // The user's own is the first tab.
        self.term_tabs.scroll_to_item(ix.map_or(0, |ix| ix + 1));
        cx.notify();
    }

    /// The user turns to a terminal, to type in it.
    pub(crate) fn pick_terminal(
        &mut self,
        front: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.in_main_window(window) {
            return self.show_in_main(window, cx, move |app, window, cx| {
                app.pick_terminal(front, window, cx)
            });
        }
        self.show_terminal(front, cx);
        if let Some(id) = self.selected.clone().filter(|_| front == 0) {
            self.open_terminal(id, cx);
        }
        window.focus(&self.term_focus, cx);
    }

    /// Whether the program in the terminal in front has ended, and with which code.
    fn term_over(&self) -> Option<Option<i32>> {
        let at = self.term_at()?;
        match self.run_here(at.1) {
            Some(run) => run.ended_at.map(|_| run.code),
            None => self.terms.get(&at)?.exited,
        }
    }

    /// Size in cells for the drawer as last laid out (a guess before the first layout).
    fn term_grid(&self, window: &Window) -> (u16, u16) {
        let cw = cell_width(window);
        // The recorded box includes the body's padding (12px each side, 4px top and bottom).
        match self.term_bounds.get() {
            Some(b) => (
                ((b.size.width.as_f32() - 24.) / cw).floor().max(2.) as u16,
                ((b.size.height.as_f32() - 8.) / LINE_H).floor().max(1.) as u16,
            ),
            None => (
                ((self.chat_w - 24.) / cw).floor().max(20.) as u16,
                ((self.settings.terminal_height - 44.) / LINE_H).floor() as u16,
            ),
        }
    }

    /// Attach to a thread's own shell, or start one, unless there is a live view of it already.
    /// Only when the user asks for one: every shell takes some 100 MB, so looking at a thread
    /// starts none.
    pub(crate) fn open_terminal(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let at = (id, 0);
        if self.terms.get(&at).is_none_or(|v| v.exited.is_some()) {
            self.attach_terminal(at, cx);
        }
    }

    /// The server is back. It may have started again, which ends every shell, and output may have
    /// been missed: attach again to the shell on screen, and forget the others until asked.
    pub(crate) fn terminals_back(&mut self, env: &EnvId, cx: &mut Context<Self>) {
        let its = |t: &&Thread| self.project_env.get(&t.project_id) == Some(env);
        let its: HashSet<_> = self.threads.iter().filter(its).map(|t| &t.id).collect();
        let shown = self.term_at().filter(|at| self.term_open && at.1 == 0);
        self.terms.retain(|at, v| {
            let ended = v.exited.is_some();
            ended || !its.contains(&at.0) || shown.as_ref() == Some(at)
        });
        if let Some(at) = shown.filter(|at| its.contains(&at.0))
            && self.terms.get(&at).is_some_and(|v| v.exited.is_none())
        {
            self.attach_terminal(at, cx);
        }
    }

    fn attach_terminal(&mut self, at: TermId, cx: &mut Context<Self>) {
        let was = self.terms.get(&at);
        let (cols, rows) = was
            .map(|v| (v.cols, v.rows))
            .unwrap_or((self.term_cols_guess(), 15));
        // What no view here has seen is not for this one to answer.
        let seen = was.map_or(u64::MAX, |v| v.end);
        // Empty until the answer, which covers all output up to then.
        let waiting = TermView {
            end: u64::MAX,
            ..TermView::new(cols, rows)
        };
        self.terms.insert(at.clone(), waiting);
        let thread_id = at.0.clone();
        let req = match at.1 {
            0 => Request::OpenTerminal {
                thread_id,
                cols,
                rows,
            },
            id => Request::Run {
                thread_id,
                id,
                op: RunOp::Open { cols, rows },
            },
        };
        self.request(req, cx, move |app, reply, cx| {
            // The connection dropped: the empty view stays, for `terminals_back` to attach.
            if reply.is_none() {
                return;
            }
            app.terms.remove(&at);
            match reply {
                Some(Ok(Response::Terminal {
                    scrollback,
                    end,
                    fresh,
                })) => {
                    let seen = if fresh { 0 } else { seen };
                    let (v, answer) = TermView::replay(cols, rows, &scrollback, end, seen);
                    app.terms.insert(at.clone(), v);
                    app.term_send(at, answer, cx);
                }
                Some(Ok(Response::RunOpened {
                    scrollback,
                    end,
                    cols: c,
                    rows: r,
                })) => {
                    let (mut v, _) = TermView::replay(c, r, &scrollback, end, u64::MAX);
                    v.resize(cols, rows);
                    app.terms.insert(at, v);
                }
                Some(Err(e)) if at.1 == 0 || app.run_here(at.1).is_some() => {
                    app.error = Some(format!("Terminal: {e}"));
                    if at.1 != 0 {
                        // With no view of it, it would be asked for again at once.
                        app.terms.insert(at, TermView::new(cols, rows));
                    }
                }
                _ => {}
            }
            cx.notify();
        });
    }

    fn term_cols_guess(&self) -> u16 {
        ((self.chat_w - 24.) / (FONT_SIZE * 0.6)).floor().max(20.) as u16
    }

    fn term_send(&self, (thread_id, run): TermId, data: Vec<u8>, cx: &mut Context<Self>) {
        if data.is_empty() {
            return;
        }
        let req = match run {
            0 => Request::TerminalInput { thread_id, data },
            id => Request::Run {
                thread_id,
                id,
                op: RunOp::Input(data),
            },
        };
        self.request(req, cx, |_, _, _| {});
    }

    /// Redraw for new output at most once per `TERM_FRAME`: a flood otherwise re-renders
    /// the whole window every frame. The first chunk after a quiet spell draws at once.
    fn term_redraw(&mut self, cx: &mut Context<Self>) {
        if self.term_redraw_pending {
            return;
        }
        let wait = TERM_FRAME.saturating_sub(self.term_drawn.elapsed());
        if wait.is_zero() {
            self.term_drawn = std::time::Instant::now();
            return self.draw_chat(cx);
        }
        self.term_redraw_pending = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |app, cx| {
                app.term_redraw_pending = false;
                app.term_drawn = std::time::Instant::now();
                app.draw_chat(cx);
            })
            .ok();
        })
        .detach();
    }

    fn term_output(&mut self, at: TermId, offset: u64, data: &[u8], cx: &mut Context<Self>) {
        let Some(v) = self.terms.get_mut(&at) else {
            return;
        };
        // A gap means live output was dropped (this client fell behind): attach
        // again, which replays the scrollback, rather than draw a corrupt screen.
        if offset > v.end {
            return self.attach_terminal(at, cx);
        }
        let answer = v.feed(offset, data);
        // To a command, the server gives the answers.
        if at.1 == 0 {
            self.term_send(at.clone(), answer, cx);
        }
        if self.term_open && self.term_at() == Some(at) {
            self.term_redraw(cx);
        }
    }

    pub(crate) fn apply_terminal_event(&mut self, ev: EphemeralEvent, cx: &mut Context<Self>) {
        match ev {
            EphemeralEvent::TerminalOutput {
                thread_id,
                offset,
                data,
            } => return self.term_output((thread_id, 0), offset, &data, cx),
            EphemeralEvent::RunOutput {
                thread_id,
                id,
                offset,
                data,
            } => return self.term_output((thread_id, id), offset, &data, cx),
            EphemeralEvent::TerminalExited { thread_id, code } => {
                if let Some(v) = self.terms.get_mut(&(thread_id, 0)) {
                    v.exited = Some(code);
                }
            }
            EphemeralEvent::TextDelta { .. }
            | EphemeralEvent::ReasoningDelta { .. }
            | EphemeralEvent::UnsentChanged(_)
            | EphemeralEvent::ScratchChanged { .. }
            | EphemeralEvent::ScratchDeleted { .. }
            | EphemeralEvent::Shown { .. }
            | EphemeralEvent::RunChanged { .. }
            | EphemeralEvent::RunRemoved { .. }
            | EphemeralEvent::PlanLimitsChanged(_)
            | EphemeralEvent::FileChanged { .. }
            | EphemeralEvent::PromptSuggested { .. }
            | EphemeralEvent::VoiceProgress(_)
            | EphemeralEvent::RestartToUpdate
            | EphemeralEvent::AgentLimits(_)
            | EphemeralEvent::ListsSkills
            | EphemeralEvent::ShowsHelpers
            | EphemeralEvent::TellsProjects
            | EphemeralEvent::TimesTurns
            | EphemeralEvent::ShowsFigures
            | EphemeralEvent::TracksAutomations
            | EphemeralEvent::TakesMessages { .. }
            | EphemeralEvent::ProjectLinks(_)
            | EphemeralEvent::RunsScripts
            | EphemeralEvent::AllowedChanged
            | EphemeralEvent::HelperChanged { .. }
            | EphemeralEvent::ShowsWidgets { .. }
            | EphemeralEvent::WidgetChanged { .. }
            | EphemeralEvent::WidgetGone { .. }
            | EphemeralEvent::RunDefaults(_) => return,
        }
        cx.notify();
    }

    /// A left-button press, drag or release: reported to the program when it asked for the
    /// mouse (Shift bypasses that), else it selects text.
    fn term_mouse(
        &mut self,
        act: MouseAct,
        pos: Point<Pixels>,
        shift: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some((c, r)) = self.term_cell_at(pos, window) else {
            return;
        };
        let Some(at) = self.term_at() else {
            return;
        };
        let over = self.term_over().is_some();
        let Some(v) = self.terms.get_mut(&at) else {
            return;
        };
        let mode = v.mode();
        if mode.intersects(TermMode::MOUSE_MODE) && !shift && !over {
            let report = match act {
                MouseAct::Down => mouse_report(mode, 0, c, r, true),
                // Motion with the button held, once per cell.
                MouseAct::Drag if v.last_mouse != Some((c, r)) => {
                    v.last_mouse = Some((c, r));
                    if mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) {
                        mouse_report(mode, 32, c, r, true)
                    } else {
                        None
                    }
                }
                MouseAct::Drag => None,
                MouseAct::Up => mouse_report(mode, 0, c, r, false),
            };
            if let Some(b) = report {
                self.term_send(at, b, cx);
            }
            return;
        }
        match act {
            MouseAct::Down => v.select_start(c, r),
            MouseAct::Drag => v.select_to(c, r),
            // A click without a drag leaves nothing selected.
            MouseAct::Up => {
                if v.selected_text().is_none() {
                    v.clear_selection();
                }
            }
        }
        cx.notify();
    }

    /// The wheel: to the program when it takes the mouse, as arrow keys on the alternate
    /// screen (less, vim), else through the scrollback.
    fn term_wheel(
        &mut self,
        lines: i32,
        pos: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let cell = self.term_cell_at(pos, window).unwrap_or((0, 0));
        let Some(at) = self.term_at() else {
            return;
        };
        let over = self.term_over().is_some();
        let Some(v) = self.terms.get_mut(&at) else {
            return;
        };
        match wheel_bytes(v.mode(), lines, cell.0, cell.1).filter(|_| !over) {
            Some(b) => self.term_send(at, b, cx),
            None => {
                v.scroll(lines);
                cx.notify();
            }
        }
    }

    /// The screen cell (column, row) under a window position, if it is over the terminal.
    fn term_cell_at(&self, pos: Point<Pixels>, window: &Window) -> Option<(usize, usize)> {
        let b = self.term_bounds.get()?;
        let x = pos.x.as_f32() - b.origin.x.as_f32() - 12.;
        let y = pos.y.as_f32() - b.origin.y.as_f32() - 4.;
        Some((
            (x.max(0.) / cell_width(window)) as usize,
            (y / LINE_H) as usize,
        ))
    }

    /// Match the terminal in front to the drawer, once its layout is known. A command that is not
    /// open here yet is asked for.
    fn sync_term_size(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(at) = self.term_at() else {
            return;
        };
        let (cols, rows) = self.term_grid(window);
        if at.1 != 0 && !self.terms.contains_key(&at) {
            self.terms.insert(at.clone(), TermView::new(cols, rows));
            return self.attach_terminal(at, cx);
        }
        if self.term_bounds.get().is_none() {
            return;
        }
        // The last line then says that the program has ended.
        let over = self.term_over().is_some();
        let rows = if over { rows.max(2) - 1 } else { rows };
        let Some(v) = self.terms.get_mut(&at) else {
            return;
        };
        if (v.cols, v.rows) == (cols, rows) {
            return;
        }
        v.resize(cols, rows);
        if over {
            return;
        }
        let (thread_id, run) = at;
        let req = match run {
            0 => Request::ResizeTerminal {
                thread_id,
                cols,
                rows,
            },
            id => Request::Run {
                thread_id,
                id,
                op: RunOp::Resize { cols, rows },
            },
        };
        self.request(req, cx, |_, _, _| {});
    }

    fn term_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(at) = self.term_at() else {
            return;
        };
        let over = self.term_over().is_some();
        let ks = &ev.keystroke;
        let mac = cfg!(target_os = "macos");
        // On a Mac, Cmd copies and pastes (`mac.rs`) and never types; Ctrl is the shell's.
        if mac && ks.modifiers.platform {
            return;
        }
        let ctrl = ks.modifiers.control && !mac;
        if ctrl
            && ks.key == "c"
            && let Some(v) = self.terms.get(&at)
            && (ks.modifiers.shift || v.selected_text().is_some())
        {
            // Ctrl+Shift+C always copies; plain Ctrl+C copies only with a selection, as
            // Windows Terminal does, and otherwise interrupts.
            self.term_copy(cx);
            cx.stop_propagation();
            return;
        }
        let Some(v) = self.terms.get(&at).filter(|_| !over) else {
            if ks.key == "enter" && at.1 == 0 {
                self.open_terminal(at.0, cx);
            }
            cx.stop_propagation();
            return;
        };
        if ctrl && ks.modifiers.shift && ks.key == "v" {
            self.term_paste(cx);
            cx.stop_propagation();
        } else if let Some(b) = key_bytes(ks, v.mode().contains(TermMode::APP_CURSOR)) {
            cx.stop_propagation();
            self.term_type(at, b, cx);
        }
    }

    /// Typing returns to the live screen and drops the selection.
    fn term_type(&mut self, at: TermId, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if let Some(v) = self.terms.get_mut(&at) {
            v.term.scroll_display(Scroll::Bottom);
            v.clear_selection();
        }
        self.term_send(at, bytes, cx);
        cx.notify();
    }

    fn term_copy(&mut self, cx: &mut Context<Self>) {
        let Some(v) = self.term_at().and_then(|at| self.terms.get_mut(&at)) else {
            return;
        };
        if let Some(text) = v.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        v.clear_selection();
        cx.notify();
    }

    fn term_paste(&mut self, cx: &mut Context<Self>) {
        let Some(at) = self.term_at().filter(|_| self.term_over().is_none()) else {
            return;
        };
        let Some(v) = self.terms.get(&at) else {
            return;
        };
        let bracketed = v.mode().contains(TermMode::BRACKETED_PASTE);
        if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
            self.term_type(at, paste_bytes(&text, bracketed), cx);
        }
    }

    /// End the shell and start a fresh one.
    fn restart_terminal(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        let at = (id.clone(), 0);
        let alive = self.terms.get(&at).is_some_and(|v| v.exited.is_none());
        if !alive {
            return self.open_terminal(id, cx);
        }
        self.request(
            Request::CloseTerminal {
                thread_id: id.clone(),
            },
            cx,
            |_, _, cx| {
                // The old shell needs a moment to go; then open a new one.
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(300))
                        .await;
                    this.update(cx, |app, cx| {
                        app.terms.remove(&at);
                        app.open_terminal(id, cx);
                    })
                    .ok();
                })
                .detach();
            },
        );
    }

    pub(crate) fn render_terminal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.sync_term_size(window, cx);
        let pal = palette(cx);
        let dark = cx.theme().mode == ThemeMode::Dark;
        let tpal = TermPalette {
            cursor: pal.terminal_cursor,
            ..TermPalette::catppuccin(dark, pal.foreground, pal.background)
        };
        let mono = font(theme::mono());
        let at = self.term_at();
        let view = at.as_ref().and_then(|at| self.terms.get(at));
        let front = at.as_ref().map_or(0, |(_, run)| *run);
        let run = self.run_here(front);
        let cwd = self
            .selected_thread()
            .map(|t| self.thread_dir(t))
            .unwrap_or_default();
        let over = self.term_over();
        let lines: Vec<AnyElement> = view
            .map(|v| v.lines(&tpal, &mono, over.is_some()))
            .unwrap_or_default()
            .into_iter()
            .map(|(text, runs)| {
                div()
                    .h(px(LINE_H))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(StyledText::new(text).with_runs(runs))
                    .into_any_element()
            })
            .collect();
        let none = view.is_none() && front == 0;
        let bounds = self.term_bounds.clone();
        // What this terminal is: where the shell runs, or the tabs once there is a choice.
        let what = if self.runs_here().is_empty() && self.actions_here().is_empty() {
            let path = crate::palette::short_path(&cwd);
            let mark = icon("terminal")
                .with_size(gpui_kit::component::Size::Size(px(crate::theme::glyph::MD)));
            let path = div()
                .min_w_0()
                .truncate()
                .font_family(theme::mono())
                .child(path);
            let what = div().flex().flex_1().min_w_0().items_center().gap(px(8.));
            let add = self.action_buttons(cx);
            what.child(mark)
                .child(path)
                .children(add)
                .into_any_element()
        } else {
            self.render_term_tabs(front, cx)
        };
        let act = match run {
            None => Some(
                Button::new("term-restart")
                    .icon(icon("rotate-ccw"))
                    .ghost()
                    .xsmall()
                    .tooltip("Restart shell")
                    .on_click(cx.listener(|app, _, _, cx| app.restart_terminal(cx))),
            ),
            Some(run) if over.is_none() => Some(self.stop_run_button(run, cx).label("Stop")),
            Some(run) => self.again_button(run, cx),
        };
        let act = act.map(|act| div().debug_selector(|| "run-again".into()).child(act));
        let header = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(32.))
            .px_3()
            .border_b_1()
            .border_color(pal.border)
            .text_size(px(crate::theme::text::SM))
            .text_color(pal.muted_fg)
            .child(what)
            .children(act)
            .child(
                Button::new("term-hide")
                    .icon(icon("chevron-down"))
                    .ghost()
                    .xsmall()
                    .tooltip("Hide terminal")
                    .on_click(cx.listener(|app, _, window, cx| app.toggle_terminal(window, cx))),
            );
        let body = div()
            .id("term-body")
            .key_context("Terminal")
            .track_focus(&self.term_focus)
            .relative()
            .flex_1()
            .min_h_0()
            .px_3()
            .py_1()
            .overflow_hidden()
            .bg(pal.background)
            .font_family(theme::mono())
            .text_size(px(FONT_SIZE))
            .line_height(px(LINE_H))
            .cursor_text()
            .on_key_down(cx.listener(|app, ev: &KeyDownEvent, _, cx| app.term_key(ev, cx)))
            .on_action(cx.listener(|app, _: &Copy, _, cx| app.term_copy(cx)))
            .on_action(cx.listener(|app, _: &Paste, _, cx| app.term_paste(cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |app, ev: &MouseDownEvent, window, cx| {
                    window.focus(&app.term_focus, cx);
                    if none && let Some(id) = app.selected.clone() {
                        app.open_terminal(id, cx);
                        return cx.notify();
                    }
                    app.term_mouse(MouseAct::Down, ev.position, ev.modifiers.shift, window, cx);
                }),
            )
            .on_mouse_move(cx.listener(|app, ev: &MouseMoveEvent, window, cx| {
                if ev.pressed_button == Some(MouseButton::Left) {
                    app.term_mouse(MouseAct::Drag, ev.position, ev.modifiers.shift, window, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|app, ev: &MouseUpEvent, window, cx| {
                    app.term_mouse(MouseAct::Up, ev.position, ev.modifiers.shift, window, cx);
                }),
            )
            .on_scroll(cx.listener(|app, ev: &ScrollEvent, window, cx| {
                let dy = ev.delta.pixel_delta(px(LINE_H)).y.as_f32();
                let lines = (dy / LINE_H).round() as i32;
                if lines != 0 {
                    app.term_wheel(lines, ev.position, window, cx);
                }
            }))
            .child(
                // Records the body's size so the shell can follow it.
                canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .children(lines)
            .when(none, |d| {
                let hint = "[Click or press Enter to start a shell]";
                d.child(div().text_color(pal.muted_fg).child(hint))
            })
            .when_some(over, |d, code| {
                d.child(div().text_color(pal.muted_fg).child(match (front, code) {
                    (0, Some(c)) => {
                        format!("[shell exited with code {c} · Enter starts a new one]")
                    }
                    (0, None) => "[shell ended · Enter starts a new one]".to_owned(),
                    (_, Some(c)) if c != 0 => format!("[ended with code {c}]"),
                    _ => "[ended]".to_owned(),
                }))
            });
        let max_h = (window.viewport_size().height.as_f32() * 0.6).max(DRAWER_MIN);
        let height = self.settings.terminal_height.clamp(DRAWER_MIN, max_h);
        // The top edge drags the height; moves are followed window-wide while dragging.
        let dragging = self.term_drag.is_some();
        let app = cx.entity().downgrade();
        let grip = div()
            .id("term-grip")
            .absolute()
            .top(px(-3.))
            .left_0()
            .right_0()
            .h(px(6.))
            .cursor_row_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |app, ev: &MouseDownEvent, _, cx| {
                    app.term_drag = Some((ev.position.y.as_f32(), height));
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    if !dragging {
                        return;
                    }
                    let a = app.clone();
                    window.on_mouse_event(move |ev: &MouseMoveEvent, _, _, cx| {
                        a.update(cx, |app, cx| {
                            if let Some((y0, h0)) = app.term_drag {
                                let h = (h0 + y0 - ev.position.y.as_f32()).clamp(DRAWER_MIN, max_h);
                                app.settings.terminal_height = h;
                                cx.notify();
                            }
                        })
                        .ok();
                    });
                    let a = app.clone();
                    window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| {
                        a.update(cx, |app, cx| {
                            if app.term_drag.take().is_some() {
                                app.save_settings();
                                cx.notify();
                            }
                        })
                        .ok();
                    });
                },
            ));
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .h(px(height))
            .border_t_1()
            .border_color(pal.border)
            .bg(pal.background)
            .child(header)
            .child(body)
            .child(grip)
            .into_any_element()
    }
}

/// Width of one cell of the terminal font.
fn cell_width(window: &Window) -> f32 {
    let ts = window.text_system();
    let id = ts.resolve_font(&font(theme::mono()));
    ts.advance(id, px(FONT_SIZE), 'M')
        .map(|s| s.width.as_f32())
        .unwrap_or(FONT_SIZE * 0.6)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ks(s: &'static str) -> Keystroke {
        Keystroke::parse(s).unwrap()
    }

    #[core::prelude::v1::test]
    fn keys_map_to_xterm_bytes() {
        assert_eq!(key_bytes(&ks("enter"), false).unwrap(), b"\r");
        assert_eq!(key_bytes(&ks("ctrl-c"), false).unwrap(), [3]);
        assert_eq!(key_bytes(&ks("up"), false).unwrap(), b"\x1b[A");
        assert_eq!(key_bytes(&ks("up"), true).unwrap(), b"\x1bOA");
        assert_eq!(key_bytes(&ks("ctrl-right"), false).unwrap(), b"\x1b[1;5C");
        assert_eq!(key_bytes(&ks("delete"), false).unwrap(), b"\x1b[3~");
        assert_eq!(key_bytes(&ks("backspace"), false).unwrap(), b"\x7f");
        assert_eq!(paste_bytes("a\nb", true), b"\x1b[200~a\rb\x1b[201~");
        assert_eq!(paste_bytes("a\x1b[201~\x03\n\tb", false), b"a[201~\r\tb");
    }

    #[core::prelude::v1::test]
    fn output_joins_by_offset_and_answers_queries() {
        let mut v = TermView::new(20, 4);
        assert!(v.feed(0, b"hello").is_empty());
        // A repeat of bytes already seen is skipped; the new tail is applied.
        v.feed(3, b"lo world");
        assert_eq!(v.end, 11);
        let pal = TermPalette::catppuccin(true, hex(0xffffff), hex(0));
        let first = v.lines(&pal, &font("mono"), false)[0].clone();
        assert_eq!(first.0.trim_end(), "hello world");
        let cursor = |line: &[TextRun]| line.iter().any(|r| r.background_color.is_some());
        assert!(cursor(&first.1) && !cursor(&v.lines(&pal, &font("mono"), true)[0].1));
        // A cursor position query gets an answer to send back.
        let reply = v.feed(11, b"\x1b[6n");
        assert_eq!(reply, b"\x1b[1;12R");
    }

    #[core::prelude::v1::test]
    fn a_replay_answers_only_what_nobody_has_seen() {
        // The last 19 of 100 bytes: a cursor position query after each word.
        let output = b"hello\x1b[6n world\x1b[6n";
        let replay = |seen| TermView::replay(20, 4, output, 100, seen);
        assert_eq!(replay(0).1, b"\x1b[1;6R\x1b[1;12R");
        assert_eq!(replay(90).1, b"\x1b[1;12R");
        assert!(replay(u64::MAX).1.is_empty());
        let v = replay(90).0;
        let pal = TermPalette::catppuccin(true, hex(0xffffff), hex(0));
        let first = &v.lines(&pal, &font("mono"), false)[0].0;
        assert_eq!(first.trim_end(), "hello world");
        assert_eq!(v.end, 100);
    }

    #[core::prelude::v1::test]
    fn mouse_reports_and_wheel() {
        let sgr = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        assert_eq!(mouse_report(sgr, 0, 4, 2, true).unwrap(), b"\x1b[<0;5;3M");
        assert_eq!(mouse_report(sgr, 0, 4, 2, false).unwrap(), b"\x1b[<0;5;3m");
        let x10 = TermMode::MOUSE_REPORT_CLICK;
        assert_eq!(
            mouse_report(x10, 0, 0, 0, true).unwrap(),
            [0x1b, b'[', b'M', 32, 33, 33]
        );
        assert_eq!(
            wheel_bytes(sgr, 2, 0, 0).unwrap(),
            b"\x1b[<64;1;1M\x1b[<64;1;1M"
        );
        let alt = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL;
        assert_eq!(wheel_bytes(alt, -1, 0, 0).unwrap(), b"\x1b[B");
        assert_eq!(wheel_bytes(TermMode::empty(), 3, 0, 0), None);
    }

    #[core::prelude::v1::test]
    fn a_drag_selects_text() {
        let mut v = TermView::new(20, 4);
        v.feed(0, b"hello world\r\nsecond");
        assert_eq!(v.selected_text(), None);
        v.select_start(6, 0);
        v.select_to(10, 0);
        assert_eq!(v.selected_text().as_deref(), Some("world"));
        // Across lines, and past the edge.
        v.select_to(99, 1);
        assert_eq!(v.selected_text().as_deref(), Some("world\nsecond"));
        v.clear_selection();
        assert_eq!(v.selected_text(), None);
    }
}
