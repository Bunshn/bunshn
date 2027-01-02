//! Sidebar: header, group select, status chips, and the thread tree in four groupings
//! (Inbox, Projects, Environment, None). Layout numbers follow `docs/design/main-window.js`.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use bunshn_client::find;
use bunshn_client::nav::{Nav, Stand};
use bunshn_client::workers::is_worker;
use bunshn_protocol::{
    ChildOf, MessageTo, PrInfo, Project, ProjectId, Snippet, Thread, ThreadId, ThreadStatus,
    Unsent, Workspace,
};
use gpui_kit::component::{
    Disableable as _, Icon, Selectable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    hover_card::HoverCard,
    input::Input,
    menu::{ContextMenuExt as _, DropdownMenu as _},
    select::Select,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::facts::{Dot, dot_mark};
use crate::join::{Joined, Offer};
use crate::keymap::{Cmd, hint, with_hint};
use crate::looks::{Host, host_icon, look_icon};
use crate::menus::{ThreadActs, project_menu, thread_menu};
use crate::search::{Place, marked, near};
use crate::sections::Section;
use crate::settings::{Density, Group};
use crate::theme::{Palette, palette};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    /// Everything not settled; a search finds settled threads too.
    #[default]
    All,
    Working,
    NeedsYou,
    /// Turn finished, not settled.
    Idle,
    /// Marked done (by the user or an agent).
    Settled,
}

impl Filter {
    const EVERY: [Filter; 5] = [
        Filter::All,
        Filter::Working,
        Filter::NeedsYou,
        Filter::Idle,
        Filter::Settled,
    ];

    /// Whether the list shows a thread that stands so with all below it.
    fn has(self, t: &Thread, stand: Stand) -> bool {
        match self {
            Filter::All => stand.open,
            Filter::Working => stand.status == ThreadStatus::Working,
            Filter::NeedsYou => stand.status == ThreadStatus::NeedsYou,
            Filter::Idle => stand.status == ThreadStatus::Idle && stand.open,
            Filter::Settled => t.settled_at.is_some(),
        }
    }

    pub(crate) fn matches(self, t: &Thread) -> bool {
        let s = t.status;
        match self {
            // A settled one is back in its place while it asks.
            Filter::All => t.settled_at.is_none() || s == ThreadStatus::NeedsYou,
            Filter::Working => s == ThreadStatus::Working,
            Filter::NeedsYou => s == ThreadStatus::NeedsYou,
            Filter::Idle => s == ThreadStatus::Idle && t.settled_at.is_none(),
            Filter::Settled => t.settled_at.is_some(),
        }
    }
}

/// What the second line of a thread row shows besides the provider.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Chip {
    None,
    /// Project name.
    Name,
}

/// What a thread is for, as its row's first icon says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Orchestrator,
    /// A project's main thread.
    Main,
    Plain,
}

impl Kind {
    fn says(self, project: &str) -> String {
        match self {
            Kind::Orchestrator => "Orchestrator".into(),
            Kind::Main => format!("Main thread of {project}"),
            Kind::Plain => "Thread".into(),
        }
    }
}

struct ThreadRow {
    id: ThreadId,
    title: SharedString,
    status: ThreadStatus,
    /// How many threads below it wait for the user.
    asks: u32,
    updated_at: i64,
    /// Left padding.
    base_lp: f32,
    /// It, or something below it, is the open thread.
    lit: bool,
    muted: bool,
    chip: Chip,
    project: SharedString,
    is_default: bool,
    pinned: bool,
    branch: Option<String>,
    worktree: bool,
    pr: Option<PrInfo>,
    settled: bool,
    archived: bool,
    /// The global orchestrator.
    orchestrator: bool,
    /// A sub-thread whose latest reply nobody has read.
    news: bool,
    /// Its computer.
    host: Host,
    /// A message is written but not sent: here, while another thread is open, or below it.
    unsent: bool,
}

impl ThreadRow {
    fn kind(&self) -> Kind {
        match (self.orchestrator, self.is_default) {
            (true, _) => Kind::Orchestrator,
            (_, true) => Kind::Main,
            _ => Kind::Plain,
        }
    }

    fn acts(&self) -> ThreadActs {
        // A project's main thread and the orchestrator are never settled, archived or deleted.
        let free = !self.is_default && !self.orchestrator;
        // The row stands for those below it.
        let idle = self.status == ThreadStatus::Idle && self.asks == 0;
        ThreadActs {
            // A pin locks a thread's place at the top.
            pin: (!self.archived).then_some(self.pinned),
            ..ThreadActs::new(free, idle, self.settled, self.archived)
        }
    }
}

enum Row {
    Label {
        text: &'static str,
        dot: Option<Hsla>,
        count: usize,
    },
    Env {
        /// Index into `BunshnApp::envs`.
        ix: usize,
        count: usize,
    },
    Project {
        ix: usize,
        project: Project,
        open: bool,
        count: usize,
        /// How many of its threads wait for the user.
        asks: u32,
        env_chip: bool,
    },
    Thread(Box<ThreadRow>),
    /// A new thread that is written but not sent, and the row's left padding.
    Unsent(Unsent, f32),
    /// A thread in which the search found something, and one of the lines that match.
    Found(ThreadId),
    FoundLine {
        thread: ThreadId,
        message: Option<i64>,
        glyph: &'static str,
        text: Snippet,
    },
    Note(&'static str),
    /// The one line of the settled threads in the Inbox; a click shows them below it.
    Settled {
        count: usize,
        open: bool,
    },
    /// "Also on <computer>? Link", under a project that may be the same as one elsewhere. A
    /// list without project headings names the project.
    Offer(Offer, Option<String>),
    Gap,
}

use crate::timeline::now_ms;

pub fn rel_time(ms: i64) -> String {
    bunshn_client::reports::age(ms, now_ms())
}

/// A button of a row and the space beside it.
const ACT_W: f32 = 22.;
/// What the two icons before a title take, with the space after each.
const ICONS_W: f32 = 2. * (crate::theme::glyph::MD + 6.);

/// Which of `there` are shown when only `fit` find a place: the first ones.
fn acts_kept<const N: usize>(there: [bool; N], mut fit: usize) -> [bool; N] {
    there.map(|there| {
        let kept = there && fit > 0;
        fit -= usize::from(kept);
        kept
    })
}

/// The computer of a project's threads.
type HostOf<'a> = dyn Fn(&ProjectId) -> Host + 'a;

/// A thread of the list and how it stands with all below it.
type Entry<'a> = (&'a Thread, Stand);

/// The threads the list has, before a filter or a search.
fn entries<'a>(
    threads: &'a [Thread],
    nav: &Nav<'a>,
    archived: bool,
    hides: impl Fn(&Thread) -> bool,
) -> Vec<Entry<'a>> {
    let mains = nav.mains().into_iter();
    let mut out: Vec<Entry> = mains.filter_map(|t| Some((t, nav.stand(&t.id)?))).collect();
    if archived {
        // Each by itself, also a sub-thread: no tool has it.
        let gone = threads.iter().filter(|t| t.archived && !hides(t));
        out.extend(gone.map(|t| (t, alone(t))));
    }
    sort(&mut out);
    out
}

/// Pinned threads keep their place on top, oldest pin first; the rest by recency.
fn sort(all: &mut [Entry]) {
    all.sort_by_key(|(t, _)| {
        // An archived thread has no place to keep.
        let pin = t.pinned_at.filter(|_| !t.archived);
        (pin.is_none(), pin, std::cmp::Reverse(t.updated_at))
    });
}

/// How a thread stands by itself.
fn alone(t: &Thread) -> Stand {
    Stand {
        status: t.status,
        asks: 0,
        open: Filter::All.matches(t),
    }
}

/// The orchestrator while it is switched off: what it started stands on its own.
fn is_off(t: &Thread, orchestrator: Option<&ThreadId>) -> bool {
    orchestrator.is_none() && crate::threads::orchestrates(t)
}

struct Emit<'a> {
    nav: &'a Nav<'a>,
    defaults: &'a HashSet<ThreadId>,
    projects: &'a [Project],
    joined: &'a Joined,
    host: &'a HostOf<'a>,
    chip: Chip,
    base_lp: f32,
    /// The row that stands for the open thread.
    lit: Option<&'a ThreadId>,
}

impl Emit<'_> {
    fn row(&self, (t, stand): Entry) -> Row {
        let host = (self.host)(&t.project_id);
        let works = t.status == ThreadStatus::Idle && stand.status == ThreadStatus::Working;
        Row::Thread(Box::new(ThreadRow {
            id: t.id.clone(),
            title: t.title.clone().into(),
            // What asks below it has its own mark.
            status: if works { stand.status } else { t.status },
            asks: match t.archived {
                true => 0,
                false => self.nav.waiting(&t.id).len() as u32,
            },
            updated_at: t.updated_at,
            base_lp: self.base_lp,
            lit: self.lit == Some(&t.id),
            muted: t.archived || !host.there,
            chip: self.chip,
            project: self
                .projects
                .iter()
                .find(|p| &p.id == self.joined.lead(&t.project_id) && p.main_thread().is_some())
                .map(|p| p.name.clone())
                .unwrap_or_default()
                .into(),
            is_default: self.defaults.contains(&t.id),
            pinned: t.pinned_at.is_some(),
            branch: t.branch.clone(),
            worktree: matches!(t.workspace, Workspace::Worktree { .. }),
            pr: t.pr.clone(),
            settled: t.settled_at.is_some(),
            archived: t.archived,
            orchestrator: t.projectless() && t.parent_id.is_none(),
            news: t.unread_at.is_some() && is_worker(t),
            host,
            unsent: false,
        }))
    }
}

/// Everything the sidebar rows depend on, so they can be built (and tested) without a window.
struct RowsIn<'a> {
    threads: &'a [Thread],
    /// Of these threads, without the orchestrator if it is switched off.
    nav: Nav<'a>,
    projects: &'a [Project],
    /// The new threads that are written but not sent, each with its project.
    unsent: Vec<(ProjectId, Unsent)>,
    /// The global orchestrator, when it is switched on.
    orchestrator: Option<ThreadId>,
    show_archived: bool,
    /// The settled threads of the Inbox show.
    settled_open: bool,
    collapsed_projects: &'a HashSet<ProjectId>,
    filter: Filter,
    /// Lower-case search text, empty when not searching.
    query: String,
    group: Group,
    /// The projects that show as one.
    joined: &'a Joined,
    host: &'a HostOf<'a>,
    offers: &'a [Offer],
    /// Whether a project's computer is not there.
    off: &'a dyn Fn(&ProjectId) -> bool,
    /// Index in `BunshnApp::envs` of each project's environment.
    env_ix: &'a dyn Fn(&ProjectId) -> usize,
    envs: usize,
    /// Dots of the "Needs you" and "Working" Inbox labels.
    dots: (Hsla, Hsla),
    selected: Option<&'a ThreadId>,
}

/// How many threads of the list each filter shows, in the order of `Filter::EVERY`.
type Counts = [usize; 5];

impl BunshnApp {
    /// A message to this thread is written and not sent, out of the user's sight.
    pub(crate) fn has_unsent(&self, id: &ThreadId, cx: &App) -> bool {
        let to = MessageTo::Thread(id.clone());
        if self.unsent.to.as_ref() == Some(&to) || self.kid_beside(id, cx) {
            return false;
        }
        let u = self.typed(&to, cx);
        !u.text.trim().is_empty() || !u.files.is_empty() || self.has_attached(&to)
    }

    /// The rows with such a message: each thread's own, and that of the main thread above it.
    fn written_rows(&self, cx: &App) -> HashSet<ThreadId> {
        let mut out = HashSet::new();
        for to in self.boxes() {
            let MessageTo::Thread(id) = to else { continue };
            if self.has_unsent(&id, cx) {
                out.extend(self.nav().main(&id).map(|t| t.id.clone()));
                out.insert(id);
            }
        }
        out
    }

