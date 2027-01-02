//! Command palette (Ctrl+K / Ctrl+P): gpui-kit's `Command` list with our own fuzzy filtering
//! (`filterable(false)`), highlighted matches, grouped rows and a hint footer. Sub-pickers
//! (model, harness, grouping) replace the list in the same palette; Esc goes back, then closes.

use std::collections::HashSet;

use bunshn_client::find;
use bunshn_client::layout::Edge;
use bunshn_protocol::{ProjectId, Snippet, Thread, ThreadHits, ThreadId, ThreadStatus};
use gpui_kit::component::{
    ActiveTheme as _, IndexPath, Sizable as _,
    command::{Command, CommandGroup, CommandItem, CommandState},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::keymap::{Cmd, hint};
use crate::menus::Renamed;
use crate::place::{Places, Spot, Strip};
use crate::search;
use crate::settings::{Group, PanelTab};
use crate::sidebar::{icon, rel_time};
use crate::theme::{Palette, palette};
use crate::windows::KeepWindow as _;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Root,
    Groups,
    Agents,
}

pub struct PaletteUi {
    state: Entity<CommandState>,
    mode: Mode,
    /// The search field has been given focus (done after its first render).
    focused: bool,
    /// Actions of the rows last rendered, by group and row.
    acts: Vec<Vec<Act>>,
}

#[derive(Clone)]
enum Act {
    Thread(ThreadId),
    /// A message that the search found in a thread.
    Message(ThreadId, i64),
    Project(ProjectId),
    Run(Cmd),
    OpenTool(PanelTab),
    MoveTool(PanelTab, Spot),
    CloseTool(PanelTab),
    Rename,
    NewChild,
    Fork,
    AddProject,
    AddEnvironment,
    Share,
    WhatsNew,
    Pick(Mode),
    /// An agent by its name, as the composer's agent select picks it.
    SetAgent(String),
    SetGroup(Group),
    Git(crate::git::GitCmd),
    Archive(ThreadId, bool),
    Settle(ThreadId, bool),
    Compact(ThreadId),
    Goal,
    Clear(ThreadId),
    RefreshTools(ThreadId),
    ShowArchived,
    DeleteThread(ThreadId),
    RemoveProject(ProjectId),
    ProjectFolders(ProjectId),
    RenameProject(ProjectId),
    /// An action of the project, by its name.
    Action(String),
}

type Scored = (&'static str, Vec<(i32, Act, RowSpec)>);

#[derive(Clone)]
enum Right {
    None,
    Text(String),
    Kbd(String),
}

#[derive(Clone)]
struct RowSpec {
    glyph: &'static str,
    label: String,
    hits: Vec<usize>,
    sub: Option<String>,
    right: Right,
    /// Text of a message, in place of the label: it takes the whole row.
    line: Option<Snippet>,
}

/// Threads with matches in what they say that are listed.
const FOUND: usize = 20;

/// Case-insensitive match of `query` in `text`: its letters in order and close together, or else
/// each of its words somewhere, in any order. Returns a score (higher is better) and the matched
/// char indices of `text`. Consecutive runs and word starts score more; late starts less.
pub fn fuzzy(query: &str, text: &str) -> Option<(i32, Vec<usize>)> {
    let q: Vec<char> = query
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if q.is_empty() {
        return Some((0, Vec::new()));
    }
    let t: Vec<char> = text.chars().collect();
    let lower: Vec<char> = text.to_lowercase().chars().collect();
    // Lowercasing can change the length for exotic chars; fall back to no match then.
    if lower.len() != t.len() {
        return None;
    }
    // From each place that it could start at: the first is often a letter of another word.
    let starts = (0..t.len()).filter(|&i| lower[i] == q[0]);
    let close = starts.filter_map(|from| {
        let mut hits = Vec::with_capacity(q.len());
        let mut at = from;
        for &c in &q {
            // Not scattered: at most two skipped chars inside the matched span.
            let last = (from + hits.len() + 2).min(t.len() - 1);
            let found = (at..=last).find(|&i| lower[i] == c)?;
            hits.push(found);
            at = found + 1;
        }
        Some((rate(&t, &hits), hits))
    });
    // The first of equals.
    close.rev().max_by_key(|(score, _)| *score).or_else(|| {
        let hits = all_words(query, text)?;
        Some((rate(&t, &hits) - 10, hits))
    })
}

/// The score of a match at these chars.
fn rate(text: &[char], hits: &[usize]) -> i32 {
    let mut score = -(hits.first().map_or(0, |&i| i as i32).min(10));
    let mut prev = None;
    for &i in hits {
        score += 1;
        if i > 0 && prev == Some(i - 1) {
            score += 5;
        }
        if i == 0 || !text[i - 1].is_alphanumeric() {
            score += 3;
        }
        prev = Some(i);
    }
    score
}

/// Where the words of `query` are in `text`, if all are. One or two letters must start a word: they
/// are inside most texts.
fn all_words(query: &str, text: &str) -> Option<Vec<usize>> {
    let words = query.split(|c: char| !c.is_alphanumeric());
    let mut marks = Vec::new();
    for term in words.flat_map(find::terms) {
        let long = term.text().chars().count() > 2;
        let term = if long { term.anywhere() } else { term };
        let found = term.find_in(text);
        if found.is_empty() {
            return None;
        }
        marks.extend(found);
    }
    let chars = text.char_indices().enumerate();
    let hits = chars.filter(|(_, (at, _))| marks.iter().any(|m| m.contains(at)));
    let hits: Vec<usize> = hits.map(|(n, _)| n).collect();
    (!hits.is_empty()).then_some(hits)
}

pub(crate) fn kbd_box(pal: &Palette, text: &str) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .h(px(18.))
        .px(px(5.))
        .rounded(px(4.))
        .border_1()
        .border_color(pal.input)
        .text_size(px(crate::theme::text::XS))
        .text_color(pal.muted_fg)
        .child(text.to_owned())
}

