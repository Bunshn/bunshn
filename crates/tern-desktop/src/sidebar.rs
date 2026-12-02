//! Sidebar: header, group select, status chips, and the thread tree in four groupings
//! (Inbox, Projects, Environment, None). Layout numbers follow `docs/design/main-window.js`.

use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::component::{
    Icon, Selectable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    input::Input,
    select::Select,
    spinner::Spinner,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::{
    PrInfo, Project, Provider, Request, Response, Thread, ThreadId, ThreadOrigin, ThreadStatus,
    Workspace,
};

use crate::TernApp;
use crate::keymap::{Cmd, hint};
use crate::settings::{Density, Group, InboxMode};
use crate::theme::{Palette, palette};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    #[default]
    All,
    Working,
    NeedsYou,
    Settled,
}

impl Filter {
    fn matches(self, s: ThreadStatus) -> bool {
        match self {
            Filter::All => true,
            Filter::Working => s == ThreadStatus::Working,
            Filter::NeedsYou => s == ThreadStatus::NeedsYou,
            Filter::Settled => s == ThreadStatus::Idle,
        }
    }
}

/// What the second line of a thread row shows besides the provider.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Chip {
    None,
    /// Project name.
    Name,
    /// Project name with the environment glyph.
    Env,
}

struct ThreadRow {
    id: ThreadId,
    title: SharedString,
    status: ThreadStatus,
    updated_at: i64,
    provider: Provider,
    origin: Option<ThreadOrigin>,
    /// Left padding of the root level.
    base_lp: f32,
    depth: usize,
    /// For each ancestor below the root level: it has later siblings, so its guide continues.
    guides: Vec<bool>,
    is_last: bool,
    /// Expanded with visible children: draw the stub down to the first child.
    stub: bool,
    /// Children are visible (chevron shown).
    has_kids: bool,
    collapsed: bool,
    hidden_count: usize,
    muted: bool,
    chip: Chip,
    project: SharedString,
    /// Index of the project in `TernApp::projects` (its tile colour).
    project_ix: usize,
    is_default: bool,
    branch: Option<String>,
    worktree: bool,
    pr: Option<PrInfo>,
}

enum Row {
    Label {
        text: &'static str,
        dot: Option<Hsla>,
        count: usize,
    },
    Env {
        /// Index into `TernApp::envs`.
        ix: usize,
        count: usize,
    },
    Project {
        ix: usize,
        project: Project,
        open: bool,
        count: usize,
        env_chip: bool,
    },
    Thread(Box<ThreadRow>),
    Gap,
}

fn rank(s: ThreadStatus) -> u8 {
    match s {
        ThreadStatus::NeedsYou => 2,
        ThreadStatus::Working => 1,
        ThreadStatus::Idle => 0,
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

pub fn rel_time(ms: i64) -> String {
    let s = ((now_ms() - ms) / 1000).max(0);
    match s {
        0..=59 => "now".into(),
        60..=3599 => format!("{}m", s / 60),
        3600..=86399 => format!("{}h", s / 3600),
        86400..=604799 => format!("{}d", s / 86400),
        _ => format!("{}w", s / 604800),
    }
}

/// The thread forest: children by parent.
struct Forest<'a> {
    threads: &'a [Thread],
}

impl<'a> Forest<'a> {
    fn is_root(&self, t: &Thread) -> bool {
        match &t.parent_id {
            None => true,
            Some(p) => !self.threads.iter().any(|x| &x.id == p),
        }
    }

    fn kids(&self, t: &Thread) -> Vec<&'a Thread> {
        let mut k: Vec<_> = self
            .threads
            .iter()
            .filter(|x| x.parent_id.as_ref() == Some(&t.id))
            .collect();
        k.sort_by_key(|x| std::cmp::Reverse(x.updated_at));
        k
    }

    fn desc(&self, t: &Thread) -> Vec<&'a Thread> {
        self.kids(t)
            .into_iter()
            .flat_map(|k| std::iter::once(k).chain(self.desc(k)))
            .collect()
    }

    /// Most urgent status of the thread and everything below it.
    fn tree_status(&self, t: &Thread) -> ThreadStatus {
        std::iter::once(t.status)
            .chain(self.desc(t).into_iter().map(|d| d.status))
            .max_by_key(|s| rank(*s))
            .unwrap_or(ThreadStatus::Idle)
    }

    fn roots(&self) -> Vec<&'a Thread> {
        let mut r: Vec<_> = self.threads.iter().filter(|t| self.is_root(t)).collect();
        r.sort_by_key(|t| std::cmp::Reverse(t.updated_at));
        r
    }
}