    /// The most urgent mark of a thread's row, its own or of what is below it: the user has to do
    /// something about it. What goes on by itself comes last.
    fn stopped_mark(&self, id: &ThreadId, pal: &Palette) -> Option<AnyElement> {
        let all = self.nav().marked(id);
        let first = |mark: &dyn Fn(&Thread) -> Option<AnyElement>| all.iter().find_map(|t| mark(t));
        let limited = |t: &Thread| self.stop_of(&t.id).is_some();
        let held = |t: &Thread| {
            let stop = self.stop_of(&t.id)?;
            let waits = crate::limitstop::goes_on(stop).is_none();
            waits.then(|| self.stop_mark(&t.id, pal)).flatten()
        };
        // The limit failed the turn: that is no news of its own.
        first(&|t| (!limited(t)).then(|| self.fail_mark(&t.id, pal)).flatten())
            .or_else(|| first(&held))
            .or_else(|| first(&|t| self.merge_mark(&t.id, t.status, pal)))
            .or_else(|| first(&|t| self.goal_mark(&t.id, pal)))
            .or_else(|| first(&|t| self.stop_mark(&t.id, pal)))
    }

    /// The set-up of a thread, or of one below it: one that failed before one that runs.
    fn setup_below(&self, id: &ThreadId, pal: &Palette) -> Option<AnyElement> {
        let all = self.nav().marked(id);
        let over = |t: &&&Thread| self.setups.get(&t.id).is_some_and(|s| s.ended_at.is_some());
        let first = all.iter().filter(over).chain(&all);
        first.into_iter().find_map(|t| self.setup_mark(&t.id, pal))
    }

    /// Build the flat list of sidebar rows for the current grouping, filter and search.
    fn sidebar_rows(&self, cx: &App) -> (Vec<Row>, Counts) {
        let pal = palette(cx);
        let env_ix = |p: &ProjectId| {
            let e = &self.env_of_project(p).cfg.id;
            self.envs.iter().position(|x| &x.cfg.id == e).unwrap_or(0)
        };
        let hosts = self.hosts();
        let host = |p: &ProjectId| hosts[env_ix(p)].clone();
        let mut unsent: Vec<_> = self
            .boxes()
            .into_iter()
            .filter(|to| !matches!(to, MessageTo::Thread(_) | MessageTo::Answer(..)))
            .map(|to| self.typed(&to, cx))
            .filter(|u| !u.text.trim().is_empty() || !u.files.is_empty())
            .filter_map(|u| Some((self.project_of(&u.to)?.clone(), u)))
            .collect();
        // Always in the same order.
        unsent.sort_by_cached_key(|(_, u)| format!("{:?}", u.to));
        let offers = self.offers();
        let off = |p: &ProjectId| !self.env_of_project(p).connected();
        let orchestrator = self.orchestrator().map(|t| t.id.clone());
        let (mut out, counts) = rows(&RowsIn {
            threads: &self.threads,
            nav: self.threads.nav(&self.projects, orchestrator.is_none()),
            projects: &self.projects,
            unsent,
            orchestrator,
            show_archived: self.show_archived,
            settled_open: self.settled_open,
            collapsed_projects: &self.settings.collapsed_projects,
            filter: self.filter,
            query: self.search_text(cx),
            group: self.settings.group,
            joined: &self.joined,
            host: &host,
            offers: &offers,
            off: &off,
            env_ix: &env_ix,
            envs: self.envs.len(),
            dots: (pal.warning_fg, pal.primary),
            selected: self.selected.as_ref(),
        });
        let written = self.written_rows(cx);
        for row in out.iter_mut().filter(|_| !written.is_empty()) {
            if let Row::Thread(t) = row {
                t.unsent = written.contains(&t.id);
            }
        }
        if self.searching {
            self.found_rows(&mut out);
        }
        (out, counts)
    }

    /// Below the threads whose title matches: where the search found something, by thread.
    fn found_rows(&self, out: &mut Vec<Row>) {
        let listed = out.iter().filter_map(|r| match r {
            Row::Thread(t) => Some(t.id.clone()),
            _ => None,
        });
        let mut found = self.finds(Place::Sidebar, &listed.collect());
        found.retain(|(t, _)| self.filter == Filter::All || self.filter.matches(t));
        if !found.is_empty() {
            out.push(Row::Gap);
            out.push(Row::Label {
                text: "In threads",
                dot: None,
                count: found.len(),
            });
        }
        for (t, hits) in found {
            out.push(Row::Found(t.id.clone()));
            out.extend(crate::search::lines(hits).map(|l| Row::FoundLine {
                thread: t.id.clone(),
                message: l.message,
                glyph: l.glyph,
                text: near(l.snippet, 16),
            }));
        }
        out.extend(self.lookup(Place::Sidebar).note().map(Row::Note));
    }
}

