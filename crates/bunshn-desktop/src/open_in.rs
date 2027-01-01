//! "Open in": a file, a line of a diff or a thread's folder in an editor, the file manager or a
//! terminal of this computer. The files of a thread on another machine are not here, so its menu
//! leads to Bunshn's own viewer and terminal instead.
//!
//! Programs are started directly, by their full path and never through a shell: a file name
//! cannot turn into a command. Agents have no tool for this.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use bunshn_client::review::Comment;
use bunshn_protocol::DiffLine;
use gpui_kit::component::{
    Icon, Sizable as _, Size, WindowExt as _,
    button::Button,
    menu::{PopupMenu, PopupMenuItem},
    notification::Notification,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::files::in_folder;
use crate::keymap::{Cmd, hint};
use crate::settings::PanelTab;
use crate::sidebar::{icon, monogram};
use crate::theme::{self, palette};
use crate::windows::UpdateAt as _;

/// Line and column, from 1.
type At = (u32, u32);

/// What the user pointed at in the open thread: a path as the server names it, or else the
/// thread's folder.
#[derive(Clone, Default)]
pub(crate) struct Place {
    pub path: Option<String>,
    pub at: Option<At>,
}

/// The diff line a menu was opened on: file, hunk and line.
pub(crate) type OnLine = (usize, usize, usize);

#[derive(Default)]
pub(crate) struct OpenIn {
    /// The editors and the terminal of this computer, looked for when first needed.
    found: Option<Rc<Found>>,
    menu: Option<Menu>,
}

struct Menu {
    window: AnyWindowHandle,
    at: Point<Pixels>,
    view: Entity<PopupMenu>,
    line: Option<OnLine>,
    _closed: Subscription,
}

struct Found {
    editors: Vec<Program>,
    terminal: Option<Program>,
}

#[derive(Clone, Debug, PartialEq)]
struct Program {
    name: String,
    exe: PathBuf,
    takes: Takes,
}

/// How a program is told what to open.
#[derive(Clone, Debug, PartialEq)]
enum Takes {
    /// `--goto file:line:column`
    Goto,
    /// `file:line:column`
    Suffix,
    /// `--line n file`
    Line,
    /// The user's own words, with `{file}` and `{line}`.
    Own(Vec<String>),
    /// Nothing: it starts in the folder, with these words.
    Folder(&'static [&'static str]),
}

/// What is really there to open.
#[derive(Clone, Debug, PartialEq)]
struct Target {
    path: PathBuf,
    file: bool,
    at: Option<At>,
}

impl Program {
    fn args(&self, t: &Target) -> Vec<OsString> {
        let path = t.path.clone().into_os_string();
        let (line, column) = t.at.unwrap_or((1, 1));
        let placed = || {
            let mut s = path.clone();
            s.push(format!(":{line}:{column}"));
            s
        };
        match &self.takes {
            Takes::Folder(words) => words.iter().map(OsString::from).collect(),
            _ if !t.file => vec![path],
            Takes::Goto => vec!["--goto".into(), placed()],
            Takes::Suffix => vec![placed()],
            Takes::Line => vec!["--line".into(), line.to_string().into(), path],
            Takes::Own(words) => {
                let named = words.iter().any(|w| w.contains("{file}"));
                let mut args: Vec<_> = words.iter().map(|w| fill(w, &path, line)).collect();
                args.extend((!named).then_some(path));
                args
            }
        }
    }

    #[allow(clippy::disallowed_methods)]
    fn start(&self, t: &Target) -> Result<(), String> {
        if !self.exe.is_absolute() {
            return Err("not a full path".into());
        }
        let mut cmd = smol::process::Command::new(&self.exe);
        cmd.args(self.args(t))
            // Set when Bunshn was started from an editor's terminal. With it VS Code would run
            // the file it is given as a script.
            .env_remove("ELECTRON_RUN_AS_NODE");
        let terminal = matches!(self.takes, Takes::Folder(_));
        if terminal {
            cmd.current_dir(&t.path);
        } else {
            let null = std::process::Stdio::null;
            cmd.stdin(null()).stdout(null()).stderr(null());
        }
        #[cfg(windows)]
        {
            use smol::process::windows::CommandExt as _;
            use windows_sys::Win32::System::Threading::{CREATE_NEW_CONSOLE, CREATE_NO_WINDOW};
            cmd.creation_flags(if terminal {
                CREATE_NEW_CONSOLE
            } else {
                CREATE_NO_WINDOW
            });
        }
        cmd.spawn().map(drop).map_err(|e| e.to_string())
    }
}

/// A word of the user's command with its places filled in. The path goes in last: a file may be
/// called `{line}`.
fn fill(word: &str, path: &OsString, line: u32) -> OsString {
    let word = word.replace("{line}", &line.to_string());
    let mut out = OsString::new();
    for (i, part) in word.split("{file}").enumerate() {
        if i > 0 {
            out.push(path);
        }
        out.push(part);
    }
    out
}

