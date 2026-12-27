//! Merges with conflicts: the card at the end of the chat (ask the agent, solve here, finish,
//! undo), and "Solve here", which takes the place of a file in the Files tab while it has places
//! left. The server does the merging (`merge.rs` there).

use bunshn_protocol::{
    ConflictFile, ConflictPart, InTheWay, Keep, MergeFile, MergeOf, OpenMerge, PermissionMode,
    ProjectId, Request, Response, Side, SyncOutcome, Thread, ThreadId, ThreadStatus, UpdateMethod,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    input::{Textarea, TextareaState},
    notification::Notification,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    BunshnApp, MessageTo,
    branchmenu::{Act, mark},
    diff::line_text,
    files::size_label,
    providers,
    sidebar::{icon, rel_time},
    theme::{self, Palette, palette, text},
};

/// Files listed on a card; the rest are counted.
const SHOWN: usize = 100;
/// Lines before the first place when a file is opened.
const ABOVE: usize = 5;

/// What the user pressed on a card, kept while changed files are in its way.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Way {
    Ask,
    Solve,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Half {
    Ours,
    Theirs,
}

/// A row of "Solve here".
#[derive(Debug, Clone, PartialEq, Eq)]
enum Row {
    Line {
        n: u32,
        text: SharedString,
        half: Option<Half>,
    },
    /// The band over one side of a place.
    Band(u32, Half),
    /// The user's own text for a place.
    Own(u32),
    Whole(Side, Side),
}

/// The text the user types for a place, which is known by what stands there.
struct Own {
    path: String,
    ours: String,
    theirs: String,
    text: Entity<TextareaState>,
}

/// The file that is being solved in the Files tab.
struct Solving {
    thread: ThreadId,
    file: Result<ConflictFile, String>,
    rows: Vec<Row>,
}

pub struct Conflicts {
    /// Every merge with conflicts, of all environments.
    pub open: Vec<OpenMerge>,
    /// A press is on its way.
    busy: bool,
    /// The changed files in the way of a start.
    blocked: Option<(ThreadId, Way, Option<String>, Vec<InTheWay>)>,
    solving: Option<Solving>,
    list: ListState,
    own: Option<Own>,
}

impl Conflicts {
    pub fn new() -> Self {
        Self {
            open: Vec::new(),
            busy: false,
            blocked: None,
            solving: None,
            list: ListState::new(0, ListAlignment::Top, px(600.)),
            own: None,
        }
    }
}

fn places(n: u32) -> String {
    format!("{n} place{}", if n == 1 { "" } else { "s" })
}

/// What the side that comes in is called.
fn their_name(m: &OpenMerge) -> String {
    match m.what {
        MergeOf::Base | MergeOf::Parent => m.from.clone(),
        MergeOf::Remote => "The remote branch".to_owned(),
        MergeOf::Stash => "The stash".to_owned(),
    }
}

fn title(m: &OpenMerge) -> String {
    let what = match m.what {
        MergeOf::Base | MergeOf::Parent => m.from.clone(),
        MergeOf::Remote => "the remote commits".to_owned(),
        MergeOf::Stash => "the stash".to_owned(),
    };
    let bringing = match m.what {
        MergeOf::Stash => "Bringing back",
        _ => "Bringing in",
    };
    if m.step.is_some() && m.stuck {
        return format!("The rebase onto {what} was cut off");
    }
    if m.step.is_some() && m.committed {
        return format!("The rebase onto {what} was finished, but not by you");
    }
    if m.stuck {
        return format!("{bringing} {what} was cut off");
    }
    if m.committed {
        return format!("The merge of {what} was committed, but not by you");
    }
    match m.started {
        true if m.step.is_some() => format!("Rebasing onto {what}"),
        true => format!("{bringing} {what}"),
        false => format!("{} and this branch changed the same lines", their_name(m)),
    }
}

/// The rows of a file, with the box for the user's own text under its place, and which row is
/// the first place.
fn rows_of(file: &ConflictFile, own: Option<(&str, &str)>) -> (Vec<Row>, usize) {
    let mut rows = Vec::new();
    let (mut n, mut place, mut first) = (1, 0, None);
    let lines = |rows: &mut Vec<Row>, text: &str, from: u32, half: Option<Half>| {
        let mut n = from;
        for line in text.lines() {
            rows.push(Row::Line {
                n,
                text: line.to_owned().into(),
                half,
            });
            n += 1;
        }
        n
    };
    for part in &file.parts {
        match part {
            ConflictPart::Text(t) => n = lines(&mut rows, t, n, None),
            ConflictPart::Place { ours, theirs } => {
                first.get_or_insert(rows.len());
                rows.push(Row::Band(place, Half::Ours));
                let after = lines(&mut rows, ours, n, Some(Half::Ours));
                rows.push(Row::Band(place, Half::Theirs));
                n = after.max(lines(&mut rows, theirs, n, Some(Half::Theirs)));
                if own == Some((ours, theirs)) {
                    rows.push(Row::Own(place));
                }
                place += 1;
            }
            ConflictPart::Whole { ours, theirs } => rows.push(Row::Whole(*ours, *theirs)),
        }
    }
    (rows, first.unwrap_or(0))
}

fn place_at(file: &ConflictFile, place: u32) -> Option<(&String, &String)> {
    let places = file.parts.iter().filter_map(|p| match p {
        ConflictPart::Place { ours, theirs } => Some((ours, theirs)),
        _ => None,
    });
    places.into_iter().nth(place as usize)
}

fn band(half: Half, pal: &Palette) -> Hsla {
    match half {
        Half::Ours => pal.info,
        // There is no role for a second side: the same lightness in purple.
        Half::Theirs => Hsla {
            h: 0.77,
            s: pal.info.s * 0.6,
            ..pal.info
        },
    }
}

fn own_box(typed: SharedString, window: &mut Window, cx: &mut App) -> Entity<TextareaState> {
    cx.new(|cx| {
        let state = TextareaState::new(window, cx);
        state.auto_grow(2, 16).default_value(typed)
    })
}