/// The flat list of sidebar rows for a grouping, filter and search. Which threads it has is
/// `bunshn_client::nav`.
fn rows(i: &RowsIn) -> (Vec<Row>, Counts) {
    let orch = i.orchestrator.as_ref();
    let hides = |t: &Thread| is_off(t, orch);
    let nav = &i.nav;
    // Under Environment the computers are listed apart, each with its own projects.
    let alone_here = Joined::default();
    let apart = i.group == Group::Environment;
    let joined = if apart { &alone_here } else { i.joined };
    let host = i.host;
    let defaults: HashSet<ThreadId> = i
        .projects
        .iter()
        .map(|p| p.default_thread_id.clone())
        .collect();
    let (searches, filter) = (!i.query.is_empty(), i.filter);
    let all = entries(i.threads, nav, i.show_archived, hides);
    let counts = Filter::EVERY.map(|f| {
        let its = |(t, stand): &&Entry| !t.archived && f.has(t, *stand);
        all.iter().filter(its).count()
    });
    let passing: Vec<Entry> = if searches {
        // As the server finds a title. A search finds each thread, also what is below another.
        let terms: Vec<_> = find::terms(&i.query).iter().map(|t| t.anywhere()).collect();
        let shown = i.threads.iter();
        let shown = shown.filter(|t| (i.show_archived || !t.archived) && !hides(t));
        let found = shown.filter(|t| {
            (filter == Filter::All || filter.matches(t))
                && !terms.is_empty()
                && terms.iter().all(|term| term.is_in_name(&t.title))
        });
        let mut found: Vec<Entry> = found.map(|t| (t, alone(t))).collect();
        sort(&mut found);
        found
    } else {
        let its = |(t, stand): &&Entry| filter.has(t, *stand);
        all.iter().filter(its).copied().collect()
    };
    let main_row = i.selected.and_then(|id| nav.main(id)).map(|t| &t.id);
    // A search has the thread itself.
    let lit = match i.selected {
        Some(id) if passing.iter().any(|(t, _)| t.id == *id) => Some(id),
        _ => main_row,
    };
    let mut out = Vec::new();
    let mk = |chip: Chip, base_lp: f32, list: &[Entry], out: &mut Vec<Row>| {
        let emit = Emit {
            nav,
            defaults: &defaults,
            projects: i.projects,
            joined,
            host,
            chip,
            base_lp,
            lit,
        };
        out.extend(list.iter().map(|e| emit.row(*e)));
    };
    // What is not sent yet has no status to filter by.
    let unsent = |p: Option<&Project>| -> Vec<&Unsent> {
        let found = |(project, u): &&(ProjectId, Unsent)| {
            i.filter == Filter::All
                && p.is_none_or(|p| joined.members(&p.id).contains(project))
                && u.text.to_lowercase().contains(&i.query)
        };
        i.unsent.iter().filter(found).map(|(_, u)| u).collect()
    };
    // Threads of a project, or of all: the ones that keep their place, what is not sent yet, then
    // the rest.
    let with_unsent =
        |p: Option<&Project>, chip: Chip, base_lp: f32, list: &[Entry], out: &mut Vec<Row>| {
            let stays = |(t, _): &&Entry| {
                let own = |p: &Project| joined.members(&p.id).contains(&t.project_id);
                t.pinned_at.is_some() || p.is_some_and(|p| own(p) && defaults.contains(&t.id))
            };
            let (first, rest) = list.split_at(list.iter().take_while(stays).count());
            mk(chip, base_lp, first, out);
            let new = unsent(p).into_iter();
            out.extend(new.map(|u| Row::Unsent(u.clone(), base_lp)));
            mk(chip, base_lp, rest, out);
        };
    // The orchestrator, above every grouping, and what no project heads.
    let on_top = |t: &Thread| Some(&t.id) == orch;
    let known = |t: &Thread| i.projects.iter().any(|p| p.id == t.project_id);
    let (top, listed): (Vec<Entry>, Vec<Entry>) =
        (passing.iter().copied()).partition(|(t, _)| on_top(t));
    if let Some(o) = orch.and_then(|id| i.threads.iter().find(|t| &t.id == id)) {
        let stand = nav.stand(&o.id).unwrap_or(alone(o));
        mk(Chip::None, 8., &[(o, stand)], &mut out);
        out.push(Row::Gap);
    } else {
        mk(Chip::None, 8., &top, &mut out);
    }
    // Default threads first (each computer has its own), then by recency.
    let of_project = |p: &Project| -> Vec<Entry> {
        let members = joined.members(&p.id);
        let its = listed.iter().copied();
        let mut r: Vec<Entry> = its
            .filter(|(t, _)| members.contains(&t.project_id))
            .collect();
        // This computer's main thread before the others'.
        r.sort_by_key(|(t, _)| match defaults.contains(&t.id) {
            true => members.iter().position(|m| m == &t.project_id),
            false => Some(usize::MAX),
        });
        r
    };
    let project_count = |p: &Project| of_project(p).len() + unsent(Some(p)).len();
    // Not between the results of a search or a filter.
    let offers = match !searches && filter == Filter::All {
        true => i.offers,
        false => &[],
    };
    let above = out.len();
    match i.group {
        Group::Inbox => {
            // The projects' main threads keep their place on top, then the pinned ones.
            let main = |p: &Project| {
                let mut its = listed.iter().copied();
                its.find(|(t, _)| t.id == p.default_thread_id)
            };
            let mut top: Vec<Entry> = i.projects.iter().filter_map(main).collect();
            let (pinned, rest): (Vec<Entry>, Vec<Entry>) = (listed.iter().copied())
                .filter(|(t, _)| !defaults.contains(&t.id))
                .partition(|(t, _)| t.pinned_at.is_some());
            top.extend(pinned);
            mk(Chip::Name, 8., &top, &mut out);
            out.extend(unsent(None).into_iter().map(|u| Row::Unsent(u.clone(), 8.)));
            // A gap between what is listed, not before the first.
            let gap = |out: &mut Vec<Row>| {
                if out.len() > above {
                    out.push(Row::Gap);
                }
            };
            // What wants something from the user comes first.
            let sections: [(&'static str, Option<Hsla>, ThreadStatus); 3] = [
                ("Needs you", Some(i.dots.0), ThreadStatus::NeedsYou),
                ("Finished", None, ThreadStatus::Idle),
                ("Working", Some(i.dots.1), ThreadStatus::Working),
            ];
            for (text, dot, status) in sections {
                let its = rest.iter().copied();
                let its: Vec<Entry> = its.filter(|(_, stand)| stand.status == status).collect();
                if !its.is_empty() {
                    gap(&mut out);
                    let count = its.len();
                    out.push(Row::Label { text, dot, count });
                    mk(Chip::Name, 8., &its, &mut out);
                }
            }
            if !searches && filter == Filter::All {
                let settled = all.iter().copied().filter(|(_, stand)| !stand.open);
                let settled: Vec<Entry> = settled.collect();
                if !settled.is_empty() {
                    gap(&mut out);
                    let (count, open) = (settled.len(), i.settled_open);
                    out.push(Row::Settled { count, open });
                    if open {
                        mk(Chip::Name, 8., &settled, &mut out);
                    }
                }
            }
        }
        Group::Projects | Group::Environment => {
            let env = i.group == Group::Environment;
            // What the orchestrator started without a project.
            let lost = listed.iter().copied().filter(|(t, _)| !known(t));
            let lost: Vec<Entry> = lost.collect();
            if !lost.is_empty() {
                mk(Chip::None, 8., &lost, &mut out);
                out.push(Row::Gap);
            }
            // Under Environment, each environment heads its own projects.
            let mut last_env = None;
            for (ix, p) in i.projects.iter().enumerate() {
                // Its threads are under the project that stands for the entry.
                if joined.lead(&p.id) != &p.id {
                    continue;
                }
                if env {
                    let e = (i.env_ix)(&p.id);
                    if last_env != Some(e) {
                        let count = i
                            .projects
                            .iter()
                            .filter(|q| (i.env_ix)(&q.id) == e)
                            .map(project_count)
                            .sum();
                        out.push(Row::Env { ix: e, count });
                        last_env = Some(e);
                    }
                }
                let count = project_count(p);
                if count == 0 && (i.filter != Filter::All || p.main_thread().is_none()) {
                    continue;
                }
                let members = joined.members(&p.id);
                let open = !members.iter().any(|m| i.collapsed_projects.contains(m));
                out.push(Row::Project {
                    ix,
                    project: p.clone(),
                    open,
                    count,
                    asks: members.iter().map(|m| nav.asking_in(m)).sum(),
                    // Only worth saying when there is more than one environment; in a joined
                    // entry each thread says it.
                    env_chip: !env && i.envs > 1 && !joined.is_joined(&p.id),
                });
                // Under the heading, also of a folded project.
                let offer = offers.iter().find(|o| o.at == p.id);
                out.extend(offer.map(|o| Row::Offer(o.clone(), None)));
                if open {
                    with_unsent(Some(p), Chip::None, 20., &of_project(p), &mut out);
                }
            }
        }
        Group::None => with_unsent(None, Chip::Name, 8., &listed, &mut out),
    }
    // Without headings, the projects of a computer that is off and of which no thread is known
    // (the app started while it was) are listed at the end: they do not vanish.
    if matches!(i.group, Group::Inbox | Group::None) && !searches && filter == Filter::All {
        for (ix, p) in i.projects.iter().enumerate() {
            // An entry once, and only when none of its computers shows it otherwise.
            let members = i.joined.members(&p.id);
            let listed = i.threads.iter().any(|t| members.contains(&t.project_id));
            let off = members.iter().all(|m| (i.off)(m));
            if p.main_thread().is_some() && i.joined.lead(&p.id) == &p.id && off && !listed {
                out.push(Row::Project {
                    ix,
                    project: p.clone(),
                    open: false,
                    count: 0,
                    asks: 0,
                    env_chip: true,
                });
            }
        }
    }
    // Without headings: under the project's main thread, else on top, where it is seen.
    if matches!(i.group, Group::Inbox | Group::None) {
        let mut top = above;
        for o in offers {
            let Some(p) = i.projects.iter().find(|p| p.id == o.at) else {
                continue;
            };
            let main = out
                .iter()
                .position(|r| matches!(r, Row::Thread(t) if Some(&t.id) == p.main_thread()));
            match main {
                Some(at) => out.insert(at + 1, Row::Offer(o.clone(), None)),
                None => {
                    out.insert(top, Row::Offer(o.clone(), Some(p.name.clone())));
                    top += 1;
                }
            }
        }
    }
    (out, counts)
}

impl BunshnApp {
    pub(crate) fn search_text(&self, cx: &App) -> String {
        if self.searching {
            self.search.read(cx).value().trim().to_lowercase()
        } else {
            String::new()
        }
    }

    /// The threads listed, each with its row, for the arrow keys.
    pub(crate) fn nav_threads(&self, cx: &App) -> Vec<(usize, ThreadId)> {
        let rows = self.sidebar_rows(cx).0.into_iter().enumerate();
        rows.filter_map(|(ix, row)| match row {
            Row::Thread(t) => Some((ix, t.id)),
            _ => None,
        })
        .collect()
    }

    fn render_row(&self, ix: usize, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        match row {
            Row::Label { text, dot, count } => label_row(&pal, text, *dot, *count),
            Row::Env { ix, count } => {
                let look = self.hosts()[*ix].look;
                env_row(&pal, &self.envs[*ix], look, *count, cx)
            }
            Row::Project {
                ix,
                project,
                open,
                count,
                asks,
                env_chip,
            } => self.project_row(&pal, *ix, project, *open, (*count, *asks), *env_chip, cx),
            Row::Thread(t) => self.thread_row(&pal, ix, t, cx),
            Row::Unsent(u, lp) => self.unsent_row(&pal, ix, u.clone(), *lp, cx),
            Row::Found(id) => self.found_row(&pal, ix, id, cx),
            Row::FoundLine {
                thread,
                message,
                glyph,
                text,
            } => {
                let (thread, message) = (thread.clone(), *message);
                let hover = pal.accent.opacity(0.5);
                div()
                    .id(("found-line", ix))
                    .flex()
                    .gap(px(6.))
                    .pl(px(20.))
                    .pr_2()
                    .py(px(4.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .text_size(px(crate::theme::text::SM))
                    .text_color(pal.muted_fg)
                    .on_click(cx.listener(move |app, _, window, cx| {
                        let query = app.lookup(Place::Sidebar).query.clone();
                        app.open_hit(thread.clone(), message, &query, window, cx);
                    }))
                    .child(
                        icon(glyph)
                            .with_size(Size::Size(px(crate::theme::glyph::SM)))
                            .text_color(pal.muted_fg)
                            .mt(px(3.)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .line_clamp(2)
                            .text_ellipsis()
                            .child(marked(&pal, text)),
                    )
                    .into_any_element()
            }
            Row::Offer(offer, name) => self.offer_row(&pal, ix, offer, name.as_deref(), cx),
            Row::Note(text) => div()
                .px_2()
                .py(px(6.))
                .text_size(px(crate::theme::text::XS))
                .text_color(pal.muted_fg)
                .child(*text)
                .into_any_element(),
            Row::Settled { count, open } => self.settled_row(&pal, *count, *open, cx),
            Row::Gap => div().h(px(6.)).into_any_element(),
        }
    }

    fn settled_row(
        &self,
        pal: &Palette,
        count: usize,
        open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chevron = if open {
            "chevron-down"
        } else {
            "chevron-right"
        };
        let hover = pal.accent.opacity(0.5);
        div()
            .id("settled")
            .debug_selector(|| "settled-line".into())
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(24.))
            .px_2()
            .rounded(px(6.))
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .text_size(px(crate::theme::text::XS))
            .text_color(pal.muted_fg)
            .child(div().font_weight(FontWeight::MEDIUM).child("Settled"))
            .child(
                icon(chevron)
                    .with_size(Size::Size(px(crate::theme::glyph::SM)))
                    .text_color(pal.muted_fg),
            )
            .child(div().flex_1())
            .child(count.to_string())
            .on_click(cx.listener(|app, _, _, cx| {
                app.settled_open = !app.settled_open;
                cx.notify();
            }))
            .into_any_element()
    }

    fn offer_row(
        &self,
        pal: &Palette,
        ix: usize,
        offer: &Offer,
        name: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let asked = format!("Also on {}?", offer.computer);
        let text = match name {
            Some(name) => format!("{name}: {asked}"),
            None => asked,
        };
        let (link, dismiss) = (offer.clone(), offer.clone());
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .pl(px(if name.is_some() { 8. } else { 20. }))
            .pr_1()
            .h(px(24.))
            .text_size(px(crate::theme::text::XS))
            .text_color(pal.muted_fg)
            .child(div().min_w_0().truncate().child(text))
            .child(
                Button::new(("offer-link", ix))
                    .label("Link")
                    .ghost()
                    .xsmall()
                    .on_click(
                        cx.listener(move |app, _, _, cx| {
                            app.join_by_hand(&link.at, &link.with, cx)
                        }),
                    ),
            )
            .child(div().flex_1())
            .child(
                Button::new(("offer-dismiss", ix))
                    .icon(icon("x"))
                    .ghost()
                    .xsmall()
                    .tooltip("Don't ask again")
                    .on_click(cx.listener(move |app, _, _, cx| app.dismiss_offer(&dismiss, cx))),
            )
            .into_any_element()
    }

    /// The heading of the lines that a search found in a thread.
    fn found_row(
        &self,
        pal: &Palette,
        ix: usize,
        id: &ThreadId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(t) = self.threads.iter().find(|t| &t.id == id) else {
            return div().into_any_element();
        };
        let (project, _) = self.home_of(t);
        let host = self.host_of_project(&t.project_id);
        let main = |p: &Project| p.main_thread() == Some(&t.id);
        let kind = match crate::threads::orchestrates(t) {
            true => Kind::Orchestrator,
            false if self.projects.iter().any(main) => Kind::Main,
            false => Kind::Plain,
        };
        let hover = pal.accent.opacity(0.5);
        let id = id.clone();
        div()
            .id(("found", ix))
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(28.))
            .px_2()
            .rounded(px(6.))
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_click(cx.listener(move |app, _, window, cx| {
                app.open_thread(id.clone(), window, cx);
            }))
            .child(kind_mark(
                ("found-kind", ix),
                kind,
                project.unwrap_or_default(),
                pal,
            ))
            .children(host.map(|h| host_icon(("found-host", ix), &h, cx)))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .when(t.archived, |d| d.text_color(pal.muted_fg))
                    .child(t.title.clone()),
            )
            .when(t.archived, |d| {
                d.child(
                    div()
                        .id(("found-archived", ix))
                        .flex_none()
                        .tooltip(crate::panel::tip("Archived".into()))
                        .child(
                            icon("archive")
                                .with_size(Size::Size(px(crate::theme::glyph::SM)))
                                .text_color(pal.muted_fg),
                        ),
                )
            })
            .child(div().flex_1())
            .children(
                project
                    .filter(|p| *p != t.title)
                    .map(|p| project_chip(pal, p)),
            )
            .into_any_element()
    }

    /// Hides or shows the sidebar. It sits at the window's top-left in both states: in the
    /// sidebar, or in the leftmost header while the sidebar is hidden.
    pub(crate) fn render_sidebar_toggle(&self, cx: &mut Context<Self>) -> Button {
        let verb = if self.sidebar_shown { "Hide" } else { "Show" };
        Button::new("toggle-sidebar")
            .icon(icon("panel-left"))
            .ghost()
            // Clear of the macOS traffic lights.
            .ml(px(crate::chrome::reserved_left()))
            .tooltip(with_hint(
                &format!("{verb} sidebar"),
                Cmd::ToggleSidebar,
                cx,
            ))
            .on_click(cx.listener(|app, _, window, cx| app.run(Cmd::ToggleSidebar, window, cx)))
    }

    pub(crate) fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let toggle = self.render_sidebar_toggle(cx);
        // Only the rows on screen are built (`list`); they keep their place when the count changes.
        let (rows, counts) = self.sidebar_rows(cx);
        let rows = Rc::new(rows);
        if self.side_list.item_count() != rows.len() {
            let top = self.side_list.logical_scroll_top();
            self.side_list.reset(rows.len());
            self.side_list.scroll_to(top);
        }
        let counts = |f: Filter| {
            let at = Filter::EVERY.iter().position(|x| *x == f);
            at.map_or(0, |at| counts[at])
        };
        // Too narrow for the labels on one line: a chip with an icon shows only it and its count.
        let compact = self.sidebar_width(cx) < 320.;
        let chip = |id: &'static str, label: &'static str, f: Filter, lead: Option<AnyElement>| {
            let active = self.filter == f;
            let short = compact && lead.is_some();
            div()
                .id(id)
                .when(short, |d| d.tooltip(crate::panel::tip(label.to_owned())))
                .flex()
                .items_center()
                .flex_none()
                .gap(px(4.))
                .h(px(22.))
                .px(px(8.))
                .rounded_full()
                .cursor_pointer()
                .text_size(px(crate::theme::text::XS))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if active { pal.foreground } else { pal.muted_fg })
                .when(active, |d| d.bg(pal.accent))
                .when_some(lead, |d, l| d.child(l))
                .when(!short, |d| d.child(label))
                .child(div().text_color(pal.muted_fg).child(counts(f).to_string()))
                .on_click(cx.listener(move |app, _, _, cx| {
                    app.filter = if app.filter == f { Filter::All } else { f };
                    cx.notify();
                }))
        };
        // Spins only while a thread is actually working.
        let spin = if counts(Filter::Working) > 0 {
            spinner(&pal, crate::theme::glyph::SM)
        } else {
            icon("loader-circle")
                .with_size(Size::Size(px(crate::theme::glyph::SM)))
                .text_color(pal.muted_fg)
                .into_any_element()
        };
        let ask = div()
            .size(px(6.))
            .rounded_full()
            .bg(pal.warning_fg)
            .into_any_element();
        let idle = icon("circle")
            .with_size(Size::Size(px(crate::theme::glyph::SM)))
            .text_color(pal.muted_fg)
            .into_any_element();
        let settled = icon("circle-check")
            .with_size(Size::Size(px(crate::theme::glyph::SM)))
            .text_color(pal.muted_fg)
            .into_any_element();
        let nav = |id: &'static str, glyph: &str, label: &'static str, cmd: Option<Cmd>| {
            let hover = pal.accent.opacity(0.5);
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_2()
                .h(px(30.))
                .px_2()
                .rounded(px(6.))
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .child(
                    icon(glyph)
                        .with_size(Size::Size(px(crate::theme::glyph::MD)))
                        .text_color(pal.muted_fg),
                )
                .child(label)
                .child(div().flex_1())
                .when_some(cmd.and_then(|c| hint(c, cx)), |d, h| {
                    d.child(
                        div()
                            .text_size(px(crate::theme::text::XS))
                            .text_color(pal.muted_fg)
                            .child(h),
                    )
                })
        };
        // Search stays lit while a hidden filter still narrows the list.
        let narrowed = self.searching || self.filter != Filter::All || self.show_archived;
        let top = div()
            .flex()
            .flex_col()
            .flex_none()
            .px_2()
            .pb_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(crate::theme::layout::TOPBAR))
                    .child(toggle)
                    .child(crate::chrome::drag_region(
                        div()
                            .flex()
                            .flex_1()
                            .items_center()
                            .h_full()
                            .px_2()
                            .text_size(px(crate::theme::text::SM))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.warning_fg)
                            // So that nobody takes it for the Bunshn they work in.
                            .children(crate::chrome::instance()),
                    )),
            )
            .child(
                nav(
                    "new-thread",
                    "square-pen",
                    "New thread",
                    Some(Cmd::NewThread),
                )
                .when(self.dictating_main(), |d| {
                    d.cursor_not_allowed().opacity(0.4)
                })
                .on_click(cx.listener(|app, _, window, cx| app.new_draft_here(window, cx))),
            )
            .child(
                nav("search", "search", "Search", None)
                    .when(narrowed, |d| d.bg(pal.accent))
                    .on_click(cx.listener(|app, _, window, cx| {
                        app.searching = !app.searching;
                        if app.searching {
                            app.search.update(cx, |i, cx| i.focus(window, cx));
                        } else {
                            app.search.update(cx, |i, cx| i.set_value("", window, cx));
                            app.look_up(Place::Sidebar, "", cx);
                        }
                        cx.notify();
                    })),
            )
            .child(
                nav("overview", "activity", "Observability", Some(Cmd::Overview))
                    .when(self.view == crate::View::Overview, |d| d.bg(pal.accent))
                    .on_click(cx.listener(|app, _, window, cx| app.run(Cmd::Overview, window, cx))),
            )
            .child(
                nav("automations", "zap", "Automations", Some(Cmd::Automations))
                    .debug_selector(|| "nav-automations".into())
                    .when(self.view == crate::View::Automations, |d| d.bg(pal.accent))
                    .on_click(cx.listener(|app, _, window, cx| app.open_automations(window, cx))),
            );
        // Search, grouping and filters stay out of sight until asked for.
        let controls = div()
            .flex()
            .flex_col()
            .gap_2()
            .px_2()
            .pt(px(2.))
            .pb_2()
            .child(Input::new(&self.search).small())
            .child(Select::new(&self.group_sel).small().title_prefix("Group: "))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(4.))
                    .child(chip("f-all", "All", Filter::All, None))
                    .child(chip("f-work", "Working", Filter::Working, Some(spin)))
                    .child(chip("f-ask", "Needs you", Filter::NeedsYou, Some(ask)))
                    .child(chip("f-idle", "Idle", Filter::Idle, Some(idle)))
                    .child(chip("f-set", "Settled", Filter::Settled, Some(settled)))
                    .child(
                        Button::new("show-archived")
                            .icon(icon("archive"))
                            .ghost()
                            .xsmall()
                            .selected(self.show_archived)
                            .tooltip(if self.show_archived {
                                "Hide archived threads"
                            } else {
                                "Show archived threads"
                            })
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.show_archived = !app.show_archived;
                                cx.notify();
                            })),
                    ),
            );
        // One quiet line for the rare actions.
        let footer = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .pl_4()
            .pr_2()
            .py_2()
            .child(div().flex_1())
            .children(self.update_button(cx))
            .child(
                Button::new("add-project")
                    .icon(icon("folder-plus"))
                    .ghost()
                    .small()
                    .tooltip("Add project")
                    .on_click(cx.listener(|app, _, window, cx| app.open_add_project(window, cx))),
            )
            .child(
                Button::new("settings")
                    .icon(icon("settings"))
                    .ghost()
                    .small()
                    .tooltip(with_hint("Settings", Cmd::Settings, cx))
                    .on_click(cx.listener(|app, _, window, cx| app.run(Cmd::Settings, window, cx))),
            );
        div()
            .flex()
            .flex_col()
            .size_full()
            .relative()
            .track_focus(&self.boards.nav)
            .on_key_down(
                cx.listener(|app, ev: &KeyDownEvent, window, cx| app.nav_key(ev, window, cx)),
            )
            .when(self.ring_on(Some(Section::Nav)), |d| {
                d.child(crate::sections::ring(&pal))
            })
            .bg(pal.sidebar)
            .text_size(px(crate::theme::text::MD))
            .child(top)
            .when(self.searching, |d| d.child(controls))
            .child(
                list(
                    self.side_list.clone(),
                    // In a block, so a row is as wide as the list and not as its text.
                    cx.processor(move |app: &mut Self, ix: usize, _, cx| {
                        let ring = app.ring_on(Some(Section::Nav));
                        let at = app.boards.nav_at.as_ref().filter(|_| ring);
                        let at = at.is_some_and(
                            |id| matches!(rows.get(ix), Some(Row::Thread(t)) if t.id == *id),
                        );
                        let row = rows.get(ix).map(|row| app.render_row(ix, row, cx));
                        let row = div().relative().children(row);
                        row.when(at, |d| d.child(crate::sections::ring(&palette(cx))))
                            .into_any_element()
                    }),
                )
                .flex_1()
                .min_h_0()
                .px_2()
                .pt_1(),
            )
            .child(footer)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn project_row(
        &self,
        pal: &Palette,
        pix: usize,
        project: &Project,
        open: bool,
        (count, asks): (usize, u32),
        env_chip: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pid = project.id.clone();
        let pid2 = project.id.clone();
        let app = cx.entity();
        // "No project" has nothing to manage.
        let managed = project.main_thread().is_some();
        // With one computer there is nothing to tell apart.
        let card = managed && self.envs.len() > 1;
        // Of a project kept by name nothing can be done until its computer is back.
        let kept = self.kept_only(&project.id);
        // Under Environment the row is one computer's.
        let entry = match self.settings.group {
            Group::Environment => std::slice::from_ref(&project.id),
            _ => self.joined.members(&project.id),
        };
        let off = entry.iter().all(|m| !self.env_of_project(m).connected());
        let dots: Vec<_> = (entry.iter())
            .filter(|_| entry.len() > 1)
            .map(|m| self.dot(m))
            .collect();
        // A project on one computer that is off says which.
        let gone = (off && entry.len() == 1).then(|| {
            let name = &self.env_of_project(&project.id).cfg.name;
            format!("{name} is off")
        });
        let menu = {
            let (app, id) = (app.clone(), project.id.clone());
            move |menu, window: &mut Window, cx: &mut Context<_>| {
                project_menu(&app, &id, menu, window, cx)
            }
        };
        let hover = pal.accent.opacity(0.5);
        let row = div()
            .id(("project", pix))
            .group("project")
            .when(card, |d| {
                let (press, back) = (project.id.clone(), project.id.clone());
                d.capture_any_mouse_down(cx.listener(move |app, _, _, cx| {
                    app.facts.card_mute = Some(press.clone());
                    cx.notify();
                }))
                .on_hover(cx.listener(move |app, over: &bool, _, cx| {
                    if *over && app.facts.card_mute.as_ref() == Some(&back) {
                        app.facts.card_mute = None;
                        cx.notify();
                    }
                }))
            })
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(28.))
            .px_2()
            .rounded(px(6.))
            .cursor_pointer()
            .when(off, |d| d.opacity(0.5))
            .hover(move |s| s.bg(hover))
            .on_click(cx.listener(move |app, _, _, cx| {
                // All of an entry: another of them may stand for it next time.
                let members = match app.settings.group {
                    Group::Environment => vec![pid.clone()],
                    _ => app.joined.members(&pid).to_vec(),
                };
                let folded = &mut app.settings.collapsed_projects;
                if open {
                    folded.extend(members);
                } else {
                    folded.retain(|p| !members.contains(p));
                }
                app.save_settings();
                cx.notify();
            }))
            .child(
                icon(if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                })
                .with_size(Size::Size(px(crate::theme::glyph::SM)))
                .text_color(pal.muted_fg),
            )
            .child(project_tile(pal, pix, &project.name))
            .child(
                div()
                    .id(("project-name", pix))
                    .min_w_0()
                    .font_weight(FontWeight::MEDIUM)
                    .truncate()
                    .on_hover(cx.listener(|app, over: &bool, _, cx| {
                        if !over && std::mem::take(&mut app.no_path_tip) {
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|app, _, _, cx| {
                            app.no_path_tip = true;
                            cx.notify();
                        }),
                    )
                    // The card says more, in the same place.
                    .when(managed && !card && !self.no_path_tip, |d| {
                        d.tooltip(crate::panel::tip(
                            project
                                .folder()
                                .unwrap_or(crate::picker::NO_FOLDER)
                                .to_owned(),
                        ))
                    })
                    .child(project.name.clone()),
            )
            .when(env_chip && !off, |d| {
                let host = self.host_of_project(&project.id);
                d.children(host.map(|h| host_icon(("project-host", pix), &h, cx)))
            })
            .child(div().flex_1())
            .child(
                div()
                    .id(("project-acts", pix))
                    .flex()
                    .flex_none()
                    .gap(px(2.))
                    .invisible()
                    .group_hover("project", |s| s.visible())
                    // A click here does not fold the project.
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .when(kept, |d| d.hidden())
                    .child(
                        Button::new(("new-in", pix))
                            .icon(icon("plus"))
                            .ghost()
                            .xsmall()
                            .disabled(self.dictating_main())
                            .tooltip("New thread")
                            .on_click(cx.listener(move |app, _, window, cx| {
                                cx.stop_propagation();
                                // Under Environment the row is one computer's.
                                let apart = app.settings.group == Group::Environment;
                                let project = if apart {
                                    pid2.clone()
                                } else {
                                    app.preferred(&pid2)
                                };
                                app.new_thread(project, window, cx);
                            })),
                    )
                    .when(managed, |d| {
                        d.child(
                            Button::new(("project-more", pix))
                                .icon(icon("ellipsis"))
                                .ghost()
                                .xsmall()
                                .dropdown_menu(menu.clone()),
                        )
                    }),
            )
            .children((asks > 0).then(|| below_mark(pal, asks)))
            .children(dots.into_iter().map(|d| dot_mark(pal, d)))
            .children(gone.as_ref().map(|_| dot_mark(pal, Dot::Off)))
            .children(gone.clone().map(|text| {
                div()
                    .flex_none()
                    .text_size(px(crate::theme::text::SM))
                    .text_color(pal.muted_fg)
                    .child(text)
            }))
            .when(gone.is_none() || count > 0, |d| {
                d.child(
                    div()
                        .text_size(px(crate::theme::text::SM))
                        .text_color(pal.muted_fg)
                        .child(count.to_string()),
                )
            });
        let row = if managed && !kept {
            row.context_menu(menu).into_any_element()
        } else {
            row.into_any_element()
        };
        if !card {
            return row;
        }
        let (app, opened, id) = (cx.entity(), cx.entity(), project.id.clone());
        let of = project.id.clone();
        let muted = self.facts.card_mute.as_ref() == Some(&project.id);
        HoverCard::new(("project-card", pix))
            .anchor(Anchor::LeftCenter)
            .open_delay(Duration::from_millis(500))
            .w(px(320.))
            .p(px(0.))
            .when(muted, |c| c.invisible())
            .trigger(div().w_full().child(row))
            .on_open_change(move |open, _, cx| {
                if *open {
                    opened.update(cx, |app, cx| app.card_opens(&of, cx));
                }
            })
            .content(move |_, _, cx| {
                app.update(cx, |app, cx| {
                    let pal = palette(cx);
                    app.render_computers(&id, false, &pal, cx)
                })
            })
            .into_any_element()
    }

    fn thread_row(
        &self,
        pal: &Palette,
        ix: usize,
        t: &ThreadRow,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // A second line only for its project, branch or PR.
        let two_lines = self.settings.density == Density::Comfortable
            && (show_project_chip(t) || t.branch.is_some() || t.pr.is_some());
        let (row_h, pad) = if two_lines { (44., 5.) } else { (30., 6.) };
        let open = t.lit;
        // On a page, its own row is the lit one.
        let selected = open && self.view == crate::View::Chat;
        // The open thread cannot be changed while dictating.
        let held = self.dictating_main() && !open;
        let lp = t.base_lp;
        let id = t.id.clone();
        let hover = pal.accent.opacity(0.5);
        // On hover; the menu of the row has them too.
        let acts = t.acts();
        let settle = acts.settle.map(|settled| {
            let sid = t.id.clone();
            Button::new(("settle", ix))
                .icon(icon(if settled { "circle-check" } else { "check" }))
                .ghost()
                .xsmall()
                .selected(settled)
                .tooltip(if settled { "Reopen" } else { "Settle" })
                .on_click(cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    app.settle(sid.clone(), !settled, window, cx);
                }))
        });
        let archive = acts.archive.map(|restore| {
            let aid = t.id.clone();
            Button::new(("archive", ix))
                .icon(icon(if restore {
                    "archive-restore"
                } else {
                    "archive"
                }))
                .ghost()
                .xsmall()
                .tooltip(if restore { "Restore" } else { "Archive" })
                .on_click(cx.listener(move |app, _, _, cx| {
                    cx.stop_propagation();
                    app.archive(aid.clone(), !restore, cx);
                }))
        });
        let delete = acts.delete.then(|| {
            let did = t.id.clone();
            Button::new(("delete", ix))
                .icon(icon("trash"))
                .ghost()
                .xsmall()
                .tooltip("Delete thread…")
                .on_click(cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    app.confirm_delete_thread(did.clone(), window, cx);
                }))
        });
        // A request, its own or below it, comes first: it waits for the user.
        let free = t.status != ThreadStatus::NeedsYou && t.asks == 0;
        let stopped = free.then(|| self.stopped_mark(&t.id, pal)).flatten();
        let setup = free.then(|| self.setup_below(&t.id, pal)).flatten();
        // The width of the lines: without the padding of the list, and of the row at its right.
        let line_w = self.sidebar_width(cx) - 1.5 * self.settings.ui_font_size - lp;
        // What stands at the end of the first line, with the space before it.
        let trailing_w = match (t.status, &t.pr) {
            _ if stopped.is_some() => 70.,
            _ if t.asks > 0 => 16. + 8. * t.asks.to_string().len() as f32,
            _ if setup.is_some() => 30.,
            (ThreadStatus::Idle, Some(pr)) if !two_lines => {
                let digits = pr.number.map_or(0, |n| n.to_string().len() + 1);
                6. + (14. + 7. * digits as f32).max(24.)
            }
            (ThreadStatus::Idle, _) if self.reading_of() == Some(&t.id) => 30.,
            (ThreadStatus::Idle, _) if !self.settings.show_timestamps => 0.,
            _ => 30.,
        };
        // The pencil of a message not sent stands before it.
        let pencil_w = match t.unsent {
            true => crate::theme::glyph::SM + 6.,
            false => 0.,
        };
        // The buttons leave half of the title's place, so that a click there opens the thread:
        // those that find no place are in the menu of the row. The first kept: settle, archive,
        // delete.
        let room = (line_w - ICONS_W - trailing_w - pencil_w) / 2.;
        let fit = ((room + 2.) / ACT_W).floor().max(0.) as usize;
        let there = [settle.is_some(), archive.is_some(), delete.is_some()];
        let [settle_fits, archive_fits, delete_fits] = acts_kept(there, fit);
        // Only an ordinary thread shows its pin: a main thread and the orchestrator have their
        // place on top.
        let pin = acts.pin.filter(|_| t.kind() == Kind::Plain);
        let lead = match pin {
            None => kind_mark(("kind", ix), t.kind(), &t.project, pal),
            Some(pinned) => self.pin_mark(pal, ix, &t.id, pinned, cx),
        };
        let actions = (settle.is_some() || archive.is_some() || delete.is_some()).then(|| {
            div()
                .absolute()
                // At the end of the title's place: what stands after it stays visible.
                .debug_selector(|| format!("row-acts-{}", t.id.0))
                .right_0()
                .top_0()
                .h_full()
                .flex()
                .items_center()
                .gap(px(2.))
                .invisible()
                .group_hover("thread-row", |s| s.visible())
                .rounded(px(4.))
                .bg(if selected { pal.accent } else { pal.sidebar })
                .children(settle.filter(|_| settle_fits))
                .children(archive.filter(|_| archive_fits))
                .children(delete.filter(|_| delete_fits))
        });
        let wrap = div()
            .id(("thread", ix))
            .debug_selector(|| format!("row-{}", t.id.0))
            .group("thread-row")
            .relative()
            .w_full()
            .h(px(row_h + 1.))
            .cursor_pointer()
            .when(held, |d| d.cursor_not_allowed().opacity(0.4))
            .on_click(cx.listener(move |app, _, window, cx| {
                // The other lenses show the thread that is selected.
                if app.limit_lens_open() || app.view == crate::View::Automations {
                    app.view = crate::View::Chat;
                }
                app.select(id.clone(), window, cx)
            }));
        let fg = if t.muted {
            pal.muted_fg
        } else {
            pal.foreground
        };
        // Status sits where the age would be: the "needs you" dot, how many threads below need
        // you, a spinner, else the age.
        let trailing: Option<AnyElement> = stopped.or(setup).or_else(|| match t.status {
            ThreadStatus::Working | ThreadStatus::Idle if t.asks > 0 => {
                let mark = below_mark(pal, t.asks);
                let mark = mark.debug_selector(|| format!("row-count-{}", t.id.0));
                Some(mark.into_any_element())
            }
            ThreadStatus::Working => Some(spinner(pal, crate::theme::glyph::SM)),
            ThreadStatus::NeedsYou => Some(
                div()
                    .size(px(7.))
                    .rounded_full()
                    .bg(pal.warning_fg)
                    .into_any_element(),
            ),
            // One line has room for the pull request or the age.
            ThreadStatus::Idle if self.reading_of() == Some(&t.id) => Some(
                icon("volume-2")
                    .with_size(Size::Size(px(crate::theme::glyph::SM)))
                    .text_color(pal.primary)
                    .into_any_element(),
            ),
            ThreadStatus::Idle if !two_lines && t.pr.is_some() => {
                t.pr.as_ref()
                    .map(|pr| pr_badge(ix, pr, true, pal).into_any_element())
            }
            ThreadStatus::Idle => self.settings.show_timestamps.then(|| {
                div()
                    .text_size(px(crate::theme::text::XS))
                    .text_color(pal.muted_fg)
                    .child(rel_time(t.updated_at))
                    .into_any_element()
            }),
        });
        let line1 = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(18.))
            .w_full()
            .child(lead.debug_selector(|| format!("row-kind-{}", t.id.0)))
            .child(
                host_icon(("host", ix), &t.host, cx)
                    .debug_selector(|| format!("row-host-{}", t.id.0)),
            )
            .child(
                div()
                    .debug_selector(|| format!("row-title-{}", t.id.0))
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_color(fg)
                            .font_weight(match (t.news, selected) {
                                (true, _) => FontWeight::BOLD,
                                (_, true) => FontWeight::MEDIUM,
                                _ => FontWeight::NORMAL,
                            })
                            .child(display_title(t)),
                    )
                    .children(actions),
            )
            .when(t.unsent, |d| {
                d.child(
                    div()
                        .id(("row-unsent", ix))
                        .debug_selector(|| format!("unsent-{}", t.id.0))
                        .flex_none()
                        .tooltip(crate::panel::tip("A message here is not sent yet".into()))
                        .child(
                            icon("pencil")
                                .with_size(Size::Size(px(crate::theme::glyph::SM)))
                                .text_color(pal.muted_fg),
                        ),
                )
            })
            .when_some(trailing, |d, s| {
                d.child(
                    div()
                        .debug_selector(|| format!("row-end-{}", t.id.0))
                        .flex_none()
                        .min_w(px(24.))
                        .flex()
                        .justify_end()
                        .child(s),
                )
            });
        let small = |name: &str| {
            icon(name)
                .with_size(Size::Size(px(crate::theme::glyph::SM)))
                .text_color(pal.muted_fg)
        };
        // Width left for the branch and PR badge beside the project.
        let chip_w = match show_project_chip(t) {
            true => (t.project.chars().count() as f32 * 5.5 + 16.).min(110.) + 5.,
            false => 0.,
        };
        let pr_badge = t.pr.as_ref().map(|pr| {
            let number = pr.number.map_or(0, |n| n.to_string().len() + 1);
            let fits = |b: &String| {
                crate::layout::pr_number_fits(line_w - ICONS_W - chip_w, b.chars().count(), number)
            };
            pr_badge(ix, pr, t.branch.as_ref().is_none_or(fits), pal)
        });
        let line2 = div()
            .debug_selector(|| format!("row-line2-{}", t.id.0))
            .flex()
            .items_center()
            .gap(px(5.))
            .h(px(16.))
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .text_size(px(crate::theme::text::XS))
            .text_color(pal.muted_fg)
            .when(show_project_chip(t), |d| {
                d.child(project_chip(pal, &t.project))
            })
            .when_some(t.branch.clone(), |d, b| {
                // It gives way to what stands beside it, and is cut only then.
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .min_w_0()
                        .child(small(crate::git::branch_glyph(t.worktree)))
                        .child(
                            div()
                                .debug_selector(|| format!("row-branch-{}", t.id.0))
                                .min_w_0()
                                .truncate()
                                .child(b),
                        ),
                )
            })
            .children(pr_badge);
        // It begins under the title at any scale: two spaces as wide as the icons round as they do.
        let under_icon = || div().flex_none().w(px(crate::theme::glyph::MD));
        let line2 = div()
            .flex()
            .gap(px(6.))
            .child(under_icon())
            .child(under_icon())
            .child(line2);
        wrap.child(
            div()
                .flex()
                .flex_col()
                .gap(px(1.))
                .w_full()
                .h(px(row_h))
                .py(px(pad))
                .pr_2()
                .pl(px(lp))
                .rounded(px(6.))
                .when(selected, |d| {
                    d.bg(pal.accent).debug_selector(|| "row-lit".into())
                })
                .when(!selected, |d| d.hover(move |s| s.bg(hover)))
                .child(line1)
                .when(two_lines, |d| d.child(line2)),
        )
        .context_menu({
            let (app, id) = (cx.entity(), t.id.clone());
            move |menu, window, cx| thread_menu(&app, &id, acts, menu, window, cx)
        })
        .into_any_element()
    }

    /// The first icon of an ordinary thread, which pins and unpins it: a pin while it is pinned or
    /// the pointer is on the row, else a chat.
    fn pin_mark(
        &self,
        pal: &Palette,
        ix: usize,
        id: &ThreadId,
        pinned: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (tid, size) = (id.clone(), crate::theme::glyph::MD);
        let label = match pinned {
            true => "Pinned thread. Click to unpin",
            false => "Thread. Click to pin",
        };
        let glyph = icon("pin").with_size(Size::Size(px(size)));
        let button = Button::new(("pin", ix))
            // Not its `icon`, which the button would make smaller.
            .child(glyph.text_color(pal.muted_fg))
            .ghost()
            .xsmall()
            .p_0()
            .size(px(size))
            .accessibility_label(label)
            .tooltip(label)
            .on_click(cx.listener(move |app, _, _, cx| {
                cx.stop_propagation();
                app.pin(tid.clone(), !pinned, cx);
            }));
        let mark = div().id(("kind", ix)).flex_none().relative().size(px(size));
        if pinned {
            return mark.child(button);
        }
        mark.role(Role::Image)
            .aria_label(Kind::Plain.says(""))
            .child(
                div()
                    .group_hover("thread-row", |s| s.invisible())
                    .child(kind_icon(false, pal)),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .invisible()
                    .group_hover("thread-row", |s| s.visible())
                    .child(button),
            )
    }

    /// Go to a message box: of a thread, or of a new one that is written but not sent.
    pub(crate) fn open_box(&mut self, to: &MessageTo, window: &mut Window, cx: &mut Context<Self>) {
        match to.clone() {
            MessageTo::New(project) => self.start_draft(project, window, cx),
            MessageTo::Child(child) => self.child_draft(child, None, window, cx),
            MessageTo::Thread(id) | MessageTo::Answer(id, _) => self.open_sub(&id, window, cx),
        }
    }

    /// A new thread that is written but not sent: its first line, and a pencil for its status.
    fn unsent_row(
        &self,
        pal: &Palette,
        ix: usize,
        u: Unsent,
        lp: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.unsent.to.as_ref() == Some(&u.to);
        let selected = open && self.view == crate::View::Chat;
        let hover = pal.accent.opacity(0.5);
        let line = u.text.lines().map(str::trim).find(|l| !l.is_empty());
        let title = line.map_or_else(|| crate::attach::names(&u.files), str::to_owned);
        let title: String = title.chars().take(200).collect();
        let host = (self.project_of(&u.to)).and_then(|p| self.host_of_project(p));
        let what = match &u.to {
            MessageTo::Child(ChildOf::Spawn(_)) => "sub-thread",
            MessageTo::Child(ChildOf::Fork(..)) => "fork",
            MessageTo::Child(ChildOf::Side(_)) => "side chat",
            _ => "thread",
        };
        div()
            .id(("unsent", ix))
            .w_full()
            .h(px(31.))
            .cursor_pointer()
            .when(self.dictating_main() && !open, |d| {
                d.cursor_not_allowed().opacity(0.4)
            })
            .tooltip(crate::panel::tip(format!("New {what}, not sent yet")))
            .on_click(cx.listener(move |app, _, window, cx| app.open_box(&u.to, window, cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(30.))
                    .pr_2()
                    .pl(px(lp))
                    .rounded(px(6.))
                    .when(selected, |d| {
                        d.bg(pal.accent).font_weight(FontWeight::MEDIUM)
                    })
                    .when(!selected, |d| d.hover(move |s| s.bg(hover)))
                    .child(kind_mark(("unsent-kind", ix), Kind::Plain, "", pal))
                    .children(host.map(|h| host_icon(("unsent-host", ix), &h, cx)))
                    .child(div().flex_1().min_w_0().truncate().child(title))
                    .child(
                        icon("pencil")
                            .with_size(Size::Size(px(crate::theme::glyph::SM)))
                            .text_color(pal.muted_fg),
                    ),
            )
            .into_any_element()
    }
}