/// The program of the settings' field: its full path (in quotes if it has spaces), then words
/// with `{file}` and `{line}`. `None` if the field is empty.
fn own_program(text: &str) -> Option<Result<Program, &'static str>> {
    let mut words = Vec::new();
    let (mut word, mut quoted, mut any) = (String::new(), false, false);
    for c in text.trim().chars() {
        match c {
            '"' => (quoted, any) = (!quoted, true),
            c if c.is_whitespace() && !quoted => {
                if std::mem::take(&mut any) {
                    words.push(std::mem::take(&mut word));
                }
            }
            c => {
                word.push(c);
                any = true;
            }
        }
    }
    if any {
        words.push(word);
    }
    if words.is_empty() {
        return None;
    }
    let exe = PathBuf::from(words.remove(0));
    let script = exe.extension().is_some_and(|e| {
        let e = e.to_string_lossy().to_ascii_lowercase();
        matches!(e.as_str(), "cmd" | "bat" | "ps1")
    });
    Some(if !exe.is_absolute() || !exe.is_file() {
        Err("No program there. It needs a full path, in quotes if it has spaces.")
    } else if script {
        Err("That is a script. Name the program that it starts.")
    } else {
        let name = exe.file_stem().unwrap_or_default().to_string_lossy();
        Ok(Program {
            name: name.into_owned(),
            exe,
            takes: Takes::Own(words),
        })
    })
}

/// What is wrong with the settings' field, if anything.
pub(crate) fn own_problem(text: &str) -> Option<&'static str> {
    own_program(text)?.err()
}

// ---- finding programs -----------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum System {
    Windows,
    Mac,
    Linux,
}

const HERE: System = if cfg!(windows) {
    System::Windows
} else if cfg!(target_os = "macos") {
    System::Mac
} else {
    System::Linux
};

struct Known {
    name: &'static str,
    takes: Takes,
    /// In a folder that programs are installed in. JetBrains names its own by version, so theirs
    /// is what follows that name.
    windows: &'static str,
    mac: &'static str,
    /// Its command on the search path.
    commands: &'static [&'static str],
}

const fn known(
    name: &'static str,
    takes: Takes,
    windows: &'static str,
    mac: &'static str,
    commands: &'static [&'static str],
) -> Known {
    Known {
        name,
        takes,
        windows,
        mac,
        commands,
    }
}

static EDITORS: [Known; 11] = [
    known(
        "VS Code",
        Takes::Goto,
        "Microsoft VS Code/Code.exe",
        "Visual Studio Code.app/Contents/Resources/app/bin/code",
        &["code"],
    ),
    known(
        "Cursor",
        Takes::Goto,
        "cursor/Cursor.exe",
        "Cursor.app/Contents/Resources/app/bin/cursor",
        &["cursor"],
    ),
    // `zed` is also the event daemon of ZFS.
    known(
        "Zed",
        Takes::Suffix,
        "Zed/bin/zed.exe",
        "Zed.app/Contents/MacOS/cli",
        &["zeditor", "zed"],
    ),
    known(
        "RustRover",
        Takes::Line,
        "bin/rustrover64.exe",
        "RustRover.app/Contents/MacOS/rustrover",
        &["rustrover"],
    ),
    known(
        "IntelliJ IDEA",
        Takes::Line,
        "bin/idea64.exe",
        "IntelliJ IDEA.app/Contents/MacOS/idea",
        &["idea"],
    ),
    known(
        "PyCharm",
        Takes::Line,
        "bin/pycharm64.exe",
        "PyCharm.app/Contents/MacOS/pycharm",
        &["pycharm"],
    ),
    known(
        "WebStorm",
        Takes::Line,
        "bin/webstorm64.exe",
        "WebStorm.app/Contents/MacOS/webstorm",
        &["webstorm"],
    ),
    known(
        "CLion",
        Takes::Line,
        "bin/clion64.exe",
        "CLion.app/Contents/MacOS/clion",
        &["clion"],
    ),
    known(
        "GoLand",
        Takes::Line,
        "bin/goland64.exe",
        "GoLand.app/Contents/MacOS/goland",
        &["goland"],
    ),
    known(
        "PhpStorm",
        Takes::Line,
        "bin/phpstorm64.exe",
        "PhpStorm.app/Contents/MacOS/phpstorm",
        &["phpstorm"],
    ),
    known(
        "Rider",
        Takes::Line,
        "bin/rider64.exe",
        "Rider.app/Contents/MacOS/rider",
        &["rider"],
    ),
];

/// The folders that programs are looked for in.
struct Places {
    installed: Vec<PathBuf>,
    search: Vec<PathBuf>,
}

impl Places {
    fn here() -> Self {
        let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
        let home = var("HOME").unwrap_or_default();
        let installed = match HERE {
            System::Windows => [var("LOCALAPPDATA").map(|d| d.join("Programs"))]
                .into_iter()
                .chain([var("ProgramFiles")])
                .flatten()
                .collect(),
            System::Mac => vec!["/Applications".into(), home.join("Applications")],
            System::Linux => Vec::new(),
        };
        let path = std::env::var_os("PATH").unwrap_or_default();
        let mut search: Vec<PathBuf> = std::env::split_paths(&path).collect();
        if HERE == System::Linux {
            search.push(home.join(".local/share/JetBrains/Toolbox/scripts"));
        }
        search.retain(|d| d.is_absolute() && !d.ends_with("sbin"));
        Self { installed, search }
    }

    fn find(&self, k: &Known, system: System) -> Option<PathBuf> {
        let installed = |rest: &str| {
            let mut at = self.installed.iter().map(|d| d.join(rest));
            at.find(|p| p.is_file())
        };
        match system {
            System::Mac => installed(k.mac).or_else(|| self.command(k)),
            System::Linux => self.command(k),
            System::Windows if k.takes == Takes::Line => {
                let inside = |d: PathBuf| std::fs::read_dir(d).into_iter().flatten().flatten();
                let mut all: Vec<_> = self
                    .installed
                    .iter()
                    .flat_map(|d| [d.join("JetBrains"), d.clone()])
                    .flat_map(inside)
                    .map(|e| e.path().join(k.windows))
                    .filter(|p| p.is_file())
                    .collect();
                // The newest of several versions.
                all.sort();
                all.pop()
            }
            System::Windows => installed(k.windows).or_else(|| {
                // The command on the search path is a script beside or below the program.
                let exe = Path::new(k.windows).file_name()?;
                let of = |d: &PathBuf| {
                    let mut names = k.commands.iter();
                    let has = names.any(|c| {
                        d.join(format!("{c}.cmd")).is_file() || d.join(format!("{c}.exe")).is_file()
                    });
                    let mut up = d.ancestors().take(4).filter(|_| has);
                    up.find_map(|a| Some(a.join(exe)).filter(|p| p.is_file()))
                };
                self.search.iter().find_map(of)
            }),
        }
    }