struct Emit<'a> {
    forest: &'a Forest<'a>,
    collapsed: &'a HashSet<ThreadId>,
    defaults: &'a HashSet<ThreadId>,
    projects: &'a [Project],
    /// A thread is listed when it, or something below it, passes.
    pass: &'a dyn Fn(&Thread) -> bool,
    /// Listed only as context for something below it.
    muted: &'a dyn Fn(&Thread) -> bool,
    chip: Chip,
    base_lp: f32,
}

impl Emit<'_> {
    fn has(&self, t: &Thread) -> bool {
        (self.pass)(t) || self.forest.kids(t).into_iter().any(|k| self.has(k))
    }

    fn visible_kids(&self, t: &Thread) -> Vec<&Thread> {
        self.forest
            .kids(t)
            .into_iter()
            .filter(|k| self.has(k))
            .collect()
    }

    fn count(&self, t: &Thread) -> usize {
        1 + self
            .visible_kids(t)
            .into_iter()
            .map(|k| self.count(k))
            .sum::<usize>()
    }

    fn tree(&self, t: &Thread, depth: usize, guides: Vec<bool>, is_last: bool, out: &mut Vec<Row>) {
        let kids = self.visible_kids(t);
        let collapsed = !kids.is_empty() && self.collapsed.contains(&t.id);
        let status = if collapsed {
            self.forest.tree_status(t)
        } else {
            t.status
        };
        out.push(Row::Thread(Box::new(ThreadRow {
            id: t.id.clone(),
            title: t.title.clone().into(),
            status,
            updated_at: t.updated_at,
            provider: t.provider,
            origin: t.origin,
            base_lp: self.base_lp,
            depth,
            guides: guides.clone(),
            is_last,
            stub: !kids.is_empty() && !collapsed,
            has_kids: !kids.is_empty(),
            collapsed,
            hidden_count: if collapsed {
                kids.iter().map(|k| self.count(k)).sum()
            } else {
                0
            },
            muted: (self.muted)(t),
            chip: if depth == 0 { self.chip } else { Chip::None },
            project: self
                .projects
                .iter()
                .find(|p| p.id == t.project_id)
                .map(|p| p.name.clone())
                .unwrap_or_default()
                .into(),
            project_ix: self
                .projects
                .iter()
                .position(|p| p.id == t.project_id)
                .unwrap_or(0),
            is_default: self.defaults.contains(&t.id),
            branch: t.branch.clone(),
            worktree: matches!(t.workspace, Workspace::Worktree { .. }),
            pr: t.pr.clone(),
        })));
        if collapsed {
            return;
        }
        let n = kids.len();
        for (i, k) in kids.into_iter().enumerate() {
            let mut g = guides.clone();
            if depth >= 1 {
                g.push(!is_last);
            }
            self.tree(k, depth + 1, g, i + 1 == n, out);
        }
    }

    fn roots(&self, roots: Vec<&Thread>, out: &mut Vec<Row>) -> usize {
        let mut n = 0;
        for r in roots.into_iter().filter(|r| self.has(r)) {
            n += self.count(r);
            self.tree(r, 0, Vec::new(), true, out);
        }
        n
    }
}