fn row_el(pal: &Palette, r: &RowSpec) -> AnyElement {
    // Runs of matched / unmatched chars, so matches can be tinted.
    let chars: Vec<char> = r.label.chars().collect();
    let mut runs: Vec<(String, bool)> = Vec::new();
    for (i, c) in chars.iter().enumerate() {
        let hit = r.hits.contains(&i);
        match runs.last_mut() {
            Some((s, h)) if *h == hit => s.push(*c),
            _ => runs.push((c.to_string(), hit)),
        }
    }
    let primary = pal.primary;
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .w_full()
        .h(px(28.))
        .child(
            icon(r.glyph)
                .with_size(gpui_kit::component::Size::Size(px(crate::theme::glyph::MD)))
                .text_color(pal.muted_fg),
        )
        .when_some(r.line.as_ref(), |d, line| {
            d.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(crate::theme::text::MD))
                    .child(search::marked(pal, line)),
            )
        })
        .child(
            div()
                .flex()
                .flex_none()
                .max_w(px(360.))
                .overflow_hidden()
                .text_size(px(crate::theme::text::LG))
                .children(runs.into_iter().map(move |(s, hit)| {
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .when(hit, |d| {
                            d.text_color(primary).font_weight(FontWeight::SEMIBOLD)
                        })
                        .child(s)
                })),
        )
        .when_some(r.sub.clone(), |d, s| {
            d.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(crate::theme::text::SM))
                    .text_color(pal.muted_fg)
                    .child(s),
            )
        })
        .when(r.sub.is_none() && r.line.is_none(), |d| {
            d.child(div().flex_1())
        })
        .child(match &r.right {
            Right::None => div().into_any_element(),
            Right::Text(t) => div()
                .flex_none()
                .text_size(px(crate::theme::text::SM))
                .text_color(pal.muted_fg)
                .child(t.clone())
                .into_any_element(),
            Right::Kbd(k) => kbd_box(pal, k).into_any_element(),
        })
        .into_any_element()
}

/// Shorten a path for display: `~` for the home directory.
pub fn short_path(path: &str) -> String {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_default();
    let norm = |s: &str| s.replace('\\', "/").to_lowercase();
    if !home.is_empty() && norm(path).starts_with(&norm(&home)) {
        let rest = &path[home.len()..];
        return format!("~{rest}");
    }
    path.to_owned()
}