    fn command(&self, k: &Known) -> Option<PathBuf> {
        self.on_path(k.commands)
    }

    fn on_path(&self, names: &[&str]) -> Option<PathBuf> {
        names.iter().find_map(|n| {
            let mut at = self.search.iter().map(|d| d.join(n));
            at.find(|p| p.is_file())
        })
    }

    fn editors(&self, system: System) -> Vec<Program> {
        let find = |k: &Known| {
            Some(Program {
                name: k.name.into(),
                exe: self.find(k, system)?,
                takes: k.takes.clone(),
            })
        };
        EDITORS.iter().filter_map(find).collect()
    }

    fn terminal(&self) -> Option<Program> {
        let made = |exe: PathBuf, words| Program {
            name: "Terminal".into(),
            exe,
            takes: Takes::Folder(words),
        };
        match HERE {
            System::Windows => {
                let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
                // A folder's name never goes on its command line: `;` starts a new command there.
                let wt = var("LOCALAPPDATA")?.join(r"Microsoft\WindowsApps\wt.exe");
                // An alias of the Store, which cannot be followed.
                if wt.symlink_metadata().is_ok() {
                    return Some(made(wt, &["-d", "."]));
                }
                let shell = r"System32\WindowsPowerShell\v1.0\powershell.exe";
                let shell = var("SystemRoot")?.join(shell);
                shell.is_file().then(|| made(shell, &[]))
            }
            System::Mac => Some(made("/usr/bin/open".into(), &["-a", "Terminal", "."])),
            System::Linux => {
                const TERMINALS: [&str; 7] = [
                    "x-terminal-emulator",
                    "gnome-terminal",
                    "konsole",
                    "kitty",
                    "alacritty",
                    "foot",
                    "xterm",
                ];
                self.on_path(&TERMINALS).map(|exe| made(exe, &[]))
            }
        }
    }
}

// ---- paths ----------------------------------------------------------------------------------

/// The full path of a place as its machine writes it, and the folder of the project it is in.
/// `None` if it leads out of there.
fn full_path(root: &str, folders: &[String], path: Option<&str>) -> Option<(String, String)> {
    if root.is_empty() {
        return None;
    }
    // The machine's own rule, not this one's.
    let windows = !root.starts_with('/');
    let write = |p: String| {
        if windows { p.replace('/', "\\") } else { p }
    };
    let Some(path) = path.filter(|p| !p.is_empty()) else {
        return Some((write(root.to_owned()), write(root.to_owned())));
    };
    let (base, rest) = match folders.iter().find(|f| *f == path) {
        Some(f) => (f.as_str(), ""),
        None => in_folder(folders, path).unwrap_or((root, path)),
    };
    let odd = |part: &str| part == ".." || (windows && part.contains([':', '\\']));
    if rest.starts_with('/') || rest.split('/').any(odd) {
        return None;
    }
    let base = write(base.to_owned());
    if rest.is_empty() {
        return Some((base.clone(), base));
    }
    let slash = if windows { '\\' } else { '/' };
    let full = format!(
        "{}{slash}{}",
        base.trim_end_matches(slash),
        write(rest.into())
    );
    Some((full, base))
}

/// What there is of `path`: the file, or for one that is gone the nearest folder up to `base`.
fn target(path: &Path, base: &Path, at: Option<At>) -> Option<Target> {
    if path.is_file() {
        return Some(Target {
            path: path.into(),
            file: true,
            at,
        });
    }
    let mut up = path.ancestors().take_while(|a| a.starts_with(base));
    up.find(|a| a.is_dir()).map(|folder| Target {
        path: folder.into(),
        file: false,
        at: None,
    })
}

/// The line to open for line `k` of a hunk: its own, or for a deleted one the nearest that is
/// still there.
pub(crate) fn line_there(lines: &[DiffLine], k: usize, start: u32) -> u32 {
    let there = |i: usize| lines.get(i).and_then(|l| l.new_line);
    let near = (0..lines.len()).find_map(|d| there(k + d).or_else(|| there(k.checked_sub(d)?)));
    near.unwrap_or(start).max(1)
}

// ---- the app --------------------------------------------------------------------------------

#[derive(Clone)]
enum How {
    Editor(Program),
    Terminal(Program),
    FileManager,
}

const FILE_MANAGER: &str = match HERE {
    System::Windows => "File Explorer",
    System::Mac => "Finder",
    System::Linux => "File manager",
};

type Act = Box<dyn Fn(&mut BunshnApp, &mut Window, &mut Context<BunshnApp>)>;

/// An entry of these menus.
struct Entry {
    lead: Lead,
    label: SharedString,
    key: Option<String>,
    off: bool,
    act: Act,
}

#[derive(Clone)]
enum Lead {
    Icon(&'static str),
    /// A tile with the editor's first letter: its logo is not ours to ship.
    Letter(usize),
}

impl Entry {
    fn new(
        lead: Lead,
        label: impl Into<SharedString>,
        act: impl Fn(&mut BunshnApp, &mut Window, &mut Context<BunshnApp>) + 'static,
    ) -> Self {
        Self {
            lead,
            label: label.into(),
            key: None,
            off: false,
            act: Box::new(act),
        }
    }