/// A thread's pull request: its number, red while a check fails. A click opens its page.
fn pr_badge(ix: usize, pr: &PrInfo, number: bool, pal: &Palette) -> Stateful<Div> {
    let (glyph, col) = crate::pull::badge(pr, pal);
    let url = pr.url.clone();
    div()
        .id(("pr", ix))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(2.))
        .cursor_pointer()
        .text_size(px(crate::theme::text::XS))
        .text_color(col)
        .font_weight(FontWeight::MEDIUM)
        .child(
            icon(glyph)
                .with_size(Size::Size(px(crate::theme::glyph::SM)))
                .text_color(col),
        )
        .when_some(pr.number.filter(|_| number), |d, n| {
            d.child(format!("#{n}"))
        })
        .when_some(bunshn_client::pulls::says(pr), |d, says| {
            d.tooltip(crate::panel::tip(says))
        })
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            crate::linked_image::open_web(&url, cx);
        })
}

/// The "working" spinner, or a still glyph with reduced motion. It turns in the picture the window
/// already has: gpui-kit's `Spinner` would build the whole window again for every frame.
pub fn spinner(pal: &Palette, size: f32) -> AnyElement {
    let turn = TimedTransformation::rotation(Duration::from_millis(800), Transformation::default())
        .with_rotation_easing(Easing::EaseInOut)
        .with_max_fps(30.);
    svg()
        .path("icons/loader-circle.svg")
        .flex_none()
        .size(px(size))
        .text_color(pal.primary)
        .when(!crate::theme::reduce_motion(), |s| {
            s.with_timed_transformation(turn)
        })
        .into_any_element()
}