impl BunshnApp {
    pub(crate) fn put_merges(&mut self, env_id: &str, merges: Vec<OpenMerge>) {
        let envs = &self.project_env;
        let theirs = |m: &OpenMerge| envs.get(&m.project_id).is_some_and(|e| *e != env_id);
        self.conflicts.open.retain(theirs);
        self.conflicts.open.extend(merges);
    }

    pub(crate) fn merges_changed(
        &mut self,
        project: &ProjectId,
        merges: Vec<OpenMerge>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.conflicts.open.retain(|m| m.project_id != *project);
        self.conflicts.open.extend(merges);
        let gone = |of: &ThreadId| self.merge_of(of).is_none_or(|m| m.started);
        if (self.conflicts.blocked.as_ref())
            .is_some_and(|(of, _, stash, _)| stash.is_none() && gone(of))
        {
            self.conflicts.blocked = None;
        }
        self.solve_sync(window, cx);
    }

    /// The merge in the checkout that `t` works in.
    pub(crate) fn merge_in(&self, t: &Thread) -> Option<&OpenMerge> {
        self.conflicts.open.iter().find(|m| m.is_in(t))
    }

    fn merge_of(&self, id: &ThreadId) -> Option<&OpenMerge> {
        self.merge_in(self.threads.iter().find(|t| t.id == *id)?)
    }

    /// The merge the chat on screen ends with.
    pub(crate) fn merge_on_screen(&self) -> Option<&OpenMerge> {
        self.merge_in(self.selected_thread().filter(|_| self.draft.is_none())?)
    }

    /// The thread waits for the user, as its merge does.
    pub(crate) fn merge_waits(&self, id: &ThreadId) -> bool {
        self.conflicts.open.iter().any(|m| m.thread_id == *id)
    }

    // ---- the card ------------------------------------------------------------------------------

    /// Go on with the conflicts of the open thread; `stash` is the one that comes back, if it is
    /// about one, and `away` puts away what is in the way.
    fn go_solve(
        &mut self,
        way: Way,
        stash: Option<String>,
        away: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.selected.clone().filter(|_| !self.conflicts.busy) else {
            return;
        };
        if way == Way::Ask {
            if !self.in_main_window(window) {
                return self.show_in_main(window, cx, move |app, window, cx| {
                    app.go_solve(way, stash, away, window, cx)
                });
            }
            self.input.update(cx, |i, cx| i.focus(window, cx));
        }
        self.conflicts.blocked = None;
        if self.merge_of(&id).is_some_and(|m| m.started) {
            match way {
                Way::Ask => self.ask_to_solve(id, window, cx),
                Way::Solve => {
                    if let Some(path) = self.first_left(&id) {
                        self.open_file_at(path, 0, 0, window, cx);
                    }
                }
            }
            return;
        }
        let thread_id = id.clone();
        let req = match stash.clone() {
            Some(id) => Request::SolveStash { thread_id, id },
            None => Request::StartMerge {
                thread_id,
                stash: away,
            },
        };
        self.conflicts.busy = true;
        cx.notify();
        self.request_in(req, window, cx, move |app, reply, window, cx| {
            app.conflicts.busy = false;
            cx.notify();
            match reply {
                Some(Ok(Response::Sync(SyncOutcome::Blocked(files)))) => {
                    app.conflicts.blocked = Some((id, way, stash, files));
                }
                Some(Ok(Response::Sync(_))) => {
                    app.checkout_moved(&id, window, cx);
                    // It can have gone in without conflicts by now.
                    if !app.merge_of(&id).is_some_and(|m| m.started) {
                        return;
                    }
                    match way {
                        Way::Ask => app.ask_to_solve(id, window, cx),
                        Way::Solve => {
                            let path = app.first_left(&id);
                            if let Some(path) = path.filter(|_| app.selected.as_ref() == Some(&id))
                            {
                                app.bring_file(path, window, cx);
                            }
                        }
                    }
                }
                Some(Err(e)) => window.push_notification(Notification::error(e), cx),
                other => app.on_reply(other, cx),
            }
        });
    }

    /// The first file with a place left to solve.
    fn first_left(&self, id: &ThreadId) -> Option<String> {
        let files = &self.merge_of(id)?.files;
        files.iter().find(|f| f.left > 0).map(|f| f.path.clone())
    }

    /// The merge is under way: put the message for the agent into the box.
    fn ask_to_solve(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        self.conflicts.busy = true;
        let req = Request::PrepareMergeFix {
            thread_id: id.clone(),
        };
        self.request_in(req, window, cx, move |app, reply, window, cx| {
            app.conflicts.busy = false;
            match reply {
                Some(Ok(Response::CheckFix { text, files })) => {
                    app.add_typed(&MessageTo::Thread(id), &text, &files, window, cx);
                }
                Some(Err(e)) => window.push_notification(Notification::error(e), cx),
                other => app.on_reply(other, cx),
            }
            cx.notify();
        });
    }

    /// Finish or undo.
    fn end_merge(&mut self, req: Request, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = req.thread_id().cloned().filter(|_| !self.conflicts.busy) else {
            return;
        };
        self.conflicts.busy = true;
        cx.notify();
        self.request_in(req, window, cx, move |app, reply, window, cx| {
            app.conflicts.busy = false;
            match reply {
                Some(Err(e)) => window.push_notification(Notification::error(e), cx),
                Some(Ok(_)) => {}
                None => app.on_reply(None, cx),
            }
            // Also after an error: some of the files can be others now.
            app.checkout_moved(&id, window, cx);
            cx.notify();
        });
    }