    fn key(mut self, cmd: Cmd, cx: &App) -> Self {
        self.key = hint(cmd, cx);
        self
    }

    fn item(self, app: &Entity<BunshnApp>) -> PopupMenuItem {
        let Self {
            lead,
            label,
            key,
            off,
            act,
        } = self;
        let (app, name) = (app.clone(), label.clone());
        PopupMenuItem::element(move |_, cx| {
            let pal = palette(cx);
            let lead = match &lead {
                Lead::Icon(glyph) => div()
                    .w(px(16.))
                    .flex()
                    .justify_center()
                    .child(small(icon(glyph), &pal))
                    .into_any_element(),
                Lead::Letter(ix) => {
                    let tone = [pal.info, pal.muted_fg, pal.warning_fg][ix % 3];
                    let first = label.chars().next().unwrap_or_default();
                    monogram(&first.to_uppercase().to_string(), 16., tone).into_any_element()
                }
            };
            div()
                .debug_selector(|| format!("open-in {label}"))
                .flex()
                .flex_1()
                .items_center()
                .gap(px(10.))
                .when(off, |d| d.opacity(0.5))
                .child(lead)
                .child(div().flex_1().child(label.clone()))
                .when_some(key.clone(), |d, key| {
                    d.child(
                        div()
                            .pl(px(16.))
                            .text_size(px(theme::text::SM))
                            .text_color(pal.muted_fg)
                            .child(key),
                    )
                })
        })
        .accessibility_label(name)
        .disabled(off)
        .on_click(move |_, window, cx| app.update(cx, |app, cx| act(app, window, cx)))
    }
}

fn small(i: Icon, pal: &theme::Palette) -> Icon {
    i.with_size(Size::Size(px(theme::glyph::MD)))
        .text_color(pal.muted_fg)
}

/// A group of entries; a line stands between groups.
#[derive(Default)]
pub(crate) struct Section {
    title: Option<String>,
    entries: Vec<Entry>,
}

impl BunshnApp {
    /// Whether the open thread's files are on this computer. A server in WSL or behind an address
    /// is another machine.
    fn on_this_computer(&self) -> bool {
        self.selected_thread().is_some_and(|t| {
            let env = self.env_of_project(&t.project_id);
            matches!(env.cfg.kind, crate::env::Kind::Local)
        })
    }

    /// The line of the diff that the open menu is about.
    pub(crate) fn menu_line(&self) -> Option<OnLine> {
        self.open_in.menu.as_ref()?.line
    }

    /// The menu of a line in the diff: comment, revert, and where to open the file.
    pub(crate) fn diff_line_menu(
        &mut self,
        line: OnLine,
        comment: Option<Comment>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (i, j, k) = line;
        let Some(f) = self.diff.files.get(i) else {
            return;
        };
        let Some(h) = f.hunks.get(j) else { return };
        let place = Place {
            path: Some(f.path.clone()),
            at: Some((line_there(&h.lines, k, h.new_start), 1)),
        };
        let mut first = Section::default();
        if let Some(c) = comment {
            first.entries.push(Entry::new(
                Lead::Icon("message-square-plus"),
                "Comment",
                move |app, window, cx| app.start_comment(PanelTab::Diff, c.clone(), window, cx),
            ));
        }
        if self.can_undo(i, j) {
            let key = (f.path.clone(), h.old_start, h.new_start);
            let mut undo = Entry::new(
                Lead::Icon("undo-2"),
                "Revert this change",
                move |app, window, cx| app.revert_drawn_hunk(&key, window, cx),
            );
            undo.off = !self.idle();
            first.entries.push(undo);
        }
        self.open_in_menu(place, Some((line, first)), at, window, cx);
    }