impl BunshnApp {
    pub(crate) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = cx.new(|cx| CommandState::new(window, cx));
        self.look_up(search::Place::Palette, "", cx);
        self.palette = Some(PaletteUi {
            state,
            mode: Mode::Root,
            focused: false,
            acts: Vec::new(),
        });
        cx.notify();
    }

    /// Close the palette and give focus back to the app: the palette's input keeps it
    /// otherwise, and shortcuts typed next go nowhere.
    pub(crate) fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Esc on an empty query: leave a sub-picker, else close.
    fn palette_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &mut self.palette {
            Some(p) if p.mode != Mode::Root => {
                p.mode = Mode::Root;
                cx.notify();
            }
            _ => self.close_palette(window, cx),
        }
    }

    fn rows(&self, mode: Mode, query: &str, cx: &App) -> Vec<(SharedString, Vec<(Act, RowSpec)>)> {
        let mut groups: Vec<Scored> = Vec::new();
        let mut add = |group: &'static str, scored: Option<(i32, Act, RowSpec)>| {
            let Some(item) = scored else { return };
            match groups.iter_mut().find(|(g, _)| *g == group) {
                Some((_, v)) => v.push(item),
                None => groups.push((group, vec![item])),
            }
        };
        let view = self.cview();
        match mode {
            Mode::Agents => {
                let now = self.agent_label(&crate::msgbox::Seat::Main);
                let names: Vec<String> = self
                    .thread_agents(&crate::msgbox::Seat::Main)
                    .map(|a| a.list.iter().map(|x| x.name.clone()).collect())
                    .unwrap_or_default();
                for name in names {
                    let cur = now.as_deref() == Some(name.as_str());
                    add(
                        "Agents",
                        self.score(
                            query,
                            &name,
                            "bot",
                            None,
                            if cur {
                                Right::Text("current".into())
                            } else {
                                Right::None
                            },
                            Act::SetAgent(name.clone()),
                        ),
                    );
                }
            }
            Mode::Groups => {
                for g in Group::ALL {
                    let cur = self.settings.group == g;
                    add(
                        "Group sidebar by",
                        self.score(
                            query,
                            g.label(),
                            "layout-list",
                            None,
                            if cur {
                                Right::Text("current".into())
                            } else {
                                Right::None
                            },
                            Act::SetGroup(g),
                        ),
                    );
                }
            }
            Mode::Root => {
                let mut threads: Vec<_> = self.threads.iter().collect();
                threads.sort_by_key(|t| std::cmp::Reverse(t.updated_at));
                let mut shown = 0;
                for t in threads {
                    let project = self.project(&t.project_id);
                    let (named, env) = self.home_of(t);
                    let pname = named.unwrap_or_default();
                    let main = project.is_some_and(|p| p.default_thread_id == t.id);
                    let sub = [
                        named,
                        env,
                        main.then_some("default"),
                        t.archived.then_some("archived"),
                    ];
                    let sub = sub.into_iter().flatten().collect::<Vec<_>>().join(" · ");
                    let sub = (!sub.is_empty()).then_some(sub);
                    let mut item = self.score(
                        query,
                        &t.title,
                        "message-square",
                        sub.clone(),
                        Right::Text(rel_time(t.updated_at)),
                        Act::Thread(t.id.clone()),
                    );
                    // A project-name match counts, without highlights and ranked lower.
                    if item.is_none()
                        && let Some((s, _)) = fuzzy(query, pname)
                    {
                        item = self
                            .score(
                                "",
                                &t.title,
                                "message-square",
                                sub,
                                Right::Text(rel_time(t.updated_at)),
                                Act::Thread(t.id.clone()),
                            )
                            .map(|(_, a, r)| (s - 20, a, r));
                    }
                    if item.is_some() && shown < if query.is_empty() { 6 } else { 8 } {
                        shown += 1;
                        add("Threads", item);
                    }
                }
                let key = |c: Cmd| hint(c, cx).map_or(Right::None, Right::Kbd);
                let mut cmd = |label: &str, glyph: &'static str, right: Right, act: Act| {
                    add(
                        "Commands",
                        self.score(query, label, glyph, None, right, act),
                    );
                };
                cmd(
                    "New thread",
                    "square-pen",
                    key(Cmd::NewThread),
                    Act::Run(Cmd::NewThread),
                );
                cmd(
                    "Next thread that needs you",
                    "bell",
                    key(Cmd::NextNeeding),
                    Act::Run(Cmd::NextNeeding),
                );
                if self.can_have_goal() {
                    cmd("Set a goal…", "target", Right::None, Act::Goal);
                }
                if view.as_ref().is_some_and(|v| !v.draft) {
                    for a in self.actions_here().iter().chain(self.repo_actions()) {
                        let label = format!("Run {}", a.name);
                        cmd(&label, "play", Right::None, Act::Action(a.name.clone()));
                    }
                }
                if view.is_some() && !view.as_ref().is_some_and(|v| v.draft) {
                    cmd("Rename thread…", "pencil", Right::None, Act::Rename);
                    cmd(
                        "Open in editor",
                        "square-arrow-out-up-right",
                        key(Cmd::OpenEditor),
                        Act::Run(Cmd::OpenEditor),
                    );
                    cmd("New sub-thread", "list-tree", Right::None, Act::NewChild);
                    cmd("Fork thread", "git-fork", Right::None, Act::Fork);
                    if self.can_ask_aside(&crate::msgbox::Seat::Main) {
                        cmd(
                            "Side chat about this thread",
                            "message-circle",
                            key(Cmd::SideChat),
                            Act::Run(Cmd::SideChat),
                        );
                    }
                    let idle = |t: &&Thread| t.status == ThreadStatus::Idle;
                    if let Some(t) = self.selected_thread().filter(idle) {
                        if !self.turns.is_empty() && !self.tl.cleared() {
                            if crate::session::can_compact(t.provider) {
                                cmd(
                                    "Compact conversation",
                                    "minimize-2",
                                    Right::None,
                                    Act::Compact(t.id.clone()),
                                );
                            }
                            cmd(
                                "Clear conversation",
                                "eraser",
                                Right::None,
                                Act::Clear(t.id.clone()),
                            );
                        }
                        cmd(
                            "Refresh MCP servers",
                            "refresh-cw",
                            Right::None,
                            Act::RefreshTools(t.id.clone()),
                        );
                    }
                    if let Some(t) = self.selected_thread().filter(|t| !t.archived) {
                        let on = t.settled_at.is_none();
                        cmd(
                            if on { "Settle thread" } else { "Reopen thread" },
                            if on { "check" } else { "circle-check" },
                            Right::None,
                            Act::Settle(t.id.clone(), on),
                        );
                    }
                    if let Some(t) = self.selected_thread().filter(|t| {
                        !(t.projectless() && t.parent_id.is_none())
                            && !self.projects.iter().any(|p| p.default_thread_id == t.id)
                    }) {
                        if t.archived {
                            cmd(
                                "Restore thread",
                                "archive-restore",
                                Right::None,
                                Act::Archive(t.id.clone(), false),
                            );
                        } else {
                            cmd(
                                "Archive thread",
                                "archive",
                                Right::None,
                                Act::Archive(t.id.clone(), true),
                            );
                        }
                        if t.status == bunshn_protocol::ThreadStatus::Idle {
                            cmd(
                                "Delete thread…",
                                "trash",
                                Right::None,
                                Act::DeleteThread(t.id.clone()),
                            );
                        }
                    }
                    if let Some(p) = self
                        .selected_thread()
                        .and_then(|t| self.project(&t.project_id))
                    {
                        if p.main_thread().is_some() {
                            cmd(
                                "Rename project…",
                                "pencil",
                                Right::None,
                                Act::RenameProject(p.id.clone()),
                            );
                            cmd(
                                "Project folders…",
                                "folder-git-2",
                                Right::None,
                                Act::ProjectFolders(p.id.clone()),
                            );
                        }
                        cmd(
                            "Remove project…",
                            "trash",
                            Right::None,
                            Act::RemoveProject(p.id.clone()),
                        );
                    }
                }
                cmd(
                    if self.show_archived {
                        "Hide archived threads"
                    } else {
                        "Show archived threads"
                    },
                    "archive",
                    Right::None,
                    Act::ShowArchived,
                );
                cmd(
                    "Show or hide the tools beside the chat",
                    "panel-right",
                    key(Cmd::ToggleDetails),
                    Act::Run(Cmd::ToggleDetails),
                );
                if view.as_ref().is_some_and(|v| !v.draft) {
                    cmd(
                        "Show or hide the chat's panel",
                        PanelTab::Side.glyph(),
                        key(Cmd::ToggleSide),
                        Act::Run(Cmd::ToggleSide),
                    );
                }
                if view.is_some() {
                    cmd(
                        "Show or hide Changes",
                        "diff",
                        key(Cmd::ToggleDiff),
                        Act::Run(Cmd::ToggleDiff),
                    );
                }
                if view.as_ref().is_some_and(|v| !v.draft) {
                    cmd(
                        "Show or hide the Terminal",
                        "terminal",
                        key(Cmd::ToggleTerminal),
                        Act::Run(Cmd::ToggleTerminal),
                    );
                }
                if view.is_some() {
                    cmd("Dictate", "mic", key(Cmd::Dictate), Act::Run(Cmd::Dictate));
                    cmd(
                        "Read the last reply aloud",
                        "volume-2",
                        key(Cmd::ReadAloud),
                        Act::Run(Cmd::ReadAloud),
                    );
                }
                // Many, so only once something is typed.
                if view.as_ref().is_some_and(|v| !v.draft) && !query.trim().is_empty() {
                    for (label, glyph, act) in self.tool_moves() {
                        cmd(&label, glyph, Right::None, act);
                    }
                }
                cmd(
                    "Observability",
                    "chart-gantt",
                    key(Cmd::Overview),
                    Act::Run(Cmd::Overview),
                );
                cmd(
                    "Toggle sidebar",
                    "panel-left",
                    key(Cmd::ToggleSidebar),
                    Act::Run(Cmd::ToggleSidebar),
                );
                cmd(
                    "Toggle theme",
                    "sun-moon",
                    key(Cmd::ToggleTheme),
                    Act::Run(Cmd::ToggleTheme),
                );
                if view.is_some() {
                    cmd(
                        "Switch harness or model…",
                        "cpu",
                        key(Cmd::PickModel),
                        Act::Run(Cmd::PickModel),
                    );
                    if self.agent_label(&crate::msgbox::Seat::Main).is_some() {
                        cmd("Switch agent…", "bot", Right::None, Act::Pick(Mode::Agents));
                    }
                }
                if self
                    .selected_thread()
                    .is_some_and(|t| t.status != ThreadStatus::Idle)
                {
                    cmd("Stop", "square", key(Cmd::Stop), Act::Run(Cmd::Stop));
                }
                let thread = self.selected_thread();
                let has_git = thread.is_some_and(|t| self.git.contains_key(&t.id));
                if has_git {
                    use crate::git::GitCmd;
                    cmd(
                        "Commit…",
                        "git-commit-horizontal",
                        Right::None,
                        Act::Git(GitCmd::Commit),
                    );
                    cmd("Push", "upload", Right::None, Act::Git(GitCmd::Push));
                    cmd(
                        "Create pull request…",
                        "git-pull-request-create",
                        Right::None,
                        Act::Git(GitCmd::PullRequest),
                    );
                }
                if self.can_move() {
                    let away =
                        thread.is_some_and(|t| t.workspace != bunshn_protocol::Workspace::Main);
                    cmd(
                        match away {
                            true => "Move back to the local checkout…",
                            false => "Move to its own worktree…",
                        },
                        "folder-git-2",
                        Right::None,
                        Act::Git(crate::git::GitCmd::Move),
                    );
                }
                if self.can_new_worktree() {
                    cmd(
                        "New worktree…",
                        "folder-git-2",
                        Right::None,
                        Act::Git(crate::git::GitCmd::NewWorktree),
                    );
                }
                if thread.is_some_and(|t| self.can_merge(t)) {
                    cmd(
                        "Merge into parent",
                        "git-merge",
                        Right::None,
                        Act::Git(crate::git::GitCmd::MergeIntoParent),
                    );
                }
                if thread.is_some_and(|t| {
                    matches!(t.workspace, bunshn_protocol::Workspace::Worktree { .. })
                }) {
                    cmd(
                        "Remove worktree…",
                        "trash",
                        Right::None,
                        Act::Git(crate::git::GitCmd::RemoveWorktree),
                    );
                }
                cmd("Add project…", "folder-plus", Right::None, Act::AddProject);
                cmd("Add computer…", "server", Right::None, Act::AddEnvironment);
                cmd(
                    "Share this computer…",
                    "smartphone",
                    Right::None,
                    Act::Share,
                );
                cmd("What's new", "sparkles", Right::None, Act::WhatsNew);
                cmd(
                    "Open settings",
                    "settings",
                    key(Cmd::Settings),
                    Act::Run(Cmd::Settings),
                );
                cmd(
                    "Group sidebar by…",
                    "layout-list",
                    Right::None,
                    Act::Pick(Mode::Groups),
                );
                let entries = self.projects.iter();
                for p in entries.filter(|p| self.joined.lead(&p.id) == &p.id) {
                    add(
                        "Projects",
                        self.score(
                            query,
                            &p.name,
                            "folder-git-2",
                            p.folder().map(short_path),
                            Right::None,
                            Act::Project(p.id.clone()),
                        ),
                    );
                }
            }
        }
        // Best match first inside a group; groups keep their order. Without a query, list order.
        let mut out: Vec<(SharedString, Vec<(Act, RowSpec)>)> = groups
            .into_iter()
            .map(|(g, mut v)| {
                if !query.is_empty() {
                    v.sort_by_key(|(s, ..)| std::cmp::Reverse(*s));
                }
                (g.into(), v.into_iter().map(|(_, a, r)| (a, r)).collect())
            })
            .collect();
        if mode == Mode::Root {
            let listed = out
                .iter()
                .flat_map(|(_, v)| v)
                .filter_map(|(a, _)| match a {
                    Act::Thread(id) => Some(id.clone()),
                    _ => None,
                });
            // Last, as they come later: nothing moves away from under the selection.
            out.extend(self.found_groups(&listed.collect()));
        }
        out
    }

    /// The threads in which the search found something, each with the lines that match.
    fn found_groups(&self, listed: &HashSet<ThreadId>) -> Vec<(SharedString, Vec<(Act, RowSpec)>)> {
        let group = |(t, hits): (&Thread, &ThreadHits)| {
            let (project, env) = self.home_of(t);
            let title = [
                Some(t.title.as_str()),
                project.filter(|p| *p != t.title),
                env,
                t.archived.then_some("archived"),
            ];
            let row = |act, glyph, at: Option<i64>, line: Snippet| {
                let spec = RowSpec {
                    glyph,
                    label: String::new(),
                    hits: Vec::new(),
                    sub: None,
                    right: at.map_or(Right::None, |at| Right::Text(rel_time(at))),
                    line: Some(line),
                };
                (act, spec)
            };
            let mut rows: Vec<_> = search::lines(hits)
                .map(|l| {
                    let act = l.message.map_or(Act::Thread(t.id.clone()), |id| {
                        Act::Message(t.id.clone(), id)
                    });
                    row(act, l.glyph, l.at, l.snippet.clone())
                })
                .collect();
            // Only its title matches, and no other group has it.
            if let (true, Some(about)) = (rows.is_empty(), &hits.about) {
                let act = Act::Thread(t.id.clone());
                rows.push(row(
                    act,
                    "message-square",
                    Some(t.updated_at),
                    about.snippet.clone(),
                ));
            }
            let title = title.into_iter().flatten().collect::<Vec<_>>().join(" · ");
            (title.into(), rows)
        };
        let found = self.finds(search::Place::Palette, listed);
        found.into_iter().take(FOUND).map(group).collect()
    }

    fn score(
        &self,
        query: &str,
        label: &str,
        glyph: &'static str,
        sub: Option<String>,
        right: Right,
        act: Act,
    ) -> Option<(i32, Act, RowSpec)> {
        let (score, hits) = fuzzy(query, label)?;
        Some((
            score,
            act,
            RowSpec {
                glyph,
                label: label.to_owned(),
                hits,
                sub,
                right,
                line: None,
            },
        ))
    }

    /// The scrim and the palette card, when open.
    pub(crate) fn render_palette(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (state, mode) = self.palette.as_ref().map(|p| (p.state.clone(), p.mode))?;
        let pal = palette(cx);
        let query = state.read(cx).query(cx).to_string();
        let rows = self.rows(mode, &query, cx);
        if let Some(p) = &mut self.palette {
            if !p.focused {
                p.focused = true;
                let state = p.state.clone();
                cx.defer_at(window, move |_, window, cx| {
                    state.update(cx, |s, cx| s.focus(window, cx))
                });
            }
            p.acts = rows
                .iter()
                .map(|(_, v)| v.iter().map(|(a, _)| a.clone()).collect())
                .collect();
        }
        let lookup = self.lookup(search::Place::Palette);
        let (waiting, note) = (lookup.waiting(), lookup.note());
        let weak = cx.entity().downgrade();
        let (w1, w2, w3) = (weak.clone(), weak.clone(), weak.clone());
        let mut cmd = Command::new(&state)
            .large()
            .bordered(false)
            .filterable(false)
            .max_h(px(380.))
            .placeholder(match mode {
                Mode::Root => "Search threads, messages, commands, projects…",
                Mode::Groups => "Group sidebar by…",
                Mode::Agents => "Switch agent…",
            })
            .on_query(move |query, _, cx| {
                w1.update(cx, |app, cx| {
                    if mode == Mode::Root {
                        app.look_up(search::Place::Palette, query, cx);
                    }
                    cx.notify();
                })
                .ok();
            })
            .on_confirm(move |ix: IndexPath, window, cx| {
                w2.update(cx, |app, cx| app.palette_confirm(ix, window, cx))
                    .ok();
            })
            .on_cancel(move |window, cx| {
                let w = w3.clone();
                window.defer(cx, move |window, cx| {
                    w.update(cx, |app, cx| app.palette_back(window, cx)).ok();
                });
            })
            .empty(move |_, _, _| {
                div()
                    .py_6()
                    .flex()
                    .justify_center()
                    .text_size(px(crate::theme::text::MD))
                    .child(if waiting {
                        "Searching…"
                    } else {
                        "No results"
                    })
            })
            .footer(move |_, _, cx| {
                let pal = palette(cx);
                let item = |k: &str, what: &str| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(kbd_box(&pal, k))
                        .child(what.to_owned())
                };
                div()
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .h(px(36.))
                    .px_3()
                    .border_t_1()
                    .border_color(pal.border)
                    .text_size(px(crate::theme::text::SM))
                    .text_color(pal.muted_fg)
                    .child(item("↑↓", "navigate"))
                    .child(item("↵", "open"))
                    .child(item(
                        "esc",
                        if mode == Mode::Root { "close" } else { "back" },
                    ))
                    .child(div().flex_1())
                    .children(note.filter(|_| mode == Mode::Root))
            });
        for (label, items) in rows {
            let mut g = CommandGroup::new().label(label);
            for (_, spec) in items {
                g = g.item(
                    CommandItem::new()
                        .label(spec.label.clone())
                        .child(move |_, cx| {
                            let pal = palette(cx);
                            row_el(&pal, &spec)
                        }),
                );
            }
            cmd = cmd.group(g);
        }
        let card = div()
            .id("palette-card")
            .occlude()
            .w(px(640.))
            .max_w_full()
            .rounded(px(12.))
            .border_1()
            .border_color(pal.input)
            .bg(pal.popover)
            .overflow_hidden()
            .text_color(pal.foreground)
            .child(cmd);
        Some(
            div()
                .id("palette-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .bg(hsla(
                    0.,
                    0.,
                    0.,
                    if cx.theme().is_dark() { 0.55 } else { 0.3 },
                ))
                .flex()
                .justify_center()
                .items_start()
                .pt(px(88.))
                .px_4()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|app, _, window, cx| app.close_palette(window, cx)),
                )
                .child(card)
                .into_any_element(),
        )
    }

    /// What dragging a tool's tab does, in words.
    fn tool_moves(&self) -> Vec<(String, &'static str, Act)> {
        let places = &self.settings.places;
        let fronts: Vec<PanelTab> = [Strip::Dock, Strip::Below]
            .into_iter()
            .filter_map(|s| places.tree(s))
            .flat_map(|t| t.groups().into_iter().map(|(all, front)| all[front]))
            .collect();
        let mut out = Vec::new();
        let edges = [
            (Edge::Left, "to the left of"),
            (Edge::Right, "to the right of"),
            (Edge::Above, "above"),
            (Edge::Under, "under"),
        ];
        // The chat's panel can be moved while it stands among the tools; a line of its own opens it.
        let side = Some(PanelTab::Side).filter(|t| self.side.margin.is_none() && self.in_sight(*t));
        for tool in PanelTab::ALL.into_iter().chain(side) {
            let name = tool.label();
            let glyph = tool.glyph();
            let mut add = |label: String, act: Act| out.push((label, glyph, act));
            let Some(strip) = places.place(tool).filter(|_| self.fills(tool)) else {
                add(format!("Open {name}"), Act::OpenTool(tool));
                continue;
            };
            let mut to = |label: String, spot| add(label, Act::MoveTool(tool, spot));
            if strip != Strip::Dock {
                to(format!("Move {name} beside the chat"), Spot::Beside);
            }
            if strip != Strip::Below {
                to(format!("Move {name} below the chat"), Spot::Below);
            }
            if strip.is_main() && Places::can_leave(tool) {
                to(format!("Move {name} to its own window"), Spot::Window);
            }
            for &of in fronts.iter().filter(|of| **of != tool) {
                let mates = places.tree(strip).and_then(|t| t.group(&of));
                let other = of.label();
                if !mates.is_some_and(|(all, _)| all.contains(&tool)) {
                    to(
                        format!("Move {name} to the tabs of {other}"),
                        Spot::With(of),
                    );
                }
                for (edge, side) in edges {
                    let label = format!("Move {name} {side} {other}");
                    to(label, Spot::Split(edge, of));
                }
            }
            add(format!("Close {name}"), Act::CloseTool(tool));
        }
        out
    }

    fn palette_confirm(&mut self, ix: IndexPath, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &self.palette else { return };
        let Some(act) = p.acts.get(ix.section).and_then(|g| g.get(ix.row)).cloned() else {
            return;
        };
        match act {
            Act::Pick(mode) => {
                let state = p.state.clone();
                if let Some(p) = &mut self.palette {
                    p.mode = mode;
                }
                state.update(cx, |s, cx| s.set_query("", window, cx));
                cx.notify();
            }
            other => {
                self.palette = None;
                window.focus(&self.focus, cx);
                self.exec(other, window, cx);
                cx.notify();
            }
        }
    }

    fn exec(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        match act {
            Act::Thread(id) => self.open_thread(id, window, cx),
            Act::Message(thread, id) => {
                let query = self.lookup(search::Place::Palette).query.clone();
                self.open_hit(thread, Some(id), &query, window, cx);
            }
            Act::Project(id) => {
                let id = self.preferred(&id);
                if self.kept_only(&id) {
                    return self.say_off(&id, window, cx);
                }
                let main = self.projects.iter().find(|p| p.id == id);
                match main.map(|p| p.main_thread().cloned()) {
                    Some(Some(t)) => self.open_thread(t, window, cx),
                    Some(None) => self.new_thread(id, window, cx),
                    None => {}
                }
            }
            Act::Run(cmd) => self.run(cmd, window, cx),
            Act::OpenTool(tool) => self.pick_tab(tool, window, cx),
            Act::MoveTool(tool, to) => self.send_tool(tool, to, window, cx),
            Act::CloseTool(tool) => self.close_panel_tab(tool, window, cx),
            Act::Rename => self.start_rename(window, cx),
            Act::NewChild => self.new_child_draft(window, cx),
            Act::Fork => self.fork_draft(None, None, window, cx),
            Act::AddProject => self.open_add_project(window, cx),
            Act::AddEnvironment => {
                self.open_add_env(window, cx);
            }
            Act::Share => self.open_computer(crate::env::LOCAL.to_owned(), cx),
            Act::WhatsNew => self.open_whats_new(cx),
            Act::SetAgent(name) => self.pick_agent(&crate::msgbox::Seat::Main, &name, cx),
            Act::SetGroup(g) => self.set_group(g, window, cx),
            Act::Git(c) => self.run_git(c, window, cx),
            Act::Archive(id, on) => self.archive(id, on, cx),
            Act::Settle(id, on) => self.settle(id, on, window, cx),
            Act::Compact(id) => self.compact(id, cx),
            Act::Goal => self.begin_goal(window, cx),
            Act::Clear(id) => self.clear_context(id, cx),
            Act::RefreshTools(id) => self.refresh_tools(id, cx),
            Act::ShowArchived => self.show_archived = !self.show_archived,
            Act::DeleteThread(id) => self.confirm_delete_thread(id, window, cx),
            Act::ProjectFolders(id) => self.open_project_folders(id, window, cx),
            Act::RenameProject(id) => self.open_rename(Renamed::Project(id), window, cx),
            Act::RemoveProject(id) => self.confirm_remove_project(id, window, cx),
            Act::Action(name) => self.run_action(&name, window, cx),
            Act::Pick(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Act, Mode, fuzzy};

    #[gpui_kit::test]
    fn one_entry_switches_harness_and_model(cx: &mut gpui_kit::TestAppContext) {
        let (app, cx) = crate::drawn::app(cx);
        app.update_in(cx, |app, _, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, crate::drawn::project("p", "t1"));
            app.threads = vec![crate::drawn::working(1)].into();
            app.selected = Some(app.threads[0].id.clone());
            let rows = app.rows(Mode::Root, "", cx);
            let labels: Vec<_> = rows
                .iter()
                .flat_map(|(_, r)| r)
                .map(|(_, spec)| spec.label.to_string())
                .filter(|l| l.contains("harness") || l.contains("model"))
                .collect();
            assert_eq!(labels, ["Switch harness or model\u{2026}"]);
        });
    }

    #[gpui_kit::test]
    fn no_project_opens_a_new_thread_and_cannot_be_removed(cx: &mut gpui_kit::TestAppContext) {
        let (app, cx) = crate::drawn::app(cx);
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            for (id, main) in [("p", "t1"), ("none", "")] {
                app.put_project(env.clone(), crate::drawn::project(id, main));
            }
            app.threads = vec![crate::drawn::working(1), crate::drawn::working(2)].into();
            app.threads[1].project_id.0 = "none".into();
            let mut offered = |thread: usize| {
                app.selected = Some(app.threads[thread].id.clone());
                let rows = app
                    .rows(Mode::Root, "", cx)
                    .into_iter()
                    .flat_map(|(_, r)| r);
                let removable = rows.filter(|(act, _)| matches!(act, Act::RemoveProject(_)));
                removable.count()
            };
            assert_eq!([offered(0), offered(1)], [1, 0]);

            app.exec(Act::Project(app.projects[0].id.clone()), window, cx);
            assert_eq!(app.selected.as_ref().unwrap().0, "t1");
            app.exec(Act::Project(app.projects[1].id.clone()), window, cx);
            assert_eq!(app.draft.as_ref().unwrap().project_id.0, "none");
        });
    }

    #[test]
    fn a_title_is_found_by_its_words() {
        let title = "Explain the entry point";
        let hit = |query: &str| {
            let (_, hits) = fuzzy(query, title)?;
            let chars: Vec<char> = title.chars().collect();
            Some(hits.iter().map(|&i| chars[i]).collect::<String>())
        };
        // The first "e" is not the one of "entry".
        assert_eq!(hit("entry point").as_deref(), Some("entrypoint"));
        assert_eq!(hit("entry").as_deref(), Some("entry"));
        // Any order, parts of words, other signs between them.
        assert_eq!(hit("point entry").as_deref(), Some("entrypoint"));
        assert_eq!(hit("ent poi").as_deref(), Some("entpoi"));
        assert_eq!(hit("xpl oint").as_deref(), Some("xploint"));
        assert_eq!(hit("entry-point").as_deref(), Some("entrypoint"));
        assert_eq!(hit("point, the").as_deref(), Some("thepoint"));
        for not in ["exit point", "entry points", "point r", "-"] {
            assert_eq!(hit(not), None, "{not}");
        }
        // In order and together comes first.
        let ordered = fuzzy("entry point", title).unwrap().0;
        assert!(ordered > fuzzy("point entry", title).unwrap().0);
    }

    #[test]
    fn fuzzy_matches_subsequences_and_ranks_tight_runs() {
        assert!(fuzzy("zzz", "Fix WS reconnect race").is_none());
        let (_, hits) = fuzzy("rec", "Fix WS reconnect race").unwrap();
        assert_eq!(hits, vec![7, 8, 9]);
        let tight = fuzzy("rec", "reconnect").unwrap().0;
        let loose = fuzzy("rec", "refactor encode cache").unwrap().0;
        assert!(tight > loose);
        assert_eq!(fuzzy("", "anything").unwrap().1.len(), 0);
    }
}
