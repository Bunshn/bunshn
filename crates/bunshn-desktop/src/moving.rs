//! The dialog that moves a thread to a worktree of its own, or back to the local checkout. It
//! shows what the server found (`Request::PreviewMove`), and asks each time.

use bunshn_client::pulls::commits;
use bunshn_protocol::{
    MoveFile, MovePreview, MoveTo, PrState, Request, Response, SyncOutcome, Thread, ThreadId,
    ThreadStatus, Workspace,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    input::{Input, InputState},
    radio::Radio,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    BunshnApp,
    branchmenu::mark,
    git::{ask, notify_err, status_letter},
    theme::{self, Palette, palette, text},
};

/// The two places, as the picker under the message box has them.
pub(crate) const OWN: &str = "Own worktree";
const FILES: usize = 300;

fn files(n: usize) -> String {
    format!("{n} changed file{}", if n == 1 { "" } else { "s" })
}

/// "a, b and 3 more".
fn some(names: &[String], shown: usize) -> String {
    let first = names.iter().take(shown).cloned().collect::<Vec<_>>();
    let last = match names.len().saturating_sub(shown) {
        0 if first.len() > 1 => {
            let (last, before) = first.split_last().expect("more than one");
            return format!("{} and {last}", before.join(", "));
        }
        0 => return first.concat(),
        n => format!(" and {n} more"),
    };
    first.join(", ") + &last
}

/// The same as parts of a [`sentence`]: the names are code, the words are not.
fn coded(names: &[String], shown: usize) -> Vec<(bool, String)> {
    let all = some(names, shown);
    match all.rsplit_once(" and ") {
        Some((first, last)) => {
            let more = names.len() > shown;
            let last = match more {
                true => vec![(false, format!("and {last}"))],
                false => vec![(false, "and".to_owned()), (true, last.to_owned())],
            };
            [vec![(true, first.to_owned())], last].concat()
        }
        None => vec![(true, all)],
    }
}

impl BunshnApp {
    /// The open thread can go to a worktree now, or back from one.
    pub(crate) fn can_move(&self) -> bool {
        let Some(t) = self.selected_thread().filter(|_| self.draft.is_none()) else {
            return false;
        };
        let has_folder = self
            .project(&t.project_id)
            .is_some_and(|p| p.folder().is_some());
        has_folder
            && t.status == ThreadStatus::Idle
            && self.git.contains_key(&t.id)
            && match t.workspace {
                // Before its first message the picker does it without a question.
                Workspace::Main => !self.can_new_worktree(),
                Workspace::Worktree { .. } => true,
                Workspace::Folder { .. } => false,
            }
    }

    pub(crate) fn open_move(
        &mut self,
        thread_id: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let req = Request::PreviewMove {
            thread_id: thread_id.clone(),
        };
        self.request_in(req, window, cx, move |app, reply, window, cx| match reply {
            Some(Ok(Response::MovePreview(found))) => {
                let Some(t) = app.threads.iter().find(|t| t.id == thread_id).cloned() else {
                    return;
                };
                let back = matches!(t.workspace, Workspace::Worktree { .. });
                let this = cx.entity().downgrade();
                let view = cx.new(|cx| MoveView::new(this, t, found, window, cx));
                let title = match back {
                    true => "Move back to the local checkout",
                    false => "Move to its own worktree",
                };
                app.open_beside(window, cx, move |window, cx| {
                    window.open_dialog(cx, move |d, _, _| {
                        let enter = view.clone();
                        d.title(title)
                            .w(px(725.))
                            .on_ok(move |_, window, cx| {
                                enter.update(cx, |v, cx| v.submit(window, cx));
                                false
                            })
                            .child(view.clone())
                    })
                });
            }
            Some(Err(e)) => notify_err(window, cx, e),
            _ => {}
        });
    }

    /// The user picks the move: the question gets the keyboard, unless they write by then.
    pub(crate) fn press_move(
        &mut self,
        thread_id: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.blur(cx);
        self.open_move(thread_id, window, cx);
    }