    /// The menu for `place` of the open thread, its corner at `at`.
    pub(crate) fn open_in_menu(
        &mut self,
        place: Place,
        line: Option<(OnLine, Section)>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (on, first) = line.map_or((None, Section::default()), |(on, s)| (Some(on), s));
        let full = full_path(
            &self.thread_root(),
            &self.thread_folders(),
            place.path.as_deref(),
        );
        let Some((path, base)) = full else {
            return;
        };
        let copy = path.clone();
        let last = Section {
            title: None,
            entries: vec![Entry::new(
                Lead::Icon("copy"),
                "Copy path",
                move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copy.clone())),
            )],
        };
        if !self.on_this_computer() {
            let mut there = self.elsewhere(place, cx);
            there.entries.extend(last.entries);
            let machine = Some((self.current_env().cfg.name.clone(), base));
            return self.show_menu(at, on, vec![first, there], machine, window, cx);
        }
        let thread = self.selected.clone();
        self.with_programs(
            path,
            base,
            place.at,
            window,
            cx,
            move |app, target, window, cx| {
                if app.selected != thread {
                    return;
                }
                let sections = match target {
                    Some(t) => vec![first, app.programs(t, cx), last],
                    None => vec![first, last],
                };
                app.show_menu(at, on, sections, None, window, cx)
            },
        );
    }

    /// Bunshn's own viewer and terminal, for files on another machine.
    fn elsewhere(&self, place: Place, cx: &App) -> Section {
        let show = Entry::new(
            Lead::Icon("folder-tree"),
            "Show in Files",
            move |app, window, cx| app.show_in_files(place.clone(), window, cx),
        );
        let shell = Entry::new(
            Lead::Icon("square-terminal"),
            "Terminal here",
            |app, window, cx| app.pick_terminal(0, window, cx),
        );
        Section {
            title: None,
            entries: vec![
                show.key(Cmd::OpenEditor, cx),
                shell.key(Cmd::ToggleTerminal, cx),
            ],
        }
    }

    fn show_in_files(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        match place {
            Place {
                path: Some(path),
                at: Some((line, column)),
            } => self.open_file_at(path, line - 1, column - 1, window, cx),
            _ => self.set_panel_tab(PanelTab::Files, window, cx),
        }
    }

    /// The programs that can open `t`.
    fn programs(&self, t: Target, cx: &App) -> Section {
        let name = t.path.file_name().unwrap_or(t.path.as_os_str());
        let name = name.to_string_lossy();
        let title = match t.at {
            Some((line, _)) => format!("Open {name} at line {line} in"),
            None => format!("Open {name} in"),
        };
        let start = |lead, label: String, how: How| {
            let t = t.clone();
            Entry::new(lead, label, move |app, window, cx| {
                app.start(how.clone(), t.clone(), window, cx)
            })
        };
        let editors = self.editors();
        let used = self.last_editor(&editors);
        let mut entries: Vec<Entry> = editors
            .iter()
            .enumerate()
            .map(|(ix, p)| {
                let e = start(Lead::Letter(ix), p.name.clone(), How::Editor(p.clone()));
                if Some(ix) == used {
                    e.key(Cmd::OpenEditor, cx)
                } else {
                    e
                }
            })
            .collect();
        entries.push(start(
            Lead::Icon("folder"),
            FILE_MANAGER.into(),
            How::FileManager,
        ));
        let shell = self.open_in.found.as_ref();
        let shell = shell.and_then(|f| f.terminal.clone()).filter(|_| !t.file);
        entries.extend(shell.map(|p| {
            start(
                Lead::Icon("square-terminal"),
                p.name.clone(),
                How::Terminal(p),
            )
        }));
        Section {
            title: Some(title),
            entries,
        }
    }

    /// The editors found, and the user's own.
    fn editors(&self) -> Vec<Program> {
        let found = self.open_in.found.as_ref();
        let mut list = found.map_or_else(Vec::new, |f| f.editors.clone());
        list.extend(own_program(&self.settings.own_editor).and_then(Result::ok));
        list
    }

    /// The editor used last, else the first one.
    fn last_editor(&self, list: &[Program]) -> Option<usize> {
        let used = list
            .iter()
            .position(|p| p.name == self.settings.last_editor);
        used.or((!list.is_empty()).then_some(0))
    }

    /// Look for programs, if not done yet, and for what is at `path`. Then go on.
    fn with_programs(
        &mut self,
        path: String,
        base: String,
        at: Option<At>,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Option<Target>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let look = self.open_in.found.is_none();
        cx.spawn_in(window, async move |app, cx| {
            let (found, target) = smol::unblock(move || {
                let found = look.then(|| {
                    let places = Places::here();
                    Found {
                        editors: places.editors(HERE),
                        terminal: places.terminal(),
                    }
                });
                (found, target(path.as_ref(), base.as_ref(), at))
            })
            .await;
            let _ = app.update_at(cx, |app, window, cx| {
                if let Some(found) = found {
                    app.open_in.found = Some(Rc::new(found));
                }
                then(app, target, window, cx)
            });
        })
        .detach();
    }

    fn show_menu(
        &mut self,
        at: Point<Pixels>,
        line: Option<OnLine>,
        sections: Vec<Section>,
        machine: Option<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let app = cx.entity();
        let before = window.focused(cx);
        let view = PopupMenu::build(window, cx, move |mut menu, _, _| {
            // Where the keyboard goes back to.
            if let Some(before) = before {
                menu = menu.action_context(before);
            }
            menu = menu.min_w(px(250.));
            let mut machine = machine;
            for s in sections {
                if s.entries.is_empty() {
                    continue;
                }
                menu = menu.separator();
                // Named where its own entries begin, below those of the line.
                let own = matches!(s.entries[0].lead, Lead::Icon("folder-tree"));
                if let Some((name, folder)) = machine.take_if(|_| own) {
                    menu = menu.item(machine_row(name, folder)).separator();
                }
                if let Some(title) = s.title {
                    menu = menu.label(title);
                }
                for e in s.entries {
                    menu = menu.item(e.item(&app));
                }
            }
            menu
        });
        view.focus_handle(cx).focus(window, cx);
        let closed = cx.subscribe(&view, |app, view, _: &DismissEvent, cx| {
            app.open_in.menu.take_if(|m| m.view == view);
            cx.notify();
        });
        self.open_in.menu = Some(Menu {
            window: window.window_handle(),
            at,
            view,
            line,
            _closed: closed,
        });
        cx.notify();
    }

    pub(crate) fn render_open_in(&self, window: &Window) -> Option<AnyElement> {
        let here = window.window_handle();
        let menu = self.open_in.menu.as_ref().filter(|m| m.window == here)?;
        let at = anchored()
            .position(menu.at)
            .snap_to_window_with_margin(px(8.))
            .child(menu.view.clone());
        Some(deferred(at).with_priority(1).into_any_element())
    }

    /// A button that opens the menu under itself.
    pub(crate) fn open_in_button(
        &self,
        button: Button,
        place: impl Fn(&Self, &App) -> Place + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let corner = Rc::new(std::cell::Cell::new(Point::default()));
        let seen = corner.clone();
        div()
            .flex_none()
            .relative()
            .child(
                canvas(move |b, _, _| seen.set(b.bottom_left()), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(button.on_click(cx.listener(move |app, _, window, cx| {
                let place = place(app, cx);
                let at = corner.get() + point(px(0.), px(4.));
                app.open_in_menu(place, None, at, window, cx)
            })))
    }

    /// Ctrl+Shift+E: the file in the viewer, or else the thread's folder, in the editor used last.
    pub(crate) fn open_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_none() || self.draft.is_some() || self.view != crate::View::Chat {
            return;
        }
        let shown = self.settings.places.on_show(PanelTab::Files);
        let place = match shown {
            true => self.file_place(cx),
            false => Place::default(),
        };
        if !self.on_this_computer() {
            return self.show_in_files(place, window, cx);
        }
        let folders = self.thread_folders();
        let Some((path, base)) = full_path(&self.thread_root(), &folders, place.path.as_deref())
        else {
            return;
        };
        self.with_programs(
            path,
            base,
            place.at,
            window,
            cx,
            |app, target, window, cx| {
                let editors = app.editors();
                let used = app.last_editor(&editors);
                match (used, target) {
                    (Some(ix), Some(t)) => {
                        app.start(How::Editor(editors[ix].clone()), t, window, cx)
                    }
                    (None, _) => window.push_notification(
                        Notification::warning(
                            "No editor found. You can name one in Settings > Appearance.",
                        ),
                        cx,
                    ),
                    (_, None) => window.push_notification(
                        Notification::warning("The folder of this thread is gone"),
                        cx,
                    ),
                }
            },
        );
    }

    #[allow(clippy::disallowed_methods)]
    fn start(&mut self, how: How, t: Target, window: &mut Window, cx: &mut Context<Self>) {
        let program = match how {
            How::FileManager if t.file => return cx.reveal_path(&t.path),
            // On a Mac, opening a folder called `x.app` would start it.
            How::FileManager if HERE != System::Mac => return cx.open_with_system(&t.path),
            How::FileManager => Program {
                name: FILE_MANAGER.into(),
                exe: "/usr/bin/open".into(),
                takes: Takes::Own(vec!["-a".into(), "Finder".into()]),
            },
            How::Editor(p) => {
                if self.settings.last_editor != p.name {
                    self.settings.last_editor = p.name.clone();
                    self.save_settings();
                }
                p
            }
            How::Terminal(p) => p,
        };
        cx.spawn_in(window, async move |_, cx| {
            let (name, exe) = (program.name.clone(), program.exe.clone());
            let started = smol::unblock(move || program.start(&t)).await;
            if let Err(why) = started {
                let text = format!("{name} did not start ({}): {why}", exe.display());
                let _ = cx.update(|window, cx| {
                    window.push_notification(Notification::error(text).autohide(false), cx)
                });
            }
        })
        .detach();
    }
}