/// Lucide icon by file name.
pub fn icon(name: &str) -> Icon {
    Icon::default().path(format!("icons/{name}.svg"))
}

/// So many threads below a row wait for the user.
fn below_mark(pal: &Palette, asks: u32) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(5.))
        .text_size(px(crate::theme::text::SM))
        .font_weight(FontWeight::MEDIUM)
        .text_color(pal.warning_fg)
        .child(asks.to_string())
        .child(crate::below::ring(pal))
}

/// A rounded tile with a letter, tinted with `tone`.
pub(crate) fn monogram(letter: &str, size: f32, tone: Hsla) -> Div {
    div()
        .flex_none()
        .size(px(size))
        .rounded(px(if size > 16. { 5. } else { 4. }))
        .bg(tone.opacity(0.2))
        .text_color(tone)
        .text_size(px(size * 0.55))
        .font_weight(FontWeight::SEMIBOLD)
        .flex()
        .items_center()
        .justify_center()
        .child(letter.to_owned())
}

/// The tile of the project at `ix` in the list.
pub(crate) fn project_tile(pal: &Palette, ix: usize, name: &str) -> Div {
    let tone = [pal.primary, pal.success, pal.warning_fg][ix % 3];
    let letter = name.chars().next().map(|c| c.to_uppercase().to_string());
    monogram(&letter.unwrap_or_default(), 16., tone)
}