    /// Commit the files of the local checkout that are in the way, then ask about the move again.
    fn commit_and_move(
        &mut self,
        local: ThreadId,
        moves: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.blur(cx);
        let req = Request::GetGitStatus {
            thread_id: local.clone(),
        };
        self.request_in(req, window, cx, move |app, reply, window, cx| match reply {
            Some(Ok(Response::GitStatus(st))) => {
                app.git.insert(local.clone(), st);
                app.commit_then_move(local, moves, window, cx);
            }
            Some(Err(e)) => notify_err(window, cx, e),
            _ => {}
        });
    }
}

pub(crate) struct MoveView {
    app: WeakEntity<BunshnApp>,
    thread: Thread,
    found: MovePreview,
    branch: Entity<InputState>,
    /// Whether each of `found.files` goes along to a worktree.
    picks: Vec<bool>,
    /// Back: merge the branch in, instead of switching to it.
    merge: bool,
    /// Back: what is in the way is stashed first.
    stash: bool,
    /// Back: each file that goes with the worktree is listed.
    all_ignored: bool,
    busy: bool,
    error: Option<String>,
}

impl MoveView {
    fn new(
        app: WeakEntity<BunshnApp>,
        thread: Thread,
        found: MovePreview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = found.branch.clone();
        let branch = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Branch name");
            s.set_value(name, window, cx);
            s
        });
        Self {
            app,
            thread,
            picks: found.files.iter().map(|f| f.mine).collect(),
            found,
            branch,
            merge: false,
            stash: false,
            all_ignored: false,
            busy: false,
            error: None,
        }
    }

    fn back(&self) -> bool {
        matches!(self.thread.workspace, Workspace::Worktree { .. })
    }

    fn request(&self, cx: &App) -> Request {
        let to = match (self.back(), self.merge) {
            (true, true) => MoveTo::Merge,
            (true, false) => MoveTo::Switch,
            (false, _) => MoveTo::Worktree {
                branch: self.branch.read(cx).value().trim().to_owned(),
                files: (self.found.files.iter().zip(&self.picks))
                    .filter(|(_, on)| **on)
                    .map(|(f, _)| f.file.path.clone())
                    .collect(),
            },
        };
        Request::MoveThread {
            thread_id: self.thread.id.clone(),
            to,
            stash: self.stash,
        }
    }

    /// Files of the local checkout are in the way, and nobody said yet what becomes of them.
    fn blocked(&self) -> bool {
        !self.stash && !self.found.in_the_way.is_empty()
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.blocked() {
            return;
        }
        self.busy = true;
        self.error = None;
        cx.notify();
        let app = self.app.clone();
        let (id, req) = (self.thread.id.clone(), self.request(cx));
        ask(
            &app.clone(),
            req,
            window,
            cx,
            move |v, reply, window, cx| {
                v.busy = false;
                cx.notify();
                match reply {
                    Some(Ok(Response::Sync(SyncOutcome::Done))) => {
                        window.close_dialog(cx);
                        app.update(cx, |a, cx| a.checkout_moved(&id, window, cx))
                            .ok();
                    }
                    // Changed since the question was asked.
                    Some(Ok(Response::Sync(SyncOutcome::Blocked(files)))) => {
                        v.found.in_the_way = files;
                    }
                    // The card in the chat goes on from there.
                    Some(Ok(Response::Sync(SyncOutcome::Conflicts(_)))) => window.close_dialog(cx),
                    Some(Ok(_)) => {}
                    Some(Err(e)) => v.error = Some(e),
                    None => v.error = Some("the connection was lost".into()),
                }
            },
        );
    }

    fn quoted(&self, id: &ThreadId, cx: &App) -> String {
        let app = self.app.upgrade();
        app.map_or_else(String::new, |a| a.read(cx).quoted(id))
    }

    fn all_quoted(&self, ids: &[ThreadId], cx: &App) -> String {
        some(
            &ids.iter().map(|id| self.quoted(id, cx)).collect::<Vec<_>>(),
            3,
        )
    }

    // ---- to a worktree ----

    fn render_there(&self, pal: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let small = px(text::SM);
        let label = |s: &'static str| div().text_size(small).text_color(pal.muted_fg).child(s);
        let from = self.found.local.as_deref().unwrap_or("a detached HEAD");
        let branch = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(label("Branch"))
            .child(
                Input::new(&self.branch)
                    .font_family(theme::mono())
                    .disabled(self.busy)
                    .suffix(
                        div()
                            .font_family(theme::sans())
                            .text_size(small)
                            .text_color(pal.muted_fg)
                            .child(format!("from {from}")),
                    ),
            );
        let mut all = vec![branch.into_any_element()];
        let n = self.picks.len();
        if n > 0 {
            let on = self.picks.iter().filter(|on| **on).count();
            let mut list = div()
                .id("move-files")
                .flex()
                .flex_col()
                .max_h(px(300.))
                .overflow_y_scroll()
                .rounded(px(8.))
                .border_1()
                .border_color(pal.border)
                .bg(pal.background);
            let mut first = true;
            for (mine, head) in [
                (true, "Changed by this thread"),
                (false, "Changed by others"),
            ] {
                let group = self.found.files.iter().enumerate();
                let mut group = group.filter(|(_, f)| f.mine == mine).take(FILES).peekable();
                if group.peek().is_none() {
                    continue;
                }
                let rows: Vec<_> = group
                    .map(|(i, f)| self.render_file(i, f, pal, cx))
                    .collect();
                list = list.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_none()
                        .px(px(16.))
                        .py(px(10.))
                        .when(!first, |d| d.border_t_1().border_color(pal.border))
                        .child(label(head).py(px(4.)))
                        .children(rows),
                );
                first = false;
            }
            let head = div()
                .flex()
                .justify_between()
                .child(label("Take along"))
                .child(
                    div()
                        .text_size(small)
                        .text_color(pal.muted_fg)
                        .child(format!("{on} of {n} file{}", if n == 1 { "" } else { "s" })),
                );
            let taken = div().flex().flex_col().gap(px(8.)).child(head).child(list);
            all.push(taken.into_any_element());
        }
        let mut lines = self.render_along(pal, cx);
        lines.extend(self.render_stops(", which run in the old folder", pal));
        if !self.found.copies.is_empty() {
            let mut parts = vec![(false, "Copies".to_owned())];
            parts.extend(coded(&self.found.copies, 3));
            parts.extend(match self.found.listed {
                true => vec![
                    (false, "as".to_owned()),
                    (true, ".worktreeinclude".to_owned()),
                ],
                false => vec![(false, "as set for the project".to_owned())],
            });
            lines.push(line("copy", pal.muted_fg, parts, pal));
        }
        if let (n @ 1.., Some(local)) = (self.found.commits, &self.found.local) {
            let them = if n == 1 { "is" } else { "are" };
            let parts = vec![
                (false, commits(n)),
                (false, "of".into()),
                (true, local.clone()),
                (
                    false,
                    format!("that {them} not pushed {them} on the new branch too"),
                ),
            ];
            lines.push(line("git-commit-horizontal", pal.muted_fg, parts, pal));
        }
        all.extend(lines);
        all
    }

    fn render_file(
        &self,
        i: usize,
        f: &MoveFile,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let on = self.picks[i];
        let letter = status_letter(f.file.status);
        let new = letter == "A";
        let who = match (f.mine, &f.others[..]) {
            (true, []) => None,
            (false, []) => Some("you".to_owned()),
            (_, others) => Some(self.all_quoted(others, cx)),
        };
        let counts = f
            .mine
            .then(|| format!("+{} \u{2212}{}", f.additions, f.deletions));
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(12.))
            .h(px(32.))
            .text_size(px(text::SM))
            .child(
                Checkbox::new(("move-file", i))
                    .checked(on)
                    .disabled(self.busy)
                    .on_click(cx.listener(move |v, on: &bool, _, cx| {
                        v.picks[i] = *on;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .w(px(12.))
                    .flex_none()
                    .font_family(theme::mono())
                    .text_color(if new { pal.success_fg } else { pal.warning_fg })
                    .child(letter),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::mono())
                    .when(!on, |d| d.text_color(pal.muted_fg))
                    .child(f.file.path.clone()),
            )
            .children([who, counts].into_iter().flatten().map(|s| {
                div()
                    .flex_none()
                    .max_w(px(220.))
                    .truncate()
                    .text_color(pal.muted_fg)
                    .child(s)
            }))
            .into_any_element()
    }

    // ---- back ----

    fn render_back(&self, pal: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let found = &self.found;
        let n = found.files.len();
        let on = found.local.clone();
        let mut switch = vec![match &on {
            Some(local) => format!("It is on {local} now."),
            None => "It is on no branch now.".to_owned(),
        }];
        match &found.there[..] {
            [] => {}
            [one] => switch[0] += &format!(" {} there moves too.", self.quoted(one, cx)),
            more => switch[0] += &format!(" {} there move too.", self.all_quoted(more, cx)),
        }
        let come = |end: &str| {
            let verb = if n == 1 { "comes" } else { "come" };
            (n > 0).then(|| format!("{} {verb} along{end}.", files(n)))
        };
        switch.extend(come(""));
        let title = vec![
            (false, "Switch the local checkout to".to_owned()),
            (true, found.branch.clone()),
        ];
        let mut all = vec![self.choice("move-switch", false, title, switch, true, pal, cx)];

        let into = on.clone().unwrap_or_else(|| "its commit".into());
        let mut merge = vec![match found.commits {
            0 => format!("{into} has all commits of the branch already."),
            1 => format!("1 commit comes into {into}, on this computer only."),
            n => format!("{} come into {into}, on this computer only.", commits(n)),
        }];
        merge.extend(come(", not committed"));
        let pr = self.thread.pr.as_ref().filter(|p| p.state == PrState::Open);
        merge.extend(pr.map(|p| match p.number {
            Some(n) => format!("Pull request #{n} stays open."),
            None => "The pull request stays open.".to_owned(),
        }));
        let title = vec![
            (false, "Stay on".to_owned()),
            (true, into),
            (false, "and merge the branch in".to_owned()),
        ];
        all.push(self.choice("move-merge", true, title, merge, on.is_some(), pal, cx));
        if !found.in_the_way.is_empty() {
            all.push(self.render_blocked(pal, cx));
        }
        let mut gone = vec![(false, "The worktree is removed".to_owned())];
        if !found.ignored.is_empty() {
            gone[0].1 += ", with";
            gone.extend(coded(&found.ignored, 3));
            gone.push((false, "that Git ignores".to_owned()));
        }
        gone.last_mut().expect("one at least").1 += ". The branch stays.";
        all.extend(self.render_along(pal, cx));
        all.push(line("folder-minus", pal.muted_fg, gone, pal));
        all.extend(self.render_ignored(pal, cx));
        all.extend(self.render_stops("", pal));
        all
    }

    /// All that goes with the worktree, where the line above it has room for some only.
    fn render_ignored(&self, pal: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let files = &self.found.ignored;
        if files.len() <= 3 {
            return None;
        }
        if !self.all_ignored {
            let show = Button::new("move-ignored")
                .small()
                .ghost()
                .label(format!("Show all {}", files.len()))
                .on_click(cx.listener(|v, _, _, cx| {
                    v.all_ignored = true;
                    cx.notify();
                }));
            let show = div().debug_selector(|| "move-ignored".into()).child(show);
            return Some(div().flex().child(show).into_any_element());
        }
        let list = files.clone();
        let rows = uniform_list("move-ignored-list", list.len(), move |range, _, _| {
            range
                .map(|n| {
                    div()
                        .h(px(20.))
                        .truncate()
                        .debug_selector(|| format!("move-ignored-{n}"))
                        .child(list[n].clone())
                })
                .collect::<Vec<_>>()
        });
        let height = px(20. * files.len().min(8) as f32);
        Some(
            div()
                .pl(px(26.))
                .font_family(theme::mono())
                .text_size(px(text::SM))
                .text_color(pal.muted_fg)
                .child(rows.h(height))
                .into_any_element(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn choice(
        &self,
        key: &'static str,
        merge: bool,
        title: Vec<(bool, String)>,
        says: Vec<String>,
        can: bool,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let on = self.merge == merge;
        let off = self.busy || !can;
        div()
            .id(key)
            .debug_selector(move || key.into())
            .flex()
            .gap(px(14.))
            .p(px(16.))
            .rounded(px(8.))
            .border_1()
            .border_color(if on { pal.primary } else { pal.border })
            .bg(if on { pal.accent } else { pal.background })
            .when(off, |d| d.opacity(0.6))
            .when(!off, |d| {
                d.cursor_pointer().on_click(cx.listener(move |v, _, _, cx| {
                    v.merge = merge;
                    cx.notify();
                }))
            })
            // In a box of its own: it would grow as high as the text.
            .child(
                div()
                    .flex_none()
                    .pt(px(2.))
                    .child(Radio::new((key, 1usize)).checked(on).disabled(off)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(sentence(title).font_weight(FontWeight::MEDIUM))
                    .children(says.into_iter().map(|s| {
                        div()
                            .text_size(px(text::SM))
                            .text_color(pal.muted_fg)
                            .child(s)
                    })),
            )
            .into_any_element()
    }

    /// The changed files of the local checkout, and what to do about them.
    fn render_blocked(&self, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let way = &self.found.in_the_way;
        let names: Vec<String> = way.iter().map(|f| f.file.path.clone()).collect();
        // Said only if it holds for all of them.
        let whose: Option<Vec<ThreadId>> = way.iter().map(|f| f.thread.clone()).collect();
        let mut whose = whose.unwrap_or_default();
        whose.sort_by(|a, b| a.0.cmp(&b.0));
        whose.dedup();
        let one = way.len() == 1;
        let (is, it) = if one {
            ("is", "comes")
        } else {
            ("are", "come")
        };
        let says = match (self.stash, self.merge) {
            (false, _) => {
                let by = match &whose[..] {
                    [] => String::new(),
                    ids => format!(", by {}", self.all_quoted(ids, cx)),
                };
                format!("{is} changed there{by}")
            }
            (true, true) => format!("{is} stashed, and {it} back after the merge"),
            (true, false) => match &self.found.local {
                Some(local) => format!("{is} stashed until the return to {local}"),
                None => format!("{is} stashed"),
            },
        };
        let local = self.found.there.first().cloned();
        let id = self.thread.id.clone();
        div()
            .debug_selector(|| "move-blocked".into())
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(16.))
            .py(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(if self.stash {
                pal.border
            } else {
                pal.warning_fg
            })
            .child(mark("triangle-alert", pal.warning_fg))
            .child(
                sentence([coded(&names, 3), vec![(false, says)]].concat())
                    .flex_1()
                    .min_w_0()
                    .text_size(px(text::SM)),
            )
            .when(self.stash, |d| {
                d.child(
                    Button::new("move-unstash")
                        .small()
                        .ghost()
                        .label("Undo")
                        .disabled(self.busy)
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.stash = false;
                            cx.notify();
                        })),
                )
            })
            .when(!self.stash, |d| {
                d.children(local.map(|local| {
                    Button::new("move-commit")
                        .small()
                        .outline()
                        .label("Commit…")
                        .on_click(cx.listener(move |v, _, window, cx| {
                            window.close_dialog(cx);
                            let (local, id) = (local.clone(), id.clone());
                            v.app
                                .update(cx, |a, cx| a.commit_and_move(local, id, window, cx))
                                .ok();
                        }))
                }))
                .child(
                    Button::new("move-stash")
                        .small()
                        .outline()
                        .label("Stash")
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.stash = true;
                            cx.notify();
                        })),
                )
            })
            .into_any_element()
    }

    // ---- both ----

    fn render_along(&self, pal: &Palette, cx: &App) -> Vec<AnyElement> {
        let along = &self.found.along;
        if along.is_empty() {
            return Vec::new();
        }
        let verb = if along.len() == 1 { "moves" } else { "move" };
        let says = format!("{} {verb} along", self.all_quoted(along, cx));
        vec![line("users", pal.muted_fg, vec![(false, says)], pal)]
    }

    fn render_stops(&self, end: &str, pal: &Palette) -> Option<AnyElement> {
        let (stops, terminal) = (&self.found.stops, self.found.terminal);
        let mut parts = vec![(false, "Stops".to_owned())];
        if !stops.is_empty() {
            parts.extend(coded(stops, 3));
        }
        match (stops.is_empty(), terminal) {
            (true, false) => return None,
            (true, true) => parts.push((false, "your terminal".into())),
            (false, true) => parts.push((false, "and your terminal".into())),
            (false, false) => {}
        }
        if !end.is_empty() {
            let end = match stops.len() + usize::from(terminal) {
                1 => end.replace("run in", "runs in"),
                _ => end.to_owned(),
            };
            match parts.last_mut() {
                Some((false, last)) => last.push_str(&end),
                _ => parts.push((false, end.trim_start_matches(", ").to_owned())),
            }
        }
        Some(line("square-terminal", pal.warning_fg, parts, pal))
    }
}