impl TernApp {
    /// Build the flat list of sidebar rows for the current grouping, filter and search.
    fn sidebar_rows(&self, cx: &App) -> Vec<Row> {
        let pal = palette(cx);
        let forest = Forest {
            threads: &self.threads,
        };
        let defaults: HashSet<ThreadId> = self
            .projects
            .iter()
            .map(|p| p.default_thread_id.clone())
            .collect();
        let query = self.search_text(cx);
        let filter = self.filter;
        let base = move |t: &Thread| {
            filter.matches(t.status)
                && (query.is_empty() || t.title.to_lowercase().contains(&query))
        };
        let mut out = Vec::new();
        let mk = |pass: &dyn Fn(&Thread) -> bool,
                  muted: &dyn Fn(&Thread) -> bool,
                  chip: Chip,
                  base_lp: f32,
                  roots: Vec<&Thread>,
                  out: &mut Vec<Row>| {
            Emit {
                forest: &forest,
                collapsed: &self.collapsed,
                defaults: &defaults,
                projects: &self.projects,
                pass,
                muted,
                chip,
                base_lp,
            }
            .roots(roots, out)
        };
        // Default thread first, then by recency.
        let project_roots = |p: &Project| -> Vec<&Thread> {
            let mut r: Vec<&Thread> = forest
                .roots()
                .into_iter()
                .filter(|t| t.project_id == p.id)
                .collect();
            r.sort_by_key(|t| t.id != p.default_thread_id);
            r
        };
        let project_count = |p: &Project| {
            self.threads
                .iter()
                .filter(|t| t.project_id == p.id && base(t))
                .count()
        };
        match self.settings.group {
            Group::Inbox => {
                let act = |t: &Thread| t.status != ThreadStatus::Idle;
                let sections: [(&'static str, Option<Hsla>, ThreadStatus); 2] = [
                    ("Needs you", Some(pal.warning_fg), ThreadStatus::NeedsYou),
                    ("Working", Some(pal.primary), ThreadStatus::Working),
                ];
                // By default each tree lives in its most urgent section only; with "every matching
                // section" it is listed wherever one of its threads has that status.
                let every = self.settings.inbox_mode == InboxMode::Every;
                for (label, dot, status) in sections {
                    let roots: Vec<_> = forest
                        .roots()
                        .into_iter()
                        .filter(|t| every || forest.tree_status(t) == status)
                        .collect();
                    let mut rows = Vec::new();
                    let n = mk(
                        &|t| t.status == status && base(t),
                        &|t| !act(t),
                        Chip::Name,
                        8.,
                        roots,
                        &mut rows,
                    );
                    if n > 0 {
                        out.push(Row::Label {
                            text: label,
                            dot,
                            count: n,
                        });
                        out.append(&mut rows);
                        out.push(Row::Gap);
                    }
                }
                // Idle trees; an unused default thread is not "recent".
                let roots: Vec<_> = forest
                    .roots()
                    .into_iter()
                    .filter(|t| {
                        forest.tree_status(t) == ThreadStatus::Idle
                            && !(defaults.contains(&t.id) && t.updated_at <= t.created_at)
                    })
                    .take(15)
                    .collect();
                let mut rows = Vec::new();
                let n = mk(&base, &|_| false, Chip::Name, 8., roots, &mut rows);
                if n > 0 {
                    out.push(Row::Label {
                        text: "Recent",
                        dot: None,
                        count: n,
                    });
                    out.append(&mut rows);
                }
            }
            Group::Projects | Group::Environment => {
                let env = self.settings.group == Group::Environment;
                // Under Environment, each environment heads its own projects.
                let mut last_env = None;
                for (ix, p) in self.projects.iter().enumerate() {
                    if env {
                        let e = self.env_of_project(&p.id).cfg.id.clone();
                        if last_env.as_ref() != Some(&e) {
                            let eix = self.envs.iter().position(|x| x.cfg.id == e).unwrap_or(0);
                            let count = self
                                .projects
                                .iter()
                                .filter(|q| self.env_of_project(&q.id).cfg.id == e)
                                .map(project_count)
                                .sum();
                            out.push(Row::Env { ix: eix, count });
                            last_env = Some(e);
                        }
                    }
                    let count = project_count(p);
                    if count == 0 && self.filter != Filter::All {
                        continue;
                    }
                    let open = !self.collapsed_projects.contains(&p.id);
                    out.push(Row::Project {
                        ix,
                        project: p.clone(),
                        open,
                        count,
                        env_chip: !env,
                    });
                    if open {
                        mk(
                            &base,
                            &|_| false,
                            Chip::None,
                            20.,
                            project_roots(p),
                            &mut out,
                        );
                    }
                }
            }
            Group::None => {
                mk(&base, &|_| false, Chip::Env, 8., forest.roots(), &mut out);
            }
        }
        out
    }

    fn search_text(&self, cx: &App) -> String {
        if self.searching {
            self.search.read(cx).value().trim().to_lowercase()
        } else {
            String::new()
        }
    }

    pub(crate) fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let rows = self.sidebar_rows(cx);
        let mut list = div().flex().flex_col().w_full().px_2().pt_1();
        for (ix, row) in rows.into_iter().enumerate() {
            list = list.child(match row {
                Row::Label { text, dot, count } => label_row(&pal, text, dot, count),
                Row::Env { ix, count } => env_row(&pal, &self.envs[ix], count),
                Row::Project {
                    ix: pix,
                    project,
                    open,
                    count,
                    env_chip,
                } => self.project_row(&pal, pix, project, open, count, env_chip, cx),
                Row::Thread(t) => self.thread_row(&pal, ix, &t, cx),
                Row::Gap => div().h(px(6.)).into_any_element(),
            });
        }
        let counts = |f: Filter| self.threads.iter().filter(|t| f.matches(t.status)).count();
        let chip = |id: &'static str, label: &'static str, f: Filter, lead: Option<AnyElement>| {
            let active = self.filter == f;
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(3.))
                .h(px(22.))
                .px(px(4.))
                .rounded_full()
                .cursor_pointer()
                .text_size(px(10.))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if active { pal.foreground } else { pal.muted_fg })
                .when(active, |d| d.bg(pal.accent))
                .when_some(lead, |d, l| d.child(l))
                .child(label)
                .child(div().text_color(pal.muted_fg).child(counts(f).to_string()))
                .on_click(cx.listener(move |app, _, _, cx| {
                    app.filter = if app.filter == f { Filter::All } else { f };
                    cx.notify();
                }))
        };
        // An animated spinner redraws the whole window every frame, so it only spins while a
        // thread is actually working.
        let spin = if counts(Filter::Working) > 0 {
            spinner(&pal, 11.)
        } else {
            icon("loader-circle")
                .with_size(Size::Size(px(11.)))
                .text_color(pal.muted_fg)
                .into_any_element()
        };
        let ask = div()
            .size(px(6.))
            .rounded_full()
            .bg(pal.warning_fg)
            .into_any_element();
        let new_thread = Button::new("new-thread")
            .icon(icon("square-pen"))
            .ghost()
            .small()
            .tooltip(format!(
                "New thread ({})",
                hint(Cmd::NewThread).unwrap_or("")
            ))
            .on_click(cx.listener(|app, _, window, cx| app.new_draft_here(window, cx)));
        let search = Button::new("search")
            .icon(icon("search"))
            .ghost()
            .small()
            .selected(self.searching)
            .tooltip("Search threads")
            .on_click(cx.listener(|app, _, window, cx| {
                app.searching = !app.searching;
                if app.searching {
                    app.search.update(cx, |i, cx| i.focus(window, cx));
                } else {
                    app.search.update(cx, |i, cx| i.set_value("", window, cx));
                }
                cx.notify();
            }));
        // Same height as the thread header, so the top row reads as one title bar.
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .flex_none()
            .h(px(crate::theme::layout::TOPBAR))
            .px_3()
            .pl(px(12. + crate::chrome::reserved_left()))
            .child(monogram("T", 20., pal.primary))
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Tern"),
            )
            .child(crate::chrome::drag_region(div().flex_1().h_full()))
            .child(new_thread)
            .child(search);
        let controls = div()
            .flex()
            .flex_col()
            .gap_2()
            .px_2()
            .pt(px(2.))
            .pb_2()
            .when(self.searching, |d| {
                d.child(Input::new(&self.search).small())
            })
            .child(Select::new(&self.group_sel).small().title_prefix("Group: "))
            .child(
                div()
                    .flex()
                    .gap(px(1.))
                    .child(chip("f-all", "All", Filter::All, None))
                    .child(chip("f-work", "Working", Filter::Working, Some(spin)))
                    .child(chip("f-ask", "Needs you", Filter::NeedsYou, Some(ask)))
                    .child(chip("f-set", "Settled", Filter::Settled, None)),
            );
        let mut footer = div()
            .flex()
            .flex_col()
            .p_2()
            .border_t_1()
            .border_color(pal.border);
        if self.adding {
            footer = footer.child(
                div()
                    .flex()
                    .gap_1()
                    .pb_1()
                    .child(div().flex_1().child(Input::new(&self.add_input).small()))
                    .child(
                        Button::new("add-project-ok")
                            .label("Add")
                            .primary()
                            .small()
                            .on_click(
                                cx.listener(|app, _, window, cx| app.add_project(window, cx)),
                            ),
                    ),
            );
        }
        footer = footer
            .child(
                menu_row(&pal, "add-project", "plus", "Add project", None).on_click(cx.listener(
                    |app, _, window, cx| {
                        app.adding = !app.adding;
                        if app.adding {
                            app.add_input.update(cx, |i, cx| i.focus(window, cx));
                        }
                        cx.notify();
                    },
                )),
            )
            .child(
                menu_row(
                    &pal,
                    "settings",
                    "settings",
                    "Settings",
                    hint(Cmd::Settings),
                )
                .on_click(cx.listener(|app, _, _, cx| {
                    let page = app.page;
                    app.open_settings(page, cx)
                })),
            );
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(pal.sidebar)
            .text_size(px(crate::theme::size::ROW))
            .child(header)
            .child(controls)
            .child(
                div()
                    .id("sidebar-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(list),
            )
            .child(footer)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn project_row(
        &self,
        pal: &Palette,
        pix: usize,
        project: Project,
        open: bool,
        count: usize,
        env_chip: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tone = [pal.primary, pal.success, pal.warning_fg][pix % 3];
        let letter: String = project
            .name
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_default();
        let pid = project.id.clone();
        let pid2 = project.id.clone();
        let hover = pal.accent.opacity(0.5);
        div()
            .id(("project", pix))
            .group("project")
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(28.))
            .px_2()
            .rounded(px(6.))
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_click(cx.listener(move |app, _, _, cx| {
                if !app.collapsed_projects.remove(&pid) {
                    app.collapsed_projects.insert(pid.clone());
                }
                cx.notify();
            }))
            .child(
                icon(if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                })
                .with_size(Size::Size(px(12.)))
                .text_color(pal.muted_fg),
            )
            .child(monogram(&letter, 16., tone))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .truncate()
                    .child(project.name),
            )
            .when(env_chip, |d| {
                d.child(tag(pal, &self.env_of_project(&project.id).cfg.name))
            })
            .child(div().flex_1())
            .child(
                div()
                    .invisible()
                    .group_hover("project", |s| s.visible())
                    .child(
                        Button::new(("new-in", pix))
                            .icon(icon("plus"))
                            .ghost()
                            .xsmall()
                            .tooltip("New thread")
                            .on_click(cx.listener(move |app, _, window, cx| {
                                cx.stop_propagation();
                                app.new_thread(pid2.clone(), window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(pal.muted_fg)
                    .child(count.to_string()),
            )
            .into_any_element()
    }

    fn thread_row(
        &self,
        pal: &Palette,
        ix: usize,
        t: &ThreadRow,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const CONN: f32 = 1.5;
        let (row_h, pad) = match self.settings.density {
            Density::Comfortable => (44., 5.),
            Density::Compact => (38., 3.),
        };
        // Vertical centre of the title line, where connectors meet the row.
        let mid = pad + 9.;
        let selected = self.selected.as_ref() == Some(&t.id);
        let lp = t.base_lp + 16. * t.depth as f32;
        let id = t.id.clone();
        let cid = t.id.clone();
        let conn = pal.muted_fg.opacity(0.55);
        let hover = pal.accent.opacity(0.5);
        let mut wrap = div()
            .id(("thread", ix))
            .relative()
            .w_full()
            .h(px(row_h + 1.))
            .cursor_pointer()
            .on_click(cx.listener(move |app, _, window, cx| app.select(id.clone(), window, cx)));
        // Tree connectors.
        let line = |x: f32, y: f32, w: f32, h: f32| {
            div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(h))
                .bg(conn)
        };
        let guide_x = |level: usize| t.base_lp + 16. * level as f32 + 7. - CONN / 2.;
        for (i, cont) in t.guides.iter().enumerate() {
            if *cont {
                wrap = wrap.child(line(guide_x(i), 0., CONN, row_h + 1.));
            }
        }
        if t.depth >= 1 {
            let x = guide_x(t.depth - 1);
            let end = if t.is_last {
                mid + CONN / 2.
            } else {
                row_h + 1.
            };
            wrap = wrap.child(line(x, 0., CONN, end)).child(line(
                x + CONN,
                mid - CONN / 2.,
                lp - 2. - (x + CONN),
                CONN,
            ));
        }
        if t.stub {
            wrap = wrap.child(line(
                guide_x(t.depth),
                mid + 9.,
                CONN,
                row_h + 1. - mid - 9.,
            ));
        }
        let fg = if t.muted {
            pal.muted_fg
        } else {
            pal.foreground
        };
        let status: AnyElement = match t.status {
            ThreadStatus::Working => spinner(pal, 14.),
            ThreadStatus::NeedsYou => div()
                .size(px(8.))
                .rounded_full()
                .bg(pal.warning_fg)
                .into_any_element(),
            ThreadStatus::Idle => div().into_any_element(),
        };
        let line1 = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(18.))
            .w_full()
            .child(
                div()
                    .flex_none()
                    .size(px(14.))
                    .flex()
                    .items_center()
                    .justify_center()
                    // A row that stands for its project carries the project's tile while idle;
                    // working and needs-you still show their status.
                    .map(|d| {
                        if names_project(t) && t.status == ThreadStatus::Idle {
                            let letter: String = t
                                .project
                                .chars()
                                .next()
                                .map(|c| c.to_uppercase().to_string())
                                .unwrap_or_default();
                            let tone = [pal.primary, pal.success, pal.warning_fg][t.project_ix % 3];
                            d.child(monogram(&letter, 14., tone))
                        } else {
                            d.child(status)
                        }
                    }),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(fg)
                    .font_weight(if selected {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .child(display_title(t)),
            )
            .when(t.is_default && !names_project(t), |d| {
                d.child(
                    icon("pin")
                        .with_size(Size::Size(px(11.)))
                        .text_color(pal.muted_fg),
                )
            })
            .child(div().flex_1())
            .when(t.collapsed, |d| {
                d.child(
                    div()
                        .flex_none()
                        .h(px(16.))
                        .px(px(5.))
                        .rounded_full()
                        .bg(if selected { pal.input } else { pal.accent })
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.muted_fg)
                        .flex()
                        .items_center()
                        .child(t.hidden_count.to_string()),
                )
            })
            .when(t.has_kids, |d| {
                d.child(
                    div()
                        .id(("chev", ix))
                        .flex_none()
                        .child(
                            icon(if t.collapsed {
                                "chevron-right"
                            } else {
                                "chevron-down"
                            })
                            .with_size(Size::Size(px(12.)))
                            .text_color(pal.muted_fg),
                        )
                        .on_click(cx.listener(move |app, _, _, cx| {
                            cx.stop_propagation();
                            if !app.collapsed.remove(&cid) {
                                app.collapsed.insert(cid.clone());
                            }
                            cx.notify();
                        })),
                )
            })
            .when(self.settings.show_timestamps, |d| {
                d.child(
                    div()
                        .flex_none()
                        .min_w(px(24.))
                        .flex()
                        .justify_end()
                        .text_size(px(11.))
                        .text_color(pal.muted_fg)
                        .child(rel_time(t.updated_at)),
                )
            });
        let small = |name: &str| {
            icon(name)
                .with_size(Size::Size(px(11.)))
                .text_color(pal.muted_fg)
        };
        // Width left for the branch and PR badge after the fixed parts of the line.
        let fixed = 20.
            + t.origin.map_or(0., |_| 16.)
            + 16.
            + if show_project_chip(t) {
                (t.project.chars().count() as f32 * 5.5 + 16.).min(110.) + 5.
            } else {
                0.
            };
        let row_w = self.sidebar_width(cx) - lp - 8. - 1.;
        let l2 = t.branch.as_deref().map(|b| {
            crate::layout::line2(
                row_w - fixed - 5.,
                b.chars().count(),
                t.pr.as_ref()
                    .and_then(|p| p.number)
                    .map(|n| n.to_string().len() + 1),
            )
        });
        let pr_badge = t.pr.clone().map(|pr| {
            let (glyph, tone) = crate::git::pr_badge(pr.state);
            let col = tone.color(pal);
            let show_n = l2.is_none_or(|l| l.pr_number);
            let url = pr.url.clone();
            div()
                .id(("pr", ix))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(2.))
                .cursor_pointer()
                .text_color(col)
                .font_weight(FontWeight::MEDIUM)
                .child(icon(glyph).with_size(Size::Size(px(11.))).text_color(col))
                .when_some(pr.number.filter(|_| show_n), |d, n| {
                    d.child(format!("#{n}"))
                })
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    cx.open_url(&url);
                })
        });
        let line2 = div()
            .flex()
            .items_center()
            .gap(px(5.))
            .h(px(16.))
            .pl(px(20.))
            .overflow_hidden()
            .text_size(px(11.))
            .text_color(pal.muted_fg)
            .when_some(t.origin, |d, o| {
                d.child(small(match o {
                    ThreadOrigin::Fork => "git-fork",
                    ThreadOrigin::Spawn => "split",
                    ThreadOrigin::Agent => "bot",
                }))
            })
            .child(small(crate::providers::glyph(t.provider)))
            .when(show_project_chip(t), |d| {
                d.child(tag_icon(
                    pal,
                    &t.project,
                    (t.chip == Chip::Env).then_some("laptop"),
                ))
            })
            .when_some(t.branch.clone(), |d, b| {
                // Only cap the branch when the line is short of room; the estimate runs a little
                // under the real text width, so an uncapped branch that fits is not cut.
                let full = crate::layout::text_px(b.chars().count());
                let px_w = l2.map_or(120., |l| l.branch_px);
                let capped = px_w < full;
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .min_w_0()
                        .child(small(crate::git::branch_glyph(t.worktree)))
                        .child(
                            div()
                                .min_w_0()
                                .when(capped, |d| d.max_w(px(px_w)))
                                .truncate()
                                .child(b),
                        ),
                )
            })
            .children(pr_badge);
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
                .when(selected, |d| d.bg(pal.accent))
                .when(!selected, |d| d.hover(move |s| s.bg(hover)))
                .child(line1)
                .child(line2),
        )
        .into_any_element()
    }

    pub(crate) fn add_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.add_input.read(cx).value().trim().to_owned();
        if path.is_empty() {
            return;
        }
        let req = Request::AddProject { path };
        self.request_in(req, window, cx, |app, reply, window, cx| {
            match reply {
                Some(Ok(Response::Project(p))) => {
                    let thread = p.default_thread_id.clone();
                    crate::upsert(&mut app.projects, p, |p| &p.id);
                    app.adding = false;
                    app.add_input
                        .update(cx, |i, cx| i.set_value("", window, cx));
                    // Open the new project's default thread, ready for a first prompt.
                    app.select(thread, window, cx);
                }
                Some(Err(e)) => app.error = Some(e),
                _ => {}
            }
            cx.notify();
        });
    }
}