/// The first line of a remote thread's menu.
fn machine_row(name: String, folder: String) -> PopupMenuItem {
    let label = format!("{name}, {folder}");
    PopupMenuItem::element(move |_, cx| {
        let pal = palette(cx);
        div()
            .flex()
            .flex_1()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .w(px(16.))
                    .flex()
                    .justify_center()
                    .child(small(icon("server"), &pal)),
            )
            .child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.foreground)
                    .child(name.clone()),
            )
            .child(
                div()
                    .px(px(16.))
                    .font_family(theme::mono())
                    .text_size(px(theme::text::SM))
                    .text_color(pal.muted_fg)
                    .child(crate::shell::ellipsize_middle(&folder, 38)),
            )
    })
    .accessibility_label(label)
    .disabled(true)
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{
        DiffLineKind, FileDiff, FileStatus, Hunk, Project, ProjectId, Workspace,
    };
    use core::prelude::v1::test;

    use super::*;
    use crate::drawn;
    use crate::env::{EnvConfig, Kind};

    fn program(takes: Takes) -> Program {
        Program {
            name: "x".into(),
            exe: "x".into(),
            takes,
        }
    }

    fn known(name: &str) -> Program {
        let k = EDITORS.iter().find(|k| k.name == name).unwrap();
        program(k.takes.clone())
    }

    #[test]
    fn each_editor_gets_the_file_and_line_in_its_own_way() {
        let own = |s: &[&str]| program(Takes::Own(s.iter().map(|s| (*s).to_owned()).collect()));
        // No name may turn into an option, a second argument or a command.
        for name in [
            "a&b.rs",
            "-x.rs",
            "100%.txt",
            "a b;c.rs",
            "{line}",
            "\"q\" $(x).rs",
        ] {
            let p = format!("/p/{name}");
            let file = Target {
                path: PathBuf::from(&p),
                file: true,
                at: Some((23, 4)),
            };
            let folder = Target {
                file: false,
                at: None,
                ..file.clone()
            };
            let table: [(Program, Vec<String>, Vec<String>); 9] = [
                (
                    known("VS Code"),
                    vec!["--goto".into(), format!("{p}:23:4")],
                    vec![p.clone()],
                ),
                (
                    known("Cursor"),
                    vec!["--goto".into(), format!("{p}:23:4")],
                    vec![p.clone()],
                ),
                (known("Zed"), vec![format!("{p}:23:4")], vec![p.clone()]),
                (
                    known("RustRover"),
                    vec!["--line".into(), "23".into(), p.clone()],
                    vec![p.clone()],
                ),
                (
                    known("IntelliJ IDEA"),
                    vec!["--line".into(), "23".into(), p.clone()],
                    vec![p.clone()],
                ),
                (
                    own(&["{file}:{line}"]),
                    vec![format!("{p}:23")],
                    vec![p.clone()],
                ),
                (
                    own(&["-n", "+{line}", "{file}"]),
                    vec!["-n".into(), "+23".into(), p.clone()],
                    vec![p.clone()],
                ),
                (own(&["-n"]), vec!["-n".into(), p.clone()], vec![p.clone()]),
                // A terminal is started in the folder, which it is never told by name.
                (
                    program(Takes::Folder(&["-d", "."])),
                    vec!["-d".into(), ".".into()],
                    vec!["-d".into(), ".".into()],
                ),
            ];
            for (program, for_file, for_folder) in table {
                let what = &program.takes;
                assert_eq!(program.args(&file), as_os(&for_file), "{what:?} {name}");
                assert_eq!(program.args(&folder), as_os(&for_folder), "{what:?} {name}");
            }
        }
    }

    fn as_os(list: &[String]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn only_a_program_with_a_full_path_is_started() {
        let here = std::env::current_exe().unwrap();
        let here = here.to_str().unwrap();
        assert!(own_program("  ").is_none());
        let p = own_program(&format!("\"{here}\" -g \"a b\" {{file}}:{{line}}"));
        let p = p.unwrap().unwrap();
        assert_eq!(p.exe, Path::new(here));
        assert_eq!(
            p.takes,
            Takes::Own(vec!["-g".into(), "a b".into(), "{file}:{line}".into()])
        );
        assert!(own_program("notepad {file}").unwrap().is_err());

        let dir = std::env::temp_dir().join(format!("bunshn-own-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("code.CMD");
        std::fs::write(&script, "").unwrap();
        let named = format!("\"{}\" {{file}}", script.display());
        assert!(own_problem(&named).unwrap().contains("script"));

        let gone = Program {
            exe: dir.join("gone.exe"),
            ..known("Zed")
        };
        let t = target(&dir, &dir, None).unwrap();
        assert!(gone.start(&t).is_err(), "said, not swallowed");
        assert!(known("Zed").start(&t).unwrap_err().contains("full path"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_editors_that_are_there_are_found() {
        let dir = std::env::temp_dir().join(format!("bunshn-found-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let put = |p: &str| {
            let p = dir.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "").unwrap();
        };
        let places = Places {
            installed: vec![dir.join("apps")],
            search: vec![dir.join("bin"), dir.join("Own Code/bin")],
        };
        let found = |system| -> Vec<(String, PathBuf)> {
            let list = places.editors(system).into_iter();
            list.map(|p| (p.name, p.exe.strip_prefix(&dir).unwrap().to_owned()))
                .collect()
        };
        for system in [System::Windows, System::Mac, System::Linux] {
            assert_eq!(found(system), []);
        }
        put("apps/Zed/bin/zed.exe");
        put("apps/JetBrains/RustRover 2025.3/bin/rustrover64.exe");
        put("apps/JetBrains/RustRover 2026.1/bin/rustrover64.exe");
        // Installed elsewhere: the script on the search path leads to it, and is not run itself.
        put("Own Code/bin/code.cmd");
        put("Own Code/Code.exe");
        put("apps/Cursor.app/Contents/Resources/app/bin/cursor");
        put("bin/zeditor");
        put("bin/zed");
        let is = |name: &str, at: &str| (name.to_owned(), PathBuf::from(at));
        assert_eq!(
            found(System::Windows),
            [
                is("VS Code", "Own Code/Code.exe"),
                is("Zed", "apps/Zed/bin/zed.exe"),
                is(
                    "RustRover",
                    "apps/JetBrains/RustRover 2026.1/bin/rustrover64.exe"
                ),
            ]
        );
        assert_eq!(
            found(System::Mac),
            [
                is(
                    "Cursor",
                    "apps/Cursor.app/Contents/Resources/app/bin/cursor"
                ),
                is("Zed", "bin/zeditor"),
            ]
        );
        assert_eq!(found(System::Linux), [is("Zed", "bin/zeditor")]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn paths_are_written_as_on_their_machine_and_stay_in_the_project() {
        let folders = ["C:/lib".to_owned(), "/srv/lib".to_owned()];
        let full = |root: &str, path: &str| full_path(root, &folders, Some(path)).map(|p| p.0);
        let is = |s: &str| Some(s.to_owned());
        assert_eq!(full(r"C:\app", "src/a.rs"), is(r"C:\app\src\a.rs"));
        assert_eq!(full(r"C:\app", "C:/lib/a.rs"), is(r"C:\lib\a.rs"));
        assert_eq!(full(r"C:\app", "C:/lib"), is(r"C:\lib"));
        assert_eq!(
            full("/home/me/app", "src/a.rs"),
            is("/home/me/app/src/a.rs")
        );
        assert_eq!(full("/home/me/app", "/srv/lib/a.rs"), is("/srv/lib/a.rs"));
        assert_eq!(
            full("/home/me/app", r"a\b:c.rs"),
            is(r"/home/me/app/a\b:c.rs")
        );
        for out in ["../a.rs", "src/../../a.rs", "/etc/passwd"] {
            assert_eq!(full(r"C:\app", out), None, "{out}");
            assert_eq!(full("/home/me/app", out), None, "{out}");
        }
        for out in ["D:/a.rs", r"..\a.rs", "a.rs:stream"] {
            assert_eq!(full(r"C:\app", out), None, "{out}");
        }
        assert_eq!(full_path("", &folders, None), None);
        assert_eq!(full_path("/p", &[], None).unwrap().0, "/p");
    }

    #[test]
    fn of_a_file_that_is_gone_only_its_folder_is_offered() {
        let dir = std::env::temp_dir().join(format!("bunshn-gone-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.rs"), "").unwrap();
        let at = Some((3, 1));
        let there = target(&dir.join("src/a.rs"), &dir, at).unwrap();
        assert_eq!((there.file, there.at), (true, at));
        let gone = target(&dir.join("src/b.rs"), &dir, at).unwrap();
        assert_eq!(
            (gone.file, gone.at, gone.path),
            (false, None, dir.join("src"))
        );
        let deep = target(&dir.join("x/y/b.rs"), &dir, at).unwrap();
        assert_eq!(deep.path, dir);
        let base = dir.join("no");
        assert_eq!(target(&base.join("a.rs"), &base, at), None, "never above");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn line(kind: DiffLineKind, old: u32, new: u32) -> DiffLine {
        DiffLine {
            kind,
            old_line: (old > 0).then_some(old),
            new_line: (new > 0).then_some(new),
            text: String::new(),
        }
    }

    #[test]
    fn a_deleted_line_opens_at_the_nearest_one_left() {
        use DiffLineKind::*;
        let lines = [
            line(Context, 7, 7),
            line(Del, 8, 0),
            line(Del, 9, 0),
            line(Del, 10, 0),
            line(Context, 11, 8),
        ];
        let at = |k| line_there(&lines, k, 7);
        assert_eq!([at(0), at(1), at(2), at(3), at(4)], [7, 7, 8, 8, 8]);
        assert_eq!(
            line_there(&lines[1..3], 0, 5),
            5,
            "nothing of the hunk is left"
        );
        assert_eq!(line_there(&lines[1..3], 0, 0), 1, "nor of the file");
    }

    fn window(cx: &mut TestAppContext, kind: Kind) -> (Entity<BunshnApp>, &mut VisualTestContext) {
        let (app, cx) = drawn::app(cx);
        cx.simulate_resize(size(px(1400.), px(900.)));
        app.update(cx, |app, cx| {
            let env = "box".to_owned();
            app.envs[0].cfg = EnvConfig {
                id: env.clone(),
                name: "build-box".into(),
                kind,
            };
            app.put_project(
                env,
                Project {
                    path: "/home/me/demo-app".into(),
                    name: "demo-app".into(),
                    ..drawn::project("p", "main")
                },
            );
            let mut t = drawn::working(1);
            t.status = bunshn_protocol::ThreadStatus::Idle;
            t.project_id = ProjectId("p".into());
            t.workspace = Workspace::Main;
            app.selected = Some(t.id.clone());
            app.threads = vec![t];
            app.open_in.found = Some(Rc::new(Found {
                editors: vec![
                    Program {
                        name: "VS Code".into(),
                        ..known("VS Code")
                    },
                    Program {
                        name: "Zed".into(),
                        ..known("Zed")
                    },
                ],
                terminal: Some(program(Takes::Folder(&[]))),
            }));
            app.settings.places = crate::place::Places::docked(&[PanelTab::Diff]);
            app.diff.files = vec![FileDiff {
                path: "src/settings.rs".into(),
                old_path: None,
                status: FileStatus::Modified,
                additions: 1,
                deletions: 0,
                binary: false,
                truncated: false,
                hunks: vec![Hunk {
                    header: "@@ -20 +20 @@".into(),
                    old_start: 20,
                    new_start: 20,
                    lines: vec![line(DiffLineKind::Context, 20, 20)],
                }],
            }];
            app.diff.layout(false);
            cx.notify();
        });
        (app, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn offers(cx: &mut VisualTestContext, label: &'static str) -> bool {
        let name: &'static str = Box::leak(format!("open-in {label}").into_boxed_str());
        cx.debug_bounds(name).is_some()
    }

    #[gpui_kit::test]
    fn a_thread_on_another_machine_never_offers_an_editor(cx: &mut TestAppContext) {
        let remote = Kind::Ssh {
            host: "build-box".into(),
            command: String::new(),
        };
        let (app, cx) = window(cx, remote);
        app.update_in(cx, |app, window, cx| {
            app.open_in_menu(Place::default(), None, point(px(300.), px(60.)), window, cx)
        });
        draw(cx);
        for label in ["Show in Files", "Terminal here", "Copy path"] {
            assert!(offers(cx, label), "{label}");
        }
        for label in ["VS Code", "Zed", FILE_MANAGER, "Terminal"] {
            assert!(!offers(cx, label), "{label}");
        }
        // Nor does the shortcut start one: it shows the files here.
        app.update_in(cx, |app, window, cx| {
            app.settings.places.open(PanelTab::Diff);
            app.open_editor(window, cx);
            assert!(app.settings.places.on_show(PanelTab::Files));
        });
    }

    #[gpui_kit::test]
    fn a_line_of_the_diff_opens_in_the_editors_found(cx: &mut TestAppContext) {
        let (app, cx) = window(cx, Kind::Local);
        app.update_in(cx, |app, window, cx| {
            app.settings.last_editor = "Zed".into();
            let editors = app.editors();
            assert_eq!(app.last_editor(&editors), Some(1));
            let t = Target {
                path: "/home/me/demo-app/src/settings.rs".into(),
                file: true,
                at: Some((20, 1)),
            };
            let s = app.programs(t, cx);
            assert_eq!(s.title.as_deref(), Some("Open settings.rs at line 20 in"));
            let at = point(px(300.), px(60.));
            app.show_menu(at, Some((0, 0, 0)), vec![s], None, window, cx);
            assert_eq!(app.menu_line(), Some((0, 0, 0)));
        });
        draw(cx);
        for label in ["VS Code", "Zed", FILE_MANAGER] {
            assert!(offers(cx, label), "{label}");
        }
        assert!(!offers(cx, "Terminal"), "not for a file");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(app.read_with(cx, |app, _| app.menu_line()), None);
    }
}