/// Words, some of them code: `true`.
fn sentence(parts: Vec<(bool, String)>) -> Div {
    let words = parts.into_iter().map(|(code, s)| {
        div()
            .min_w_0()
            .when(code, |d| d.font_family(theme::mono()))
            .child(s)
    });
    div().flex().flex_wrap().gap_x(px(6.)).children(words)
}

fn line(glyph: &str, colour: Hsla, parts: Vec<(bool, String)>, pal: &Palette) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .text_size(px(text::SM))
        .text_color(pal.muted_fg)
        .child(mark(glyph, colour))
        .child(sentence(parts).flex_1().min_w_0())
        .into_any_element()
}

impl Render for MoveView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = palette(cx);
        let rows = match self.back() {
            true => self.render_back(&pal, cx),
            false => self.render_there(&pal, cx),
        };
        div()
            .debug_selector(|| "move".into())
            .flex()
            .flex_col()
            .gap(px(14.))
            .text_size(px(text::MD))
            .children(rows)
            .children(self.error.clone().map(|e| {
                div()
                    .text_size(px(text::SM))
                    .text_color(pal.error_fg)
                    .child(e)
            }))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("move-cancel")
                            .outline()
                            .label("Cancel")
                            .disabled(self.busy)
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("move-go")
                            .primary()
                            .label("Move")
                            .loading(self.busy)
                            .disabled(self.busy || self.blocked())
                            .on_click(cx.listener(|v, _, window, cx| v.submit(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{
        DirtyFile, DirtyStatus, GitStatus, InTheWay, MoveFile, MovePreview, MoveTo, Request,
        Response, SyncOutcome, ThreadId, ThreadStatus, Workspace,
    };
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{AppContext as _, TestAppContext};

    use super::{BunshnApp, MoveView, OWN, coded, some};
    use crate::{drawn, git::LOCAL};

    fn dirty(path: &str) -> DirtyFile {
        DirtyFile {
            path: path.into(),
            status: DirtyStatus::Modified,
            staged: false,
        }
    }

    #[test]
    fn long_lists_are_cut() {
        let names = |n: usize| (1..=n).map(|i| format!("f{i}")).collect::<Vec<_>>();
        assert_eq!(some(&names(1), 3), "f1");
        assert_eq!(some(&names(3), 3), "f1, f2 and f3");
        assert_eq!(some(&names(5), 3), "f1, f2, f3 and 2 more");
        let part = |code, s: &str| (code, s.to_owned());
        assert_eq!(coded(&names(1), 3), [part(true, "f1")]);
        let two = [part(true, "f1"), part(false, "and"), part(true, "f2")];
        assert_eq!(coded(&names(2), 3), two);
        let cut = [part(true, "f1, f2, f3"), part(false, "and 2 more")];
        assert_eq!(coded(&names(5), 3), cut);
    }

    /// Only the thread's own files are ticked, and the way back waits for an answer about the
    /// files that are in the way.
    #[gpui_kit::test]
    fn the_dialog_asks_for_what_was_chosen(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(&Default::default(), cx);
        });
        let (net, _) = async_channel::unbounded();
        let mut made = None;
        // With a `Root`, which holds the dialogs.
        let (_, cx) = cx.add_window_view(|window, cx| {
            let dir = std::env::temp_dir().join("bunshn-no-such-folder");
            let app = cx.new(|cx| BunshnApp::new(net, dir, Default::default(), window, cx));
            made = Some(app.clone());
            gpui_kit::component::Root::new(app, window, cx)
        });
        let app = made.unwrap();
        app.update(cx, |app, _| app.settings.unread = Some("a test".into()));
        let (net, sent) = async_channel::unbounded::<crate::net::Cmd>();
        let id = ThreadId("t1".into());
        let next = || {
            std::iter::from_fn(|| sent.try_recv().ok()).find(|c| {
                matches!(
                    c.req,
                    Request::PreviewMove { .. } | Request::MoveThread { .. }
                )
            })
        };
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.envs[0].cmds = net;
            app.put_project(env, drawn::project("p", "t1"));
            app.threads = vec![drawn::working(1)].into();
            app.threads[0].status = ThreadStatus::Idle;
            app.selected = Some(id.clone());
            app.open_move(id.clone(), window, cx);
        });
        let file = |path: &str, mine| MoveFile {
            file: dirty(path),
            additions: 1,
            deletions: 0,
            mine,
            others: Vec::new(),
        };
        let mut found = MovePreview {
            branch: "bunshn/retry".into(),
            local: Some("main".into()),
            files: vec![file("a.txt", true), file("notes.txt", false)],
            ..Default::default()
        };
        let reply = Response::MovePreview(found.clone());
        next().unwrap().reply.try_send(Ok(reply)).unwrap();
        cx.run_until_parked();
        assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
        assert!(next().is_none(), "nothing moves without a press");

        // All that is deleted with a worktree can be looked at.
        app.update_in(cx, |app, window, cx| {
            window.close_all_dialogs(cx);
            app.threads[0].workspace = Workspace::Worktree {
                path: "w".into(),
                branch: "bunshn/retry".into(),
            };
            app.open_move(id.clone(), window, cx);
        });
        let ignored = MovePreview {
            ignored: (0..60).map(|n| format!("{n}.log")).collect(),
            ..found.clone()
        };
        let reply = Response::MovePreview(ignored);
        next().unwrap().reply.try_send(Ok(reply)).unwrap();
        cx.run_until_parked();
        assert!(cx.debug_bounds("move-ignored-0").is_none());
        let show = cx.debug_bounds("move-ignored").unwrap();
        cx.simulate_click(show.center(), Default::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("move-ignored-0").is_some());
        app.update_in(cx, |app, window, cx| {
            window.close_all_dialogs(cx);
            app.threads[0].workspace = Workspace::Main;
        });

        let mut view = |found: &MovePreview, back: bool| {
            let mut t = app.read_with(cx, |app, _| app.threads[0].clone());
            if back {
                t.workspace = Workspace::Worktree {
                    path: "w".into(),
                    branch: "bunshn/retry".into(),
                };
            }
            let (app, found) = (app.downgrade(), found.clone());
            cx.update(|window, cx| cx.new(|cx| MoveView::new(app, t, found, window, cx)))
        };
        let (there, back) = (view(&found, false), {
            found.in_the_way = vec![InTheWay {
                file: dirty("a.txt"),
                thread: None,
            }];
            view(&found, true)
        });
        let sends = |to, stash| Request::MoveThread {
            thread_id: id.clone(),
            to,
            stash,
        };
        there.update_in(cx, |v, window, cx| {
            v.submit(window, cx);
            v.submit(window, cx);
        });
        let to = MoveTo::Worktree {
            branch: "bunshn/retry".into(),
            files: vec!["a.txt".into()],
        };
        assert_eq!(next().unwrap().req, sends(to, false));
        assert!(next().is_none(), "one press, one move");

        back.update_in(cx, |v, window, cx| v.submit(window, cx));
        assert!(next().is_none(), "a file is in the way");
        back.update_in(cx, |v, window, cx| {
            v.stash = true;
            v.merge = true;
            v.submit(window, cx);
        });
        let asked = next().unwrap();
        assert_eq!(asked.req, sends(MoveTo::Merge, true));
        let done = Response::Sync(SyncOutcome::Done);
        asked.reply.try_send(Ok(done)).unwrap();
        cx.run_until_parked();
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    }

    /// The git status comes after the thread was opened, and nothing else tells the picker.
    #[gpui_kit::test]
    fn the_picker_offers_the_move_once_it_can_be_made(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(&Default::default(), cx);
        });
        let (net, _) = async_channel::unbounded();
        let (app, cx) = cx.add_window_view(|window, cx| {
            let dir = std::env::temp_dir().join("bunshn-no-such-folder");
            BunshnApp::new(net, dir, Default::default(), window, cx)
        });
        app.update_in(cx, |app, window, cx| {
            app.settings.unread = Some("a test".into());
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, drawn::project("p", "t1"));
            let mut t = drawn::working(1);
            t.status = ThreadStatus::Idle;
            t.workspace = Workspace::Worktree {
                path: "w".into(),
                branch: "mine".into(),
            };
            app.selected = Some(t.id.clone());
            app.threads = vec![t].into();
            app.sync_selects(window, cx);
        });
        let mut offers = |status: Option<GitStatus>| {
            app.update(cx, |app, cx| {
                if let Some(status) = status {
                    app.git.insert(ThreadId("t1".into()), status);
                }
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            app.read_with(cx, |app, _| app.ws_items.clone())
        };
        assert_eq!(offers(None), [OWN]);
        let status = GitStatus {
            branch: Some("mine".into()),
            upstream: None,
            ahead: 0,
            behind: 0,
            dirty_files: Vec::new(),
            is_worktree: true,
            remote_url: None,
            default_branch: None,
        };
        assert_eq!(offers(Some(status)), [LOCAL, OWN]);
    }

    #[gpui_kit::test]
    fn the_question_takes_no_keyboard_from_a_text_box(cx: &mut TestAppContext) {
        drawn::asks_beside(
            cx,
            false,
            |app, window, cx| app.press_move(ThreadId("t1".into()), window, cx),
            |req| {
                let found = Response::MovePreview(MovePreview::default());
                matches!(req, Request::PreviewMove { .. }).then_some(found)
            },
        );
    }

    #[gpui_kit::test]
    fn the_commit_takes_no_keyboard_from_a_text_box(cx: &mut TestAppContext) {
        let t1 = || ThreadId("t1".into());
        drawn::asks_beside(
            cx,
            false,
            |app, window, cx| app.commit_and_move(t1(), t1(), window, cx),
            |req| {
                let status = GitStatus {
                    branch: Some("main".into()),
                    upstream: None,
                    ahead: 0,
                    behind: 0,
                    dirty_files: vec![dirty("a.txt")],
                    is_worktree: false,
                    remote_url: None,
                    default_branch: None,
                };
                matches!(req, Request::GetGitStatus { .. }).then(|| Response::GitStatus(status))
            },
        );
    }
}