    fn confirm_undo(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let app = cx.entity();
        let rebase = self.merge_of(&id).is_some_and(|m| m.step.is_some());
        let what = if rebase { "rebase" } else { "merge" };
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, id) = (app.clone(), id.clone());
            alert
                .title(format!("Undo the {what}?"))
                .description(format!(
                    "What was solved so far is lost. The files are as before the {what}; new files \
                     stay."
                ))
                .confirm()
                .ok_text("Undo all")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Cancel")
                .on_ok(move |_, window, cx| {
                    let thread_id = id.clone();
                    app.update(cx, |app, cx| {
                        app.end_merge(Request::AbortMerge { thread_id }, window, cx)
                    });
                    true
                })
        });
    }

    /// "Ask Claude" and "Solve here", for the merge or for a stash that conflicts.
    pub(crate) fn solve_buttons(
        &self,
        t: &Thread,
        stash: Option<String>,
        cx: &mut Context<Self>,
    ) -> Vec<Button> {
        let off = self.solving_off(t);
        // It cannot edit there.
        let asks = t.permission_mode != PermissionMode::Plan;
        let started = stash.is_none() && self.merge_in(t).is_some_and(|m| m.started);
        let harness = providers::label(t.provider).split(' ').next();
        let button = |key: &'static str, label: String, glyph: &str, way: Way| {
            let stash = stash.clone();
            Button::new(key)
                .small()
                .icon(icon(glyph))
                .label(label)
                .disabled(off.is_some())
                .when_some(off.clone().filter(|w| !w.is_empty()), |b, why| {
                    b.tooltip(why)
                })
                .on_click(cx.listener(move |app, _, window, cx| {
                    app.go_solve(way.clone(), stash.clone(), false, window, cx)
                }))
        };
        let ask = asks.then(|| {
            let label = format!("Ask {}", harness.unwrap_or("the agent"));
            let ask = button("merge-ask", label, "sparkles", Way::Ask);
            match started {
                true => ask.outline(),
                false => ask.primary(),
            }
        });
        // Once it is under way, a press on a file does that.
        let here = (!started || !asks)
            .then(|| button("merge-solve", "Solve here".into(), "pencil", Way::Solve).outline());
        ask.into_iter().chain(here).collect()
    }

    /// Why nothing on the card can be pressed; empty for the moment a press takes.
    fn solving_off(&self, t: &Thread) -> Option<String> {
        if !self.env_of_project(&t.project_id).connected() {
            return Some("not connected".to_owned());
        }
        let busy = self.conflicts.busy.then(String::new);
        busy.or_else(|| self.branches_off(t, None))
    }

    pub(crate) fn render_merge(&self, m: &OpenMerge, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let Some(t) = self.selected_thread() else {
            return div().into_any_element();
        };
        let off = self.solving_off(t);
        let (left, all) = m.places();
        let going = m.started && !m.stuck && !m.committed;
        let step = m.step.as_ref().filter(|_| !m.stuck && !m.committed);
        let aside = match going {
            true if left > 0 => Some((format!("{left} of {} left", places(all)), pal.warning_fg)),
            false if !m.started && m.commits > 0 => {
                let s = if m.commits == 1 { "" } else { "s" };
                let from = match m.what {
                    MergeOf::Remote => String::new(),
                    _ => format!(" from {}", m.from),
                };
                Some((format!("{} commit{s}{from}", m.commits), pal.muted_fg))
            }
            _ => None,
        };
        // "Commit 2 of 3" is what counts for a rebase, and then the places.
        let aside = match (step, aside) {
            (Some(s), Some((places, tone))) if going => {
                Some((format!("Commit {} of {} · {places}", s.at, s.of), tone))
            }
            (Some(s), _) => Some((format!("Commit {} of {}", s.at, s.of), pal.muted_fg)),
            (None, aside) => aside,
        };
        let note = match (m.stuck, m.committed) {
            (true, _) => Some("Undo all puts the files back to before it."),
            (_, true) => Some("Undo works until the next commit or push."),
            _ => None,
        };
        let id = t.id.clone();
        let press = |key: &'static str,
                     label: &'static str,
                     req: Request,
                     idle: bool,
                     cx: &mut Context<Self>| {
            Button::new(key)
                .small()
                .label(label)
                .disabled(!idle || off.is_some())
                .when_some(off.clone().filter(|w| !w.is_empty()), |b, why| {
                    b.tooltip(why)
                })
                .on_click(
                    cx.listener(move |app, _, window, cx| app.end_merge(req.clone(), window, cx)),
                )
        };
        let abort = Request::AbortMerge {
            thread_id: id.clone(),
        };
        let finish = Request::FinishMerge {
            thread_id: id.clone(),
        };
        let blocked = (self.conflicts.blocked.as_ref()).filter(|(of, ..)| *of == t.id);
        let mut acts: Vec<Button> = Vec::new();
        let last = if m.stuck {
            press("merge-undo", "Undo all", abort, true, cx).primary()
        } else if m.committed {
            acts.push(press("merge-finish", "Keep it", finish, true, cx).primary());
            press("merge-undo", "Undo", abort, true, cx).ghost()
        } else if m.started {
            let more = step.is_some_and(|s| s.at < s.of);
            let label = if more { "Next commit" } else { "Finish" };
            let glyph = if more { "arrow-right" } else { "check" };
            let done = press("merge-finish", label, finish, left == 0, cx).icon(icon(glyph));
            acts.push(match left {
                0 => done.primary(),
                _ => done.outline(),
            });
            if left > 0 {
                acts.extend(self.solve_buttons(t, None, cx));
            }
            Button::new("merge-undo")
                .ghost()
                .small()
                .label("Undo all")
                .disabled(off.is_some())
                .on_click(
                    cx.listener(move |app, _, window, cx| app.confirm_undo(id.clone(), window, cx)),
                )
        } else {
            // What is in the way has the two ways on.
            if blocked.is_none() {
                acts.extend(self.solve_buttons(t, None, cx));
            }
            press("merge-aside", "Not now", abort, true, cx).ghost()
        };
        let instead = step.filter(|_| blocked.is_none()).map(|_| {
            let (id, act) = (t.id.clone(), Act::By(m.what, UpdateMethod::Merge));
            Button::new("merge-instead")
                .outline()
                .small()
                .label("Merge instead")
                .disabled(off.is_some() || self.branch_menu.running())
                .on_click(cx.listener(move |app, _, window, cx| {
                    app.sync_branch(id.clone(), act.clone(), false, window, cx)
                }))
        });
        acts.extend(instead);
        let files = (m.files.iter().take(SHOWN).enumerate())
            .map(|(ix, f)| self.render_merge_file(ix, f, going, &pal, cx));
        let more = m.files.len().saturating_sub(SHOWN);
        let small = px(text::SM);
        div()
            .debug_selector(|| "merge-card".into())
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(14.))
            .rounded(px(10.))
            .border_1()
            .border_color(pal.warning_fg)
            .bg(pal.card)
            .font_family(theme::sans())
            .text_size(px(text::MD))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(mark("git-merge", pal.warning_fg))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title(m)),
                    )
                    .children(aside.map(|(label, tone)| {
                        div()
                            .flex_none()
                            .text_size(small)
                            .text_color(tone)
                            .child(label)
                    })),
            )
            .children(note.map(|n| div().text_size(small).text_color(pal.muted_fg).child(n)))
            .when(!m.stuck && !m.committed, |d| {
                d.child(
                    div()
                        .id("merge-files")
                        .flex()
                        .flex_col()
                        .max_h(px(260.))
                        .overflow_y_scroll()
                        .py(px(4.))
                        .rounded(px(8.))
                        .when(!going, |d| {
                            d.border_1().border_color(pal.border).bg(pal.background)
                        })
                        .children(files)
                        .when(more > 0, |d| {
                            d.child(
                                div()
                                    .px(px(10.))
                                    .text_size(small)
                                    .child(format!("and {more} more")),
                            )
                        }),
                )
            })
            .children(
                blocked.map(|b| self.render_merge_blocked(m.what, b, off.is_some(), &pal, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .children(acts)
                    .child(div().flex_1())
                    .child(last),
            )
            .into_any_element()
    }

    fn render_merge_file(
        &self,
        ix: usize,
        f: &MergeFile,
        going: bool,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let small = px(text::SM);
        let solved = going && f.left == 0;
        let lead = match (going, solved) {
            (false, _) => mark("file", pal.muted_fg),
            (_, true) => mark("circle-check", pal.success_fg),
            _ => mark("circle", pal.warning_fg),
        };
        let path = f.path.clone();
        let hover = pal.accent.opacity(0.5);
        div()
            .id(("merge-file", ix))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(30.))
            .px(px(10.))
            .child(lead)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::mono())
                    .when(solved, |d| d.text_color(pal.muted_fg))
                    .child(f.path.clone()),
            )
            .when(!going || (f.left > 0 && f.places > 1), |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(small)
                        .text_color(pal.warning_fg)
                        .child(places(if going { f.left } else { f.places })),
                )
            })
            .child(div().flex_1())
            .when_some(f.last.clone().filter(|_| !going), |d, (subject, at)| {
                d.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(small)
                        .text_color(pal.muted_fg)
                        .child(match rel_time(at) {
                            now if now == "now" => format!("“{subject}”, now"),
                            age => format!("“{subject}”, {age} ago"),
                        }),
                )
            })
            .when(going, |d| {
                d.cursor_pointer()
                    .rounded(px(6.))
                    .hover(move |s| s.bg(hover))
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.open_file_at(path.clone(), 0, 0, window, cx)
                    }))
            })
            .into_any_element()
    }

    /// The changed files in the way of the start, and the two ways on.
    fn render_merge_blocked(
        &self,
        of: MergeOf,
        (id, way, stash, files): &(ThreadId, Way, Option<String>, Vec<InTheWay>),
        off: bool,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (go, stash, commit) = (way.clone(), stash.clone(), id.clone());
        let then = match of {
            MergeOf::Base => Some(Act::Update),
            MergeOf::Remote => Some(Act::Pull),
            MergeOf::Parent | MergeOf::Stash => None,
        };
        self.render_in_the_way(files, pal)
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        Button::new("merge-stash")
                            .primary()
                            .small()
                            .icon(icon("archive"))
                            .label("Stash and go on")
                            .tooltip("They come back after Finish or Undo all")
                            .disabled(off)
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.go_solve(go.clone(), stash.clone(), true, window, cx)
                            })),
                    )
                    .child(
                        Button::new("merge-commit")
                            .outline()
                            .small()
                            .icon(icon("git-commit-horizontal"))
                            .label("Commit…")
                            .disabled(off)
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.conflicts.blocked = None;
                                match then.clone() {
                                    Some(act) => app.commit_then(commit.clone(), act, window, cx),
                                    None => app.open_commit(commit.clone(), window, cx),
                                }
                            })),
                    ),
            )
            .into_any_element()
    }

    // ---- solve here ----------------------------------------------------------------------------

    /// How many places of the file at `path` in the Files tab are left.
    pub(crate) fn places_left(&self, path: &str) -> u32 {
        let m = self.files.thread.as_ref().and_then(|id| self.merge_of(id));
        let m = m.filter(|m| m.started && !m.stuck && !m.committed);
        let file = m.and_then(|m| m.files.iter().find(|f| f.path == path));
        file.map_or(0, |f| f.left)
    }

    /// Read the shown file's places, or let go of them once none is left.
    pub(crate) fn solve_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let thread = self.files.thread.clone();
        let path = self.files.shown_path().filter(|p| self.places_left(p) > 0);
        let (Some(thread), Some(path)) = (thread, path) else {
            if let Some(was) = self.conflicts.solving.take() {
                let of = was.file.map(|f| f.path).unwrap_or_default();
                if self.places_left(&of) == 0 {
                    self.conflicts.own.take_if(|o| o.path == of);
                }
                // The file as it is now, in its place.
                if let Some(path) = self.files.shown_path() {
                    self.open_file(path, window, cx);
                }
            }
            return cx.notify();
        };
        let req = Request::GetConflict {
            thread_id: thread.clone(),
            path: path.clone(),
        };
        self.request_in(req, window, cx, move |app, reply, _, cx| match reply {
            Some(Ok(Response::Conflicted(file))) => app.put_conflict(thread, path, Ok(file), cx),
            Some(Err(e)) => app.put_conflict(thread, path, Err(e), cx),
            _ => {}
        });
        cx.notify();
    }

    fn put_conflict(
        &mut self,
        thread: ThreadId,
        path: String,
        file: Result<ConflictFile, String>,
        cx: &mut Context<Self>,
    ) {
        // Another one was opened meanwhile.
        if self.files.thread.as_ref() != Some(&thread) || self.files.shown_path() != Some(path) {
            return;
        }
        let path_of = |f: &Result<ConflictFile, String>| f.as_ref().ok().map(|f| f.path.clone());
        let was = self.conflicts.solving.as_ref();
        let same = was.is_some_and(|s| s.thread == thread && path_of(&s.file) == path_of(&file));
        self.conflicts.solving = Some(Solving {
            thread,
            file,
            rows: Vec::new(),
        });
        let first = self.solve_rows();
        if !same {
            self.conflicts.list.scroll_to(ListOffset {
                item_ix: first.saturating_sub(ABOVE),
                offset_in_item: px(0.),
            });
        }
        cx.notify();
    }

    /// Make the rows again, where the view stays; gives back the row of the first place.
    fn solve_rows(&mut self) -> usize {
        let c = &mut self.conflicts;
        let Some(s) = &mut c.solving else { return 0 };
        let (rows, first) = match &s.file {
            Ok(f) => {
                let own = c.own.as_ref().filter(|o| o.path == f.path);
                rows_of(f, own.map(|o| (o.ours.as_str(), o.theirs.as_str())))
            }
            Err(_) => (Vec::new(), 0),
        };
        let top = c.list.logical_scroll_top();
        c.list.reset(rows.len());
        c.list.scroll_to(top);
        s.rows = rows;
        first
    }

    fn keep(&mut self, place: u32, keep: Keep, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self
            .conflicts
            .solving
            .as_ref()
            .filter(|_| !self.conflicts.busy)
        else {
            return;
        };
        let Ok(file) = &s.file else { return };
        let (thread, path) = (s.thread.clone(), file.path.clone());
        let req = Request::ResolveConflict {
            thread_id: thread.clone(),
            path: path.clone(),
            version: file.version.clone(),
            place,
            keep,
        };
        self.conflicts.busy = true;
        cx.notify();
        self.request_in(req, window, cx, move |app, reply, window, cx| {
            app.conflicts.busy = false;
            match reply {
                Some(Ok(Response::Conflicted(file))) => {
                    app.put_conflict(thread, path, Ok(file), cx);
                }
                Some(Err(e)) => {
                    window.push_notification(Notification::error(e), cx);
                    // It is another file by now: show that.
                    app.solve_sync(window, cx);
                }
                other => app.on_reply(other, cx),
            }
            cx.notify();
        });
    }

    /// Open the box for the user's own text, with both sides in it.
    fn type_own(&mut self, place: u32, window: &mut Window, cx: &mut Context<Self>) {
        let file = self.conflicts.solving.as_ref().map(|s| &s.file);
        let Some(Ok(file)) = file else { return };
        let Some((ours, theirs)) = place_at(file, place) else {
            return;
        };
        let (path, ours, theirs) = (file.path.clone(), ours.clone(), theirs.clone());
        let both = format!("{ours}{theirs}").replace("\r\n", "\n");
        let both = both.strip_suffix('\n').unwrap_or(&both).to_owned();
        let text = own_box(both.into(), window, cx);
        text.update(cx, |t, cx| t.focus(window, cx));
        self.conflicts.own = Some(Own {
            path,
            ours,
            theirs,
            text,
        });
        self.solve_rows();
        let rows = self.conflicts.solving.as_ref().map(|s| &s.rows);
        // The place goes to the top, so the box below it is in sight.
        let band = |r: &Row| *r == Row::Band(place, Half::Ours);
        if let Some(item_ix) = rows.and_then(|r| r.iter().position(band)) {
            self.conflicts.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
        }
        cx.notify();
    }

    /// The box for the user's own text is drawn in `window` from now on.
    pub(crate) fn own_house(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(own) = &mut self.conflicts.own {
            let typed = own.text.read(cx).value();
            own.text = own_box(typed, window, cx);
        }
    }

    /// The shown file while it has places left.
    pub(crate) fn render_solving(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let path = self
            .files
            .shown_path()
            .filter(|p| self.places_left(p) > 0)?;
        let pal = palette(cx);
        let note = |text: String| {
            div()
                .p_4()
                .text_size(px(text::MD))
                .text_color(pal.muted_fg)
                .child(text)
                .into_any_element()
        };
        let its = |s: &&Solving| {
            self.files.thread.as_ref() == Some(&s.thread)
                && s.file.as_ref().map_or(true, |f| f.path == path)
        };
        let Some(s) = self.conflicts.solving.as_ref().filter(its) else {
            return Some(note("Loading…".into()));
        };
        if let Err(e) = &s.file {
            return Some(note(e.clone()));
        }
        let rows = list(
            self.conflicts.list.clone(),
            cx.processor(|app: &mut Self, ix: usize, _, cx| {
                div().child(app.render_solve_row(ix, cx)).into_any_element()
            }),
        );
        Some(
            div()
                .debug_selector(|| "solving".into())
                .size_full()
                .child(rows.size_full())
                .into_any_element(),
        )
    }

    fn render_solve_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let row = self.conflicts.solving.as_ref().and_then(|s| s.rows.get(ix));
        let thread = self.files.thread.as_ref();
        let t = thread.and_then(|id| self.threads.iter().find(|t| t.id == *id));
        let (Some(row), Some(t)) = (row, t) else {
            return div().into_any_element();
        };
        let off = self.solving_off(t).is_some();
        let m = self.merge_in(t);
        let theirs = m.map_or(String::new(), their_name);
        let button =
            |key: &'static str, label: String, place: u32, keep: Keep| {
                Button::new((key, place as usize))
                    .outline()
                    .xsmall()
                    .label(label)
                    .disabled(off)
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.keep(place, keep.clone(), window, cx)
                    }))
            };
        match row {
            Row::Line { n, text, half } => div()
                .flex()
                .line_height(px(20.))
                .overflow_hidden()
                .font_family(theme::mono())
                .text_size(px(text::SM))
                .when_some(*half, |d, h| d.bg(band(h, &pal).opacity(0.13)))
                .child(
                    div()
                        .flex_none()
                        .w(px(56.))
                        .pr(px(14.))
                        .text_right()
                        .text_color(pal.muted_fg)
                        .child(n.to_string()),
                )
                .child(line_text(text, self.settings.wrap_code))
                .into_any_element(),
            Row::Band(place, half) => {
                let place = *place;
                let name = match half {
                    Half::Ours => "This branch".to_owned(),
                    Half::Theirs => theirs,
                };
                let shown = self.files.shown_path();
                let file = m.and_then(|m| m.files.iter().find(|f| Some(&f.path) == shown.as_ref()));
                let subject = file.and_then(|f| f.last.as_ref());
                let subject = subject.filter(|_| *half == Half::Theirs);
                let bar = div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(30.))
                    .pl(px(56.))
                    .pr(px(10.))
                    .text_size(px(text::SM))
                    .bg(band(*half, &pal).opacity(0.25))
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(260.))
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(pal.muted_fg)
                            .children(subject.map(|(s, _)| s.clone())),
                    );
                match half {
                    Half::Ours => bar
                        .child(
                            Button::new(("own-text", place as usize))
                                .ghost()
                                .xsmall()
                                .icon(icon("pencil"))
                                .tooltip("Type your own")
                                .disabled(off)
                                .on_click(cx.listener(move |app, _, window, cx| {
                                    app.type_own(place, window, cx)
                                })),
                        )
                        .child(button("keep-ours", "Keep this".into(), place, Keep::Ours)),
                    Half::Theirs => bar
                        .child(button("keep-both", "Keep both".into(), place, Keep::Both))
                        .child(button(
                            "keep-theirs",
                            "Keep this".into(),
                            place,
                            Keep::Theirs,
                        )),
                }
                .into_any_element()
            }
            Row::Own(place) => {
                let place = *place;
                let Some(own) = &self.conflicts.own else {
                    return div().into_any_element();
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .pl(px(56.))
                    .pr(px(10.))
                    .py(px(8.))
                    .bg(pal.accent.opacity(0.4))
                    .child(
                        div()
                            .font_family(theme::mono())
                            .text_size(px(text::SM))
                            .child(Textarea::new(&own.text)),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                Button::new("own-use")
                                    .primary()
                                    .xsmall()
                                    .label("Use this")
                                    .disabled(off)
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        let own = app.conflicts.own.as_ref();
                                        let text = own.map(|o| o.text.read(cx).value().to_string());
                                        if let Some(text) = text {
                                            app.keep(place, Keep::Text(text), window, cx);
                                        }
                                    })),
                            )
                            .child(
                                Button::new("own-cancel")
                                    .ghost()
                                    .xsmall()
                                    .label("Cancel")
                                    .on_click(cx.listener(|app, _, _, cx| {
                                        app.conflicts.own = None;
                                        app.solve_rows();
                                        cx.notify();
                                    })),
                            ),
                    )
                    .into_any_element()
            }
            Row::Whole(ours, theirs_side) => {
                let says = |s: &Side| match s {
                    Side::Deleted => "deleted".to_owned(),
                    Side::File(n) => size_label(*n),
                };
                let one = |name: String, side: &Side, half: Half, button: Button| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .h(px(40.))
                        .px(px(14.))
                        .text_size(px(text::MD))
                        .bg(band(half, &pal).opacity(0.13))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                        .child(div().flex_1().text_color(pal.muted_fg).child(says(side)))
                        .child(button)
                };
                let its = match m.map(|m| m.what) {
                    Some(MergeOf::Base | MergeOf::Parent) => format!("Keep {theirs}'s"),
                    Some(MergeOf::Remote) => "Keep the remote's".to_owned(),
                    _ => "Keep the stash's".to_owned(),
                };
                let mine = button("keep-ours", "Keep this branch's".into(), 0, Keep::Ours);
                div()
                    .flex()
                    .flex_col()
                    .child(one("This branch".into(), ours, Half::Ours, mine))
                    .child(one(
                        theirs,
                        theirs_side,
                        Half::Theirs,
                        button("keep-theirs", its, 0, Keep::Theirs),
                    ))
                    .into_any_element()
            }
        }
    }

    /// The dot on a thread's row, when nothing else says more about it.
    pub(crate) fn merge_mark(
        &self,
        id: &ThreadId,
        status: ThreadStatus,
        pal: &Palette,
    ) -> Option<AnyElement> {
        (status == ThreadStatus::Idle && self.merge_waits(id)).then(|| {
            div()
                .size(px(7.))
                .rounded_full()
                .bg(pal.warning_fg)
                .into_any_element()
        })
    }

    /// The dot on the tab of a file with places left.
    pub(crate) fn conflict_dot(&self, path: &str, pal: &Palette) -> Option<AnyElement> {
        (self.places_left(path) > 0).then(|| {
            div()
                .flex_none()
                .self_center()
                .size(px(7.))
                .rounded_full()
                .bg(pal.warning_fg)
                .into_any_element()
        })
    }
}