/// The "working" spinner, or a still glyph with reduced motion.
pub fn spinner(pal: &Palette, size: f32) -> AnyElement {
    if crate::theme::reduce_motion() {
        return icon("loader-circle")
            .with_size(Size::Size(px(size)))
            .text_color(pal.primary)
            .into_any_element();
    }
    Spinner::new()
        .icon(icon("loader-circle"))
        .color(pal.primary)
        .with_size(Size::Size(px(size)))
        .into_any_element()
}

/// Lucide icon by file name.
pub fn icon(name: &str) -> Icon {
    Icon::default().path(format!("icons/{name}.svg"))
}

/// A rounded tile with a letter, tinted with `tone`.
fn monogram(letter: &str, size: f32, tone: Hsla) -> Div {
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

/// Small outlined tag ("default", "Local").
fn tag(pal: &Palette, text: &str) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .h(px(15.))
        .px(px(4.))
        .rounded(px(3.))
        .border_1()
        .border_color(pal.input)
        .text_size(px(10.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(pal.muted_fg)
        .child(text.to_owned())
}

/// Project chip on a thread's second line, with an optional leading glyph.
fn tag_icon(pal: &Palette, text: &str, glyph: Option<&str>) -> Div {
    let mut d = div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(3.))
        .h(px(15.))
        .px(px(4.))
        .max_w(px(110.))
        .rounded(px(3.))
        .border_1()
        .border_color(pal.input)
        .bg(pal.muted)
        .text_size(px(10.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(pal.muted_fg);
    if let Some(g) = glyph {
        d = d.child(
            icon(g)
                .with_size(Size::Size(px(9.)))
                .text_color(pal.muted_fg),
        );
    }
    d.child(div().truncate().child(text.to_owned()))
}

fn label_row(pal: &Palette, text: &str, dot: Option<Hsla>, count: usize) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(24.))
        .px_2()
        .text_size(px(11.))
        .text_color(pal.muted_fg)
        .when_some(dot, |d, c| d.child(div().size(px(6.)).rounded_full().bg(c)))
        .child(div().font_weight(FontWeight::MEDIUM).child(text.to_owned()))
        .child(div().flex_1())
        .child(count.to_string())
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
/// project's name as its title.
fn show_project_chip(t: &ThreadRow) -> bool {
    t.chip != Chip::None && !names_project(t)
}

fn env_row(pal: &Palette, env: &crate::env::Env, count: usize) -> AnyElement {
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
        .text_size(px(12.))
        .child(div().size(px(7.)).rounded_full().bg(dot))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(env.cfg.name.clone()),
        )
        .child(div().flex_1())
        .child(
            icon(env.cfg.icon())
                .with_size(Size::Size(px(12.)))
                .text_color(pal.muted_fg),
        )
        .child(
            div()
                .text_size(px(11.))
                .text_color(pal.muted_fg)
                .child(count.to_string()),
        )
        .into_any_element()
}

/// A footer menu row: icon, label, optional key hint.
fn menu_row(
    pal: &Palette,
    id: &'static str,
    glyph: &str,
    text: &'static str,
    hint: Option<&'static str>,
) -> Stateful<Div> {
    let hover = pal.accent.opacity(0.5);
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .h(px(28.))
        .px_2()
        .rounded(px(6.))
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .child(
            icon(glyph)
                .with_size(Size::Size(px(14.)))
                .text_color(pal.muted_fg),
        )
        .child(text)
        .child(div().flex_1())
        .when_some(hint, |d, h| {
            d.child(
                div()
                    .px(px(5.))
                    .h(px(18.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(pal.input)
                    .text_size(px(11.))
                    .text_color(pal.muted_fg)
                    .child(h),
            )
        })
}