/// Small outlined tag ("default", "Local").
pub(crate) fn tag(pal: &Palette, text: &str) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .h(px(15.))
        .px(px(4.))
        .rounded(px(3.))
        .border_1()
        .border_color(pal.input)
        .text_size(px(crate::theme::text::XS))
        .font_weight(FontWeight::MEDIUM)
        .text_color(pal.muted_fg)
        .child(text.to_owned())
}

/// Project chip on a thread's second line.
fn project_chip(pal: &Palette, text: &str) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .h(px(15.))
        .px(px(4.))
        .max_w(px(110.))
        .rounded(px(3.))
        .border_1()
        .border_color(pal.input)
        .bg(pal.muted)
        .text_size(px(crate::theme::text::XS))
        .font_weight(FontWeight::MEDIUM)
        .text_color(pal.muted_fg)
        .child(div().truncate().child(text.to_owned()))
}

/// What leads a row: the orchestrator and the main thread of each project, which start and lead
/// others, have the same icon; every other thread has the one of a chat.
fn kind_icon(leads: bool, pal: &Palette) -> Icon {
    let (glyph, tone) = match leads {
        true => ("network", pal.primary),
        false => ("message-square", pal.muted_fg),
    };
    icon(glyph)
        .with_size(Size::Size(px(crate::theme::glyph::MD)))
        .text_color(tone)
}

/// The same, which says what it is when pointed at or read out.
fn kind_mark(id: impl Into<ElementId>, kind: Kind, project: &str, pal: &Palette) -> Stateful<Div> {
    let label = kind.says(project);
    div()
        .id(id)
        .flex_none()
        .role(Role::Image)
        .aria_label(label.clone())
        .tooltip(crate::panel::tip(label))
        .child(kind_icon(kind != Kind::Plain, pal))
}

fn label_row(pal: &Palette, text: &str, dot: Option<Hsla>, count: usize) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(24.))
        .px_2()
        .text_size(px(crate::theme::text::XS))
        .text_color(pal.muted_fg)
        .when_some(dot, |d, c| d.child(div().size(px(6.)).rounded_full().bg(c)))
        .child(div().font_weight(FontWeight::MEDIUM).child(text.to_owned()))
        .child(div().flex_1())
        // A filter can leave a section with none of its state.
        .when(count > 0, |d| d.child(count.to_string()))
        .into_any_element()
}

/// A row's title. An untouched default thread is named after its project; under that
/// project's heading it reads "Project chat" instead of repeating the name.
fn display_title(t: &ThreadRow) -> SharedString {
    if t.is_default && t.chip == Chip::None && t.title.as_ref() == t.project.as_ref() {
        "Project chat".into()
    } else {
        t.title.clone()
    }
}

/// The row stands for its project: an untouched default thread outside its project's heading.
fn names_project(t: &ThreadRow) -> bool {
    t.chip != Chip::None && t.is_default && t.title.as_ref() == t.project.as_ref()
}

/// The project chip on line 2, unless the row sits under its project or already shows the
/// project's name as its title, or there is no project.
fn show_project_chip(t: &ThreadRow) -> bool {
    t.chip != Chip::None && !names_project(t) && !t.project.is_empty()
}

fn env_row(
    pal: &Palette,
    env: &crate::env::Env,
    look: bunshn_client::look::Look,
    count: usize,
    cx: &App,
) -> AnyElement {
    let dot = match env.status {
        crate::net::Status::Connected => pal.success,
        crate::net::Status::Connecting => pal.warning_fg,
        crate::net::Status::Disconnected(_) => pal.error,
    };
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(26.))
        .px_2()
        .text_size(px(crate::theme::text::SM))
        .child(div().size(px(7.)).rounded_full().bg(dot))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(env.cfg.name.clone()),
        )
        .child(div().flex_1())
        .child(look_icon(look, crate::theme::glyph::MD, cx))
        .child(
            div()
                .text_size(px(crate::theme::text::XS))
                .text_color(pal.muted_fg)
                .child(count.to_string()),
        )
        .into_any_element()
}

#[cfg(test)]
mod lit_tests {
    use bunshn_protocol::ThreadId;
    use gpui_kit::TestAppContext;

    use crate::View;
    use crate::drawn::{main_window, project, working};