#[cfg(test)]
mod tests {
    // Not all of it: gpui-kit's glob import has its own `test` attribute.
    use super::{Half, Row, Way, rows_of, title};
    use crate::{BunshnApp, drawn, net::Cmd};
    use bunshn_protocol::{
        ConflictFile, ConflictPart, DirtyFile, DirtyStatus, InTheWay, Keep, MergeFile, MergeOf,
        OpenMerge, PermissionMode, ProjectId, Request, Response, SyncOutcome, ThreadId,
        ThreadStatus,
    };
    use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};

    fn id() -> ThreadId {
        ThreadId("t1".into())
    }

    fn merge(started: bool, left: u32) -> OpenMerge {
        OpenMerge {
            project_id: ProjectId("p".into()),
            thread_id: id(),
            worktree: None,
            what: MergeOf::Base,
            from: "main".into(),
            into: "mine".into(),
            commits: 5,
            started,
            files: vec![MergeFile {
                path: "a.rs".into(),
                places: 2,
                left,
                last: Some(("Back off".into(), 0)),
            }],
            committed: false,
            stuck: false,
            step: None,
        }
    }

    fn file(version: &str, places: &[(&str, &str)]) -> ConflictFile {
        let mut parts = vec![ConflictPart::Text("top\n".into())];
        for (ours, theirs) in places {
            parts.push(ConflictPart::Place {
                ours: ours.to_string(),
                theirs: theirs.to_string(),
            });
            parts.push(ConflictPart::Text("between\n".into()));
        }
        ConflictFile {
            path: "a.rs".into(),
            version: version.into(),
            parts,
        }
    }

    #[core::prelude::v1::test]
    fn a_file_becomes_rows_with_a_band_over_each_side() {
        let f = file("1", &[("a\nb\n", "c\n"), ("", "d\n")]);
        let (rows, first) = rows_of(&f, Some(("", "d\n")));
        let shape: Vec<String> = (rows.iter())
            .map(|r| match r {
                Row::Line { n, text, .. } => format!("{n} {text}"),
                Row::Band(p, Half::Ours) => format!("ours {p}"),
                Row::Band(p, Half::Theirs) => format!("theirs {p}"),
                Row::Own(p) => format!("own {p}"),
                Row::Whole(..) => "whole".to_owned(),
            })
            .collect();
        let want = [
            "1 top",
            "ours 0",
            "2 a",
            "3 b",
            "theirs 0",
            "2 c",
            "4 between",
            "ours 1",
            "theirs 1",
            "5 d",
            "own 1",
            "6 between",
        ];
        assert_eq!((shape, first), (want.map(str::to_owned).to_vec(), 1));
    }

    #[core::prelude::v1::test]
    fn the_title_says_how_it_stands() {
        let mut m = merge(false, 2);
        assert_eq!(title(&m), "main and this branch changed the same lines");
        m.started = true;
        assert_eq!(title(&m), "Bringing in main");
        m.what = MergeOf::Stash;
        assert_eq!(title(&m), "Bringing back the stash");
        m.stuck = true;
        assert_eq!(title(&m), "Bringing back the stash was cut off");
    }

    struct Rig {
        app: Entity<BunshnApp>,
        sent: async_channel::Receiver<Cmd>,
    }

    impl Rig {
        fn new(cx: &mut TestAppContext) -> (Self, &mut VisualTestContext) {
            let (app, cx) = drawn::app(cx);
            let (net, sent) = async_channel::unbounded::<Cmd>();
            app.update_in(cx, |app, _, cx| {
                let env = app.envs[0].cfg.id.clone();
                app.envs[0].cmds = net;
                app.envs[0].status = crate::net::Status::Connected;
                app.put_project(env, drawn::project("p", "t1"));
                app.threads = vec![drawn::working(1)];
                app.threads[0].status = ThreadStatus::Idle;
                app.selected = Some(id());
                app.files.thread = Some(id());
                cx.notify();
            });
            (Self { app, sent }, cx)
        }

        fn hear(&self, m: Option<OpenMerge>, cx: &mut VisualTestContext) {
            self.app.update_in(cx, |app, window, cx| {
                let merges = m.into_iter().collect();
                app.merges_changed(&ProjectId("p".into()), merges, window, cx);
            });
            cx.run_until_parked();
        }

        /// The next request about a merge.
        fn asked(&self) -> Option<Cmd> {
            std::iter::from_fn(|| self.sent.try_recv().ok()).find(|c| {
                matches!(
                    c.req,
                    Request::StartMerge { .. }
                        | Request::PrepareMergeFix { .. }
                        | Request::GetConflict { .. }
                        | Request::ResolveConflict { .. }
                        | Request::FinishMerge { .. }
                        | Request::AbortMerge { .. }
                )
            })
        }

        fn answer(&self, cmd: Cmd, with: Response, cx: &mut VisualTestContext) {
            cmd.reply.try_send(Ok(with)).unwrap();
            cx.run_until_parked();
        }
    }

    #[gpui_kit::test]
    fn asking_the_agent_starts_the_merge_and_fills_the_box(cx: &mut TestAppContext) {
        let (rig, cx) = Rig::new(cx);
        assert!(cx.debug_bounds("merge-card").is_none());
        rig.hear(Some(merge(false, 2)), cx);
        assert!(cx.debug_bounds("merge-card").is_some());
        let go = |way: Way, away: bool, cx: &mut VisualTestContext| {
            rig.app.update_in(cx, |app, window, cx| {
                app.go_solve(way, None, away, window, cx)
            });
        };
        go(Way::Ask, false, cx);
        let ask = rig.asked().unwrap();
        let start = |stash| Request::StartMerge {
            thread_id: id(),
            stash,
        };
        assert_eq!(ask.req, start(false));
        let file = DirtyFile {
            path: "b.rs".into(),
            status: DirtyStatus::Modified,
            staged: false,
        };
        let way = vec![InTheWay { file, thread: None }];
        rig.answer(ask, Response::Sync(SyncOutcome::Blocked(way)), cx);
        rig.app.read_with(cx, |app, _| {
            assert!(app.conflicts.blocked.is_some() && !app.conflicts.busy)
        });
        go(Way::Ask, true, cx);
        let ask = rig.asked().unwrap();
        assert_eq!(ask.req, start(true));
        rig.hear(Some(merge(true, 2)), cx);
        rig.answer(ask, Response::Sync(SyncOutcome::Done), cx);
        let ask = rig.asked().unwrap();
        assert_eq!(ask.req, Request::PrepareMergeFix { thread_id: id() });
        let (text, files) = ("Solve these".to_owned(), Vec::new());
        rig.answer(ask, Response::CheckFix { text, files }, cx);
        // It waits in the box: nothing is sent.
        rig.app.read_with(cx, |app, cx| {
            let to = crate::MessageTo::Thread(id());
            assert_eq!(app.typed(&to, cx).text, "Solve these");
            assert!(app.conflicts.blocked.is_none());
        });
        let sent = std::iter::from_fn(|| rig.sent.try_recv().ok());
        assert_eq!(
            sent.filter(|c| matches!(c.req, Request::SendPrompt { .. }))
                .count(),
            0
        );
        rig.hear(None, cx);
        assert!(cx.debug_bounds("merge-card").is_none());
    }

    #[gpui_kit::test]
    fn places_are_solved_one_by_one_in_the_files_tab(cx: &mut TestAppContext) {
        let (rig, cx) = Rig::new(cx);
        rig.hear(Some(merge(true, 2)), cx);
        rig.app.update_in(cx, |app, window, cx| {
            app.go_solve(Way::Solve, None, false, window, cx);
        });
        let ask = rig.asked().unwrap();
        assert!(matches!(&ask.req, Request::GetConflict { path, .. } if path == "a.rs"));
        let two = file("v1", &[("a\n", "b\n"), ("c\n", "d\n")]);
        rig.answer(ask, Response::Conflicted(two), cx);
        // The user's own text for the second one stays while the first is solved.
        rig.app.update_in(cx, |app, window, cx| {
            app.type_own(1, window, cx);
            let own = app.conflicts.own.as_ref().unwrap().text.clone();
            assert_eq!(own.read(cx).value(), "c\nd");
            own.update(cx, |t, cx| t.set_value("mine", window, cx));
            app.keep(0, Keep::Both, window, cx);
        });
        let ask = rig.asked().unwrap();
        let solve = |version: &str, place, keep| Request::ResolveConflict {
            thread_id: id(),
            path: "a.rs".into(),
            version: version.into(),
            place,
            keep,
        };
        assert_eq!(ask.req, solve("v1", 0, Keep::Both));
        rig.answer(ask, Response::Conflicted(file("v2", &[("c\n", "d\n")])), cx);
        rig.app.update_in(cx, |app, window, cx| {
            let rows = &app.conflicts.solving.as_ref().unwrap().rows;
            assert!(rows.contains(&Row::Own(0)));
            let own = app.conflicts.own.as_ref().unwrap().text.clone();
            assert_eq!(own.read(cx).value(), "mine");
            app.keep(0, Keep::Text("mine".into()), window, cx);
        });
        let ask = rig.asked().unwrap();
        assert_eq!(ask.req, solve("v2", 0, Keep::Text("mine".into())));
        rig.answer(ask, Response::Conflicted(file("v3", &[])), cx);
        rig.hear(Some(merge(true, 0)), cx);
        rig.app.update_in(cx, |app, window, cx| {
            assert!(app.conflicts.solving.is_none() && app.conflicts.own.is_none());
            assert!(app.render_solving(cx).is_none(), "the file as it is now");
            app.end_merge(Request::FinishMerge { thread_id: id() }, window, cx);
        });
        let ask = rig.asked().unwrap();
        assert_eq!(ask.req, Request::FinishMerge { thread_id: id() });
        rig.answer(ask, Response::Sync(SyncOutcome::Done), cx);
    }

    #[gpui_kit::test]
    fn each_state_of_the_card_has_its_buttons(cx: &mut TestAppContext) {
        let (rig, cx) = Rig::new(cx);
        let mut shown = |m: OpenMerge, mode: PermissionMode| {
            rig.app
                .update(cx, |app, _| app.threads[0].permission_mode = mode);
            rig.hear(Some(m), cx);
            assert!(cx.debug_bounds("merge-card").is_some());
            rig.app.update(cx, |app, cx| {
                let t = app.threads[0].clone();
                let waits = app.merge_mark(&t.id, t.status, &crate::theme::palette(cx));
                assert!(waits.is_some(), "the thread needs the user");
                app.solve_buttons(&t, None, cx).len()
            })
        };
        assert_eq!(shown(merge(false, 2), PermissionMode::Default), 2);
        assert_eq!(
            shown(merge(false, 2), PermissionMode::Plan),
            1,
            "it cannot edit"
        );
        assert_eq!(shown(merge(true, 2), PermissionMode::Default), 1);
        assert_eq!(shown(merge(true, 0), PermissionMode::Default), 1);
        let (mut stuck, mut committed) = (merge(true, 2), merge(true, 0));
        (stuck.stuck, committed.committed) = (true, true);
        shown(stuck, PermissionMode::Default);
        shown(committed, PermissionMode::Default);
    }

    #[gpui_kit::test]
    fn nothing_redraws_while_the_card_and_the_file_are_open(cx: &mut TestAppContext) {
        let (rig, cx) = Rig::new(cx);
        rig.hear(Some(merge(true, 2)), cx);
        rig.app.update_in(cx, |app, window, cx| {
            app.go_solve(Way::Solve, None, false, window, cx);
        });
        let ask = rig.asked().unwrap();
        rig.answer(ask, Response::Conflicted(file("v1", &[("a\n", "b\n")])), cx);
        let drawn = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = drawn.clone();
        let seen = cx.update(|_, cx| {
            cx.new(|cx| {
                cx.observe(&rig.app, move |_, _, _| count.set(count.get() + 1))
                    .detach();
            })
        });
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(5));
        cx.run_until_parked();
        assert_eq!(drawn.get(), 0);
        assert!(rig.asked().is_none(), "nothing is asked for either");
        let frames = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.simulate_next_frame(cx)
        });
        assert_eq!(frames, 0, "something asks for frame after frame");
        drop(seen);
    }

    #[gpui_kit::test]
    fn a_late_answer_takes_no_keyboard(cx: &mut TestAppContext) {
        let mut b = crate::toolwin::tests::Bunshn::new(cx);
        for way in [Way::Solve, Way::Ask] {
            let press = way.clone();
            let front = b.late(
                |app, window, cx| {
                    app.conflicts.open.clear();
                    app.go_solve(press, None, false, window, cx);
                    let mut m = merge(true, 2);
                    m.files[0].path = "b.rs".into();
                    app.merges_changed(&ProjectId("p".into()), vec![m], window, cx);
                },
                |req| {
                    Some(match req {
                        Request::StartMerge { .. } => Response::Sync(SyncOutcome::Done),
                        Request::PrepareMergeFix { .. } => Response::CheckFix {
                            text: "Solve these".into(),
                            files: Vec::new(),
                        },
                        _ => return None,
                    })
                },
            );
            let main = b.main;
            assert_eq!(front == Some(main), way == Way::Ask, "{way:?}");
            b.act(|app, _, cx| match way {
                Way::Solve => assert_eq!(app.shown_file().unwrap().1, "b.rs"),
                Way::Ask => assert_eq!(app.input.read(cx).value(), "Solve these"),
            });
        }
    }
}