    /// A page's row is the only one that looks selected while the page is open.
    #[gpui_kit::test]
    fn the_open_thread_is_lit_only_in_the_chat(cx: &mut TestAppContext) {
        let (app, cx) = main_window(cx);
        app.update(cx, |app, _| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, project("p", "main"));
            app.threads = vec![working(1)].into();
            app.selected = Some(ThreadId("t1".into()));
        });
        let views = [View::Chat, View::Automations, View::Overview, View::Chat];
        let lit = views.map(|view| {
            app.update(cx, |app, cx| {
                app.view = view;
                cx.notify();
            });
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.debug_bounds("row-lit").is_some()
        });
        assert_eq!(lit, [true, false, false, true]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    use bunshn_client::nav::Shape;
    use bunshn_protocol::Provider;
    use bunshn_protocol::{ORCHESTRATOR_PROJECT, PermissionMode};

    /// A thread in project `p`, updated at `at`.
    fn th(id: &str, p: &str, parent: Option<&str>, status: ThreadStatus, at: i64) -> Thread {
        Thread {
            id: ThreadId(id.into()),
            project_id: ProjectId(p.into()),
            title: id.into(),
            created_at: 0,
            updated_at: at,
            status,
            provider: Provider::ClaudeCode,
            model: None,
            permission_mode: PermissionMode::Default,
            parent_id: parent.map(|p| ThreadId(p.into())),
            origin: None,
            workspace: Workspace::Main,
            branch: None,
            pr: None,
            agent: None,
            agent_access: None,
            auto_continue: false,
            archived: false,
            settled_at: None,
            effort: None,
            pinned_at: None,
            tools: None,
            handoff: None,
            unread_at: None,
        }
    }

    fn proj(id: &str, default: &str) -> Project {
        Project {
            id: ProjectId(id.into()),
            path: format!("/{id}"),
            name: id.into(),
            default_thread_id: ThreadId(default.into()),
            single_thread: false,
            steering: String::new(),
            actions: Vec::new(),
            setup: Default::default(),
            update_method: Default::default(),
            folders: Vec::new(),
        }
    }

    struct Case {
        threads: Vec<Thread>,
        projects: Vec<Project>,
        unsent: Vec<(ProjectId, Unsent)>,
        orchestrator: Option<ThreadId>,
        show_archived: bool,
        settled_open: bool,
        collapsed_projects: HashSet<ProjectId>,
        filter: Filter,
        query: String,
        group: Group,
        envs: usize,
        selected: Option<ThreadId>,
        joined: Joined,
        offers: Vec<Offer>,
        /// The second computer is off.
        second_off: bool,
    }

    impl Case {
        fn new(group: Group, threads: Vec<Thread>, projects: Vec<Project>) -> Self {
            Case {
                threads,
                projects,
                unsent: Vec::new(),
                orchestrator: None,
                show_archived: false,
                settled_open: false,
                collapsed_projects: HashSet::new(),
                filter: Filter::All,
                query: String::new(),
                group,
                envs: 1,
                selected: None,
                joined: Joined::default(),
                offers: Vec::new(),
                second_off: false,
            }
        }

        fn rows(&self) -> Vec<Row> {
            // Project "p2" lives in the second environment.
            let env_ix = |p: &ProjectId| usize::from(p.0 == "p2");
            // Its computer is switched off.
            let host = |p: &ProjectId| {
                let far = p.0 == "p2";
                Host {
                    name: if far { "devbox" } else { "Local" }.into(),
                    there: !(far && (self.second_off || self.joined.is_joined(p))),
                    look: bunshn_client::look::looks(&[(&Default::default(), "x")])[0],
                }
            };
            rows(&RowsIn {
                threads: &self.threads,
                nav: Nav::with(
                    &self.threads,
                    Rc::new(Shape::new(&self.threads, &self.projects, |t| {
                        is_off(t, self.orchestrator.as_ref())
                    })),
                ),
                projects: &self.projects,
                unsent: self.unsent.clone(),
                orchestrator: self.orchestrator.clone(),
                show_archived: self.show_archived,
                settled_open: self.settled_open,
                collapsed_projects: &self.collapsed_projects,
                filter: self.filter,
                query: self.query.clone(),
                group: self.group,
                joined: &self.joined,
                host: &host,
                offers: &self.offers,
                off: &|p| self.second_off && p.0 == "p2",
                env_ix: &env_ix,
                envs: self.envs,
                dots: (Hsla::default(), Hsla::default()),
                selected: self.selected.as_ref(),
            })
            .0
        }

        /// Rows as short strings: `# label n`, `@env n`, `[project n]`, `-`, `~unsent text`, and
        /// threads as their id, with flags.
        fn lines(&self) -> Vec<String> {
            self.rows().iter().map(line).collect()
        }
    }

    fn line(r: &Row) -> String {
        match r {
            Row::Label { text, count, .. } => format!("# {text} {count}"),
            Row::Env { ix, count } => format!("@{ix} {count}"),
            Row::Project {
                project,
                open,
                count,
                asks,
                env_chip,
                ..
            } => format!(
                "[{} {count}{}{}{}]",
                project.name,
                if *asks > 0 {
                    format!(" ({asks})")
                } else {
                    String::new()
                },
                if *open { "" } else { " closed" },
                if *env_chip { " env" } else { "" }
            ),
            Row::Found(id) => format!("? {}", id.0),
            Row::FoundLine { text, .. } => format!("?   {}", text.text),
            Row::Note(text) => format!("? {text}"),
            Row::Offer(o, name) => {
                let name = name.as_deref().unwrap_or_default();
                format!("+{name} {}", o.computer)
            }
            Row::Settled { count, .. } => format!("> Settled {count}"),
            Row::Gap => "-".into(),
            Row::Unsent(u, _) => format!("~{}", u.text),
            Row::Thread(t) => {
                let mut s = t.id.0.clone();
                if t.asks > 0 {
                    s += &format!(" ({})", t.asks);
                }
                if t.muted {
                    s += " muted";
                }
                s
            }
        }
    }

    use ThreadStatus::{Idle, NeedsYou, Working};

    /// `a` (working) has a child `a1` that needs you; `c` works; `b` is idle; `d` is the
    /// unused default thread.
    fn inbox_case() -> Case {
        Case::new(
            Group::Inbox,
            vec![
                th("d", "p1", None, Idle, 0),
                th("a", "p1", None, Working, 40),
                th("a1", "p1", Some("a"), NeedsYou, 30),
                th("b", "p1", None, Idle, 20),
                th("c", "p1", None, Working, 10),
            ],
            vec![proj("p1", "d")],
        )
    }

    #[core::prelude::v1::test]
    fn an_offer_is_under_its_project_or_named_at_the_end() {
        let projects = vec![proj("p1", "d"), proj("p2", "e")];
        let mut case = Case::new(Group::Projects, Vec::new(), projects);
        case.offers = vec![Offer {
            at: ProjectId("p1".into()),
            with: ProjectId("p2".into()),
            computer: "devbox".into(),
        }];
        let at = |lines: &[String]| lines.iter().position(|l| l == "+ devbox");
        for group in [Group::Projects, Group::Environment] {
            case.group = group;
            let lines = case.lines();
            let heading = lines.iter().position(|l| l.starts_with("[p1 "));
            assert_eq!(at(&lines), heading.map(|i| i + 1), "{lines:?}");
        }
        // Without headings, and no main thread listed: on top.
        for group in [Group::Inbox, Group::None] {
            case.group = group;
            assert_eq!(case.lines()[0], "+p1 devbox");
        }
        case.group = Group::None;
        case.threads = vec![th("d", "p1", None, ThreadStatus::Idle, 0)];
        let lines = case.lines();
        assert_eq!(at(&lines), Some(1), "{lines:?}");
        case.query = "till".into();
        assert!(!case.lines().iter().any(|l| l.starts_with('+')));
    }

    #[core::prelude::v1::test]
    fn a_project_of_a_computer_that_is_off_is_listed_in_every_grouping() {
        let projects = vec![proj("p1", "d"), proj("p2", "e")];
        let threads = vec![th("d", "p1", None, ThreadStatus::Idle, 0)];
        let mut case = Case::new(Group::None, threads, projects);
        case.envs = 2;
        assert!(!case.lines().iter().any(|l| l.starts_with("[p2")));
        case.second_off = true;
        for group in [
            Group::None,
            Group::Inbox,
            Group::Projects,
            Group::Environment,
        ] {
            case.group = group;
            let lines = case.lines();
            let heads = lines.iter().filter(|l| l.starts_with("[p2 0"));
            assert_eq!(heads.count(), 1, "{lines:?}");
        }
    }

    #[core::prelude::v1::test]
    fn a_project_on_two_computers_is_one_group_with_both_main_threads() {
        let mut c = projects_case(Group::Projects);
        c.envs = 2;
        let ids = [ProjectId("p1".into()), ProjectId("p2".into())];
        let candidates: Vec<_> = (ids.iter().zip(["local", "devbox"]))
            .map(|(id, env)| crate::join::Candidate {
                id,
                env,
                remote: Some("example.com/shop"),
            })
            .collect();
        c.joined = crate::join::join(&candidates, &[], &HashSet::new());
        let rows = c.rows();
        let heads: Vec<_> = rows
            .iter()
            .filter(|r| matches!(r, Row::Project { .. }))
            .collect();
        assert!(matches!(
            heads[..],
            [Row::Project {
                env_chip: false,
                ..
            }]
        ));
        let threads: Vec<_> = rows
            .iter()
            .filter_map(|r| match r {
                Row::Thread(t) => {
                    let name = t.host.name.to_string();
                    Some((t.id.0.clone(), name, t.is_default, t.muted))
                }
                _ => None,
            })
            .collect();
        // Both main threads lead; those of the computer that is off are greyed.
        assert!(threads[0].2 && threads[1].2, "{threads:?}");
        for (id, name, _, muted) in &threads {
            assert_eq!(*muted, name == "devbox", "{id}");
        }
        assert!(threads.iter().any(|t| t.1 == "devbox"));
        assert_eq!(
            threads.len(),
            rows.iter().filter(|r| matches!(r, Row::Thread(_))).count()
        );

        // Grouped by computer they are apart, each under its own, as before.
        c.group = Group::Environment;
        let apart = c.rows();
        let heads = apart.iter().filter(|r| matches!(r, Row::Project { .. }));
        assert_eq!(heads.count(), 2);
    }

    #[core::prelude::v1::test]
    fn inbox_lists_each_tree_in_its_most_urgent_section() {
        assert_eq!(
            inbox_case().lines(),
            [
                "d",
                "-",
                "# Needs you 1",
                "a (1)",
                "-",
                "# Finished 1",
                "b",
                "-",
                "# Working 1",
                "c"
            ]
        );
    }

    fn projects_case(group: Group) -> Case {
        Case::new(
            group,
            vec![
                th("d1", "p1", None, Idle, 0),
                th("x", "p1", None, Working, 30),
                th("x1", "p1", Some("x"), Idle, 25),
                th("d2", "p2", None, Idle, 0),
                th("y", "p2", None, Idle, 20),
            ],
            vec![proj("p1", "d1"), proj("p2", "d2")],
        )
    }

    #[core::prelude::v1::test]
    fn projects_group_lists_default_thread_first() {
        let c = projects_case(Group::Projects);
        assert_eq!(c.lines(), ["[p1 2]", "d1", "x", "[p2 2]", "d2", "y"]);
    }

    #[core::prelude::v1::test]
    fn no_project_is_a_group_while_it_has_threads_and_never_a_chip() {
        let mut c = projects_case(Group::Projects);
        c.projects.push(proj("none", ""));
        let before = c.lines();
        assert_eq!(before.last().unwrap(), "y");
        c.threads.push(th("z", "none", None, Idle, 50));
        assert_eq!(c.lines()[before.len()..], ["[none 1]", "z"]);
        c.group = Group::None;
        let rows = c.rows();
        let chip = |id: &str| {
            rows.iter()
                .any(|r| matches!(r, Row::Thread(t) if t.id.0 == id && show_project_chip(t)))
        };
        assert!(chip("y") && !chip("z"));
    }

    #[core::prelude::v1::test]
    fn projects_group_collapsed_project_and_env_chip() {
        let mut c = projects_case(Group::Projects);
        c.collapsed_projects.insert(ProjectId("p1".into()));
        c.envs = 2;
        assert_eq!(c.lines(), ["[p1 2 closed env]", "[p2 2 env]", "d2", "y"]);
    }

    #[core::prelude::v1::test]
    fn environment_group_heads_projects_with_their_environment() {
        let mut c = projects_case(Group::Environment);
        c.envs = 2;
        assert_eq!(
            c.lines(),
            ["@0 2", "[p1 2]", "d1", "x", "@1 2", "[p2 2]", "d2", "y"]
        );
    }

    #[core::prelude::v1::test]
    fn none_group_lists_pinned_then_roots_by_recency() {
        let mut c = projects_case(Group::None);
        assert_eq!(c.lines(), ["x", "y", "d1", "d2"]);
        // Pins lead in the order they were made; activity does not move them.
        c.threads[3].pinned_at = Some(1);
        c.threads[4].pinned_at = Some(2);
        assert_eq!(c.lines(), ["d2", "y", "x", "d1"]);
    }

    #[core::prelude::v1::test]
    fn unsent_threads_come_after_the_ones_that_keep_their_place() {
        let mut c = projects_case(Group::None);
        c.threads[3].pinned_at = Some(1);
        for (p, text) in [("p1", "Fix it"), ("p2", "Test it")] {
            let p = ProjectId(p.into());
            let u = Unsent {
                text: text.into(),
                ..Unsent::nothing(MessageTo::New(p.clone()))
            };
            c.unsent.push((p, u));
        }
        assert_eq!(c.lines(), ["d2", "~Fix it", "~Test it", "x", "y", "d1"]);
        c.group = Group::Projects;
        assert_eq!(
            c.lines(),
            [
                "[p1 3]", "d1", "~Fix it", "x", "[p2 3]", "d2", "~Test it", "y"
            ]
        );
        // In the Inbox they are above the sections.
        c.group = Group::Inbox;
        c.threads.clear();
        assert_eq!(c.lines(), ["~Fix it", "~Test it"]);
        // Searching finds them; a filter is about what threads do.
        c.query = "test".into();
        assert_eq!(c.lines(), ["~Test it"]);
        c.filter = Filter::Idle;
        assert!(c.lines().is_empty());
    }

    /// One thread per filter case under group None.
    fn filter_case(filter: Filter) -> Vec<String> {
        let mut settled = th("s", "p1", None, Idle, 10);
        settled.settled_at = Some(5);
        let mut c = Case::new(
            Group::None,
            vec![
                th("w", "p1", None, Working, 40),
                th("n", "p1", None, Idle, 30),
                th("n1", "p1", Some("n"), NeedsYou, 30),
                th("i", "p1", None, Idle, 20),
                settled,
            ],
            vec![proj("p1", "i")],
        );
        c.filter = filter;
        c.lines()
    }

    #[core::prelude::v1::test]
    fn filter_chips() {
        assert_eq!(filter_case(Filter::All), ["w", "n (1)", "i"]);
        assert_eq!(filter_case(Filter::Working), ["w"]);
        // A main thread stands for all that is below it.
        assert_eq!(filter_case(Filter::NeedsYou), ["n (1)"]);
        assert_eq!(filter_case(Filter::Idle), ["i"]);
        assert_eq!(filter_case(Filter::Settled), ["s"]);
    }

    /// Main has a child that has a child, which asks: its row says so, and so does the project.
    #[core::prelude::v1::test]
    fn the_row_of_a_main_thread_says_what_waits_below_it() {
        let mut c = Case::new(
            Group::Projects,
            vec![
                th("m", "p1", None, Idle, 40),
                th("k", "p1", Some("m"), Working, 30),
                th("g", "p1", Some("k"), NeedsYou, 20),
                th("h", "p1", Some("m"), NeedsYou, 10),
            ],
            vec![proj("p1", "m")],
        );
        assert_eq!(c.lines(), ["[p1 1 (2)]", "m (2)"]);
        c.collapsed_projects.insert(ProjectId("p1".into()));
        assert_eq!(c.lines(), ["[p1 1 (2) closed]"]);
        // Settled ones are back while they ask or work.
        c.collapsed_projects.clear();
        for t in &mut c.threads {
            t.settled_at = Some(5);
        }
        assert_eq!(c.lines(), ["[p1 1 (2)]", "m (2)"]);
        c.threads[2].status = Idle;
        c.threads[3].status = Idle;
        assert_eq!(c.lines(), ["[p1 1]", "m"]);
        c.threads[1].status = Idle;
        assert_eq!(c.lines(), ["[p1 0]"]);
    }

    fn lit(c: &Case) -> Vec<String> {
        let rows = c.rows().into_iter().filter_map(|r| match r {
            Row::Thread(t) if t.lit => Some(t.id.0),
            _ => None,
        });
        rows.collect()
    }

    #[core::prelude::v1::test]
    fn the_row_of_the_main_thread_stands_for_an_open_sub_thread() {
        let mut c = inbox_case();
        c.selected = Some(ThreadId("a1".into()));
        assert_eq!(lit(&c), ["a"]);
        // A search finds the sub-thread itself.
        c.query = "a1".into();
        assert_eq!(c.lines(), ["# Needs you 1", "a1"]);
        assert_eq!(lit(&c), ["a1"]);
    }

    /// Whatever the trees look like, no thread is lost and none that waits is quiet.
    #[core::prelude::v1::test]
    fn every_thread_is_reached_from_one_row_in_every_grouping() {
        let orchestrator = ThreadId("orchestrator".into());
        for seed in 0..400 {
            let (mut threads, projects) = bunshn_client::nav::many(seed);
            if seed % 2 == 0 {
                // What it started without a project.
                for t in &mut threads {
                    if t.parent_id.as_ref() == Some(&orchestrator) {
                        t.project_id = ProjectId(ORCHESTRATOR_PROJECT.into());
                    }
                }
            }
            for group in Group::ALL {
                let mut c = Case::new(group, threads.clone(), projects.clone());
                let on = seed % 3 > 0;
                c.orchestrator = on.then(|| orchestrator.clone());
                let there = |t: &&Thread| !t.archived && (on || t.id != orchestrator);
                let seen: Vec<Thread> = c.threads.iter().filter(there).cloned().collect();
                let nav = Nav::new(&seen, &projects);
                let rows = c.rows();
                // Each row, and under which heading.
                let mut heading = "";
                let mut listed = Vec::new();
                for r in &rows {
                    match r {
                        Row::Label { text, .. } => heading = text,
                        Row::Thread(t) => listed.push((t, heading)),
                        _ => {}
                    }
                }
                for t in &seen {
                    let at = format!("{seed} {group:?} {}", t.id.0);
                    let main = nav.main(&t.id).unwrap();
                    let its: Vec<_> = listed.iter().filter(|(r, _)| r.id == main.id).collect();
                    assert!(its.len() <= 1, "{at}");
                    let waits = bunshn_client::asks::waits(t);
                    if t.settled_at.is_some() && !waits {
                        continue;
                    }
                    let (row, heading) = its.first().expect(&at);
                    let own = main.id == t.id;
                    assert!(
                        own || nav.below(&main.id).iter().any(|(_, k)| k.id == t.id),
                        "{at}"
                    );
                    if waits {
                        assert!(own || row.asks > 0, "{at}");
                        let keeps = main.pinned_at.is_some() || row.is_default || row.orchestrator;
                        assert!(
                            group != Group::Inbox || keeps || *heading == "Needs you",
                            "{at}"
                        );
                    }
                }
                // A search finds each, and the open one is lit wherever it is.
                for t in &seen {
                    c.query = t.title.to_lowercase();
                    let has = |r: &Row| matches!(r, Row::Thread(r) if r.id == t.id);
                    let found = c.rows().iter().filter(|r| has(r)).count();
                    assert_eq!(found, 1, "{seed} {group:?} {}", t.id.0);
                }
                c.query.clear();
                for t in seen.iter().filter(|t| t.settled_at.is_none()) {
                    c.selected = Some(t.id.clone());
                    assert_eq!(lit(&c).len(), 1, "{seed} {group:?} {}", t.id.0);
                }
            }
        }
    }

    #[core::prelude::v1::test]
    fn settled_threads_are_behind_one_line_and_search_finds_them() {
        let mut c = inbox_case();
        for n in 0..3 {
            let mut t = th(&format!("s{n}"), "p1", None, Idle, 100 + n);
            t.settled_at = Some(5);
            c.threads.push(t);
        }
        let tail = |c: &Case, n: usize| c.lines().split_off(c.lines().len() - n);
        assert_eq!(tail(&c, 3), ["c", "-", "> Settled 3"]);
        c.settled_open = true;
        assert_eq!(tail(&c, 4), ["> Settled 3", "s2", "s1", "s0"]);
        c.query = "s2".into();
        assert_eq!(c.lines(), ["# Finished 1", "s2"]);
    }

    #[core::prelude::v1::test]
    fn main_and_pinned_threads_keep_their_place_above_the_sections() {
        let mut c = inbox_case();
        // The main thread of p1, and a pinned one that works.
        c.threads[4].pinned_at = Some(1);
        assert_eq!(c.lines()[..4], ["d", "c", "-", "# Needs you 1"]);
        assert!(!c.lines().iter().any(|l| l.starts_with("# Finished 2")));
    }

    #[core::prelude::v1::test]
    fn filter_hides_empty_projects_and_search_matches_titles() {
        let mut c = projects_case(Group::Projects);
        c.filter = Filter::Working;
        assert_eq!(c.lines(), ["[p1 1]", "x"]);
        c.filter = Filter::All;
        c.query = "y".into();
        assert_eq!(c.lines(), ["[p1 0]", "[p2 1]", "y"]);
        // The words of a title in any order, or parts of them.
        c.threads[0].title = "Explain the entry point".into();
        for query in ["entry point", "point entry", "entry-point", "ntry"] {
            c.query = query.into();
            let found: Vec<_> = c.lines().into_iter().filter(|l| !l.contains('[')).collect();
            assert_eq!(found, [c.threads[0].id.0.as_str()], "{query}");
        }
    }

    #[core::prelude::v1::test]
    fn archived_hidden_unless_shown() {
        let mut c = projects_case(Group::None);
        c.threads[1].archived = true;
        // What was below an archived one stands by itself.
        assert_eq!(c.lines(), ["x1", "y", "d1", "d2"]);
        c.show_archived = true;
        assert_eq!(c.lines(), ["x muted", "x1", "y", "d1", "d2"]);
    }

    #[core::prelude::v1::test]
    fn orchestrator_pinned_above_every_grouping() {
        for group in Group::ALL {
            let mut c = projects_case(group);
            c.threads.push(th("o", ORCHESTRATOR_PROJECT, None, Idle, 1));
            c.threads.push(th("o1", "p1", Some("o"), Working, 50));
            c.orchestrator = Some(ThreadId("o".into()));
            let lines = c.lines();
            assert_eq!(lines[..2], ["o", "-"], "{group:?}");
            // What it starts is a main thread, listed with its project.
            assert_eq!(lines.iter().filter(|l| *l == "o1").count(), 1, "{group:?}");
            // Switched off, the orchestrator is hidden and its children stand alone.
            c.orchestrator = None;
            let lines = c.lines();
            assert!(!lines.contains(&"o".to_owned()), "{group:?}");
            assert!(lines.contains(&"o1".to_owned()), "{group:?}");
        }
    }

    /// The orchestrator and the projects' main threads lead others; the rest do not.
    #[core::prelude::v1::test]
    fn a_row_says_what_kind_of_thread_it_is() {
        for group in Group::ALL {
            let mut c = projects_case(group);
            c.threads.push(th("o", ORCHESTRATOR_PROJECT, None, Idle, 1));
            c.orchestrator = Some(ThreadId("o".into()));
            let rows = c.rows();
            let kind = |id: &str| {
                let of = |r: &Row| match r {
                    Row::Thread(t) if t.id.0 == id => Some(t.kind()),
                    _ => None,
                };
                rows.iter().find_map(of).unwrap()
            };
            assert_eq!(kind("o"), Kind::Orchestrator, "{group:?}");
            assert_eq!([kind("d1"), kind("d2")], [Kind::Main; 2], "{group:?}");
            assert_eq!([kind("x"), kind("y")], [Kind::Plain; 2], "{group:?}");
        }
        assert_eq!(Kind::Main.says("shop"), "Main thread of shop");
    }

    /// A new install: the one thread there is has never been used.
    #[core::prelude::v1::test]
    fn an_unused_main_thread_is_listed() {
        let threads = vec![th("d", "p1", None, Idle, 0)];
        let c = Case::new(Group::Inbox, threads, vec![proj("p1", "d")]);
        assert_eq!(c.lines(), ["d"]);
    }
}
