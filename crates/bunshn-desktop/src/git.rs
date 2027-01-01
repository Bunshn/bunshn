//! Git and worktrees in the UI: status cache, the header git menu, the commit, pull request and
//! remove-worktree dialogs, and the composer's "new worktree" choice.

use bunshn_protocol::{
    CommitFile, DiffScope, DirtyFile, DirtyStatus, FileDiff, FileStatus, GitStatus, Hunk,
    MergeOutcome, PrState, Request, Response, Role, ThreadId, Workspace,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    menu::PopupMenuItem,
    notification::Notification,
    searchable_list::SearchableVec,
    switch::Switch,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::branchmenu::Act;
use crate::composer::Opt;
use crate::net::Reply;
use crate::sidebar::icon;
use crate::theme::{Palette, palette};
use crate::windows::{KeepWindow as _, UpdateAt as _};

pub use bunshn_client::choices::{LOCAL, NEW_WORKTREE};

/// The composer's workspace choice for the thread about to start.
#[derive(Default, Clone, PartialEq, Eq, Debug)]
pub struct WsDraft {
    pub new_worktree: bool,
    /// Base branch picked by hand; `None` is the repository's current branch.
    pub base: Option<String>,
}

/// Colour role of a pull request badge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Success,
    Primary,
    Muted,
}

impl Tone {
    pub fn color(self, pal: &Palette) -> Hsla {
        match self {
            Tone::Success => pal.success_fg,
            Tone::Primary => pal.primary,
            Tone::Muted => pal.muted_fg,
        }
    }
}

/// Icon and colour of a pull request in the given state.
pub fn pr_badge(state: PrState) -> (&'static str, Tone) {
    match state {
        PrState::Open => ("git-pull-request", Tone::Success),
        PrState::Merged => ("git-merge", Tone::Primary),
        PrState::Closed => ("git-pull-request-closed", Tone::Muted),
    }
}

/// `paths` for `Request::Commit` from the file checklist: `None` when nothing is checked,
/// `Some(None)` when everything is (commit all), else the checked paths.
pub fn commit_paths(files: &[(String, bool)]) -> Option<Option<Vec<String>>> {
    let picked: Vec<String> = files
        .iter()
        .filter(|(_, on)| *on)
        .map(|(p, _)| p.clone())
        .collect();
    if picked.is_empty() {
        None
    } else if picked.len() == files.len() {
        Some(None)
    } else {
        Some(Some(picked))
    }
}

/// A pull request body from the agent's last message: trimmed and capped.
pub fn default_body(last_assistant: Option<&str>) -> String {
    const MAX: usize = 4000;
    let text = last_assistant.unwrap_or_default().trim();
    if text.chars().count() <= MAX {
        return text.to_owned();
    }
    let cut: String = text.chars().take(MAX).collect();
    format!("{}…", cut.trim_end())
}

/// "2 ahead · 1 behind", or "up to date".
pub fn sync_label(ahead: u32, behind: u32) -> String {
    match (ahead, behind) {
        (0, 0) => "up to date".to_owned(),
        (a, 0) => format!("{a} ahead"),
        (0, b) => format!("{b} behind"),
        (a, b) => format!("{a} ahead · {b} behind"),
    }
}

pub(crate) fn status_letter(s: DirtyStatus) -> &'static str {
    match s {
        DirtyStatus::Added => "A",
        DirtyStatus::Modified => "M",
        DirtyStatus::Deleted => "D",
        DirtyStatus::Renamed => "R",
        // New to git: shown like an added file, as in the diff panel.
        DirtyStatus::Untracked => "A",
        DirtyStatus::Conflicted => "!",
    }
}

/// Git actions reachable from the header menu and the palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitCmd {
    Commit,
    Push,
    PullRequest,
    NewWorktree,
    RemoveWorktree,
    MergeIntoParent,
    /// To a worktree, or back.
    Move,
}

/// Send `req` from a dialog view; `done` runs on that view with the reply.
pub(crate) fn ask<V: 'static>(
    app: &WeakEntity<BunshnApp>,
    req: Request,
    window: &mut Window,
    cx: &mut Context<V>,
    done: impl FnOnce(&mut V, Option<Reply>, &mut Window, &mut Context<V>) + 'static,
) {
    let Some(rx) = app.read_with(cx, |a, _| a.dispatch(req)).ok().flatten() else {
        return;
    };
    wait_for_reply(rx, window, cx, done).detach();
}

pub(crate) fn wait_for_reply<V: 'static>(
    rx: async_channel::Receiver<Reply>,
    window: &mut Window,
    cx: &mut Context<V>,
    done: impl FnOnce(&mut V, Option<Reply>, &mut Window, &mut Context<V>) + 'static,
) -> Task<()> {
    cx.spawn_in(window, async move |this, cx| {
        let reply = rx.recv().await.ok();
        this.update_at(cx, |v, window, cx| done(v, reply, window, cx))
            .ok();
    })
}

pub(crate) fn notify_ok(window: &mut Window, cx: &mut App, text: impl Into<SharedString>) {
    window.push_notification(Notification::success(text), cx);
}

pub(crate) fn notify_err(window: &mut Window, cx: &mut App, text: impl Into<SharedString>) {
    window.push_notification(Notification::error(text), cx);
}

/// The most files a notification about conflicts names.
const MAX_NAMED: usize = 8;

pub(crate) fn conflict_text(files: &[String]) -> String {
    let mut text = files[..files.len().min(MAX_NAMED)].join("\n");
    if files.len() > MAX_NAMED {
        text += &format!("\nand {} more", files.len() - MAX_NAMED);
    }
    text
}

/// What the user reads after `MergeIntoParent`; after a merge, with the worktree's removal on
/// offer.
fn merge_note(outcome: MergeOutcome, app: WeakEntity<BunshnApp>, id: ThreadId) -> Notification {
    match outcome {
        MergeOutcome::NothingToMerge => Notification::info("Nothing to merge"),
        MergeOutcome::Conflicts(files) => Notification::error(conflict_text(&files))
            .title("Conflicts, nothing merged")
            .autohide(false),
        MergeOutcome::Merged { commit, files } => Notification::success(format!(
            "{} · {files} file{}",
            commit.get(..7).unwrap_or(&commit),
            if files == 1 { "" } else { "s" }
        ))
        .title("Merged into parent")
        .action(move |_, _, cx| {
            let (app, id) = (app.clone(), id.clone());
            Button::new("remove-merged-worktree")
                .label("Remove worktree…")
                .small()
                .on_click(cx.listener(move |note, _, window, cx| {
                    note.dismiss(window, cx);
                    app.update(cx, |a, cx| a.open_remove(id.clone(), window, cx))
                        .ok();
                }))
        }),
    }
}

impl BunshnApp {
    /// The thread git questions are about: the selected one, for a child draft its parent (its
    /// worktree starts there), else for a draft the main thread of its project, if it has one.
    pub(crate) fn git_ctx_thread(&self) -> Option<ThreadId> {
        if let Some(id) = &self.selected {
            return Some(id.clone());
        }
        let d = self.draft.as_ref()?;
        if let Some(bunshn_protocol::ChildOf::Spawn(parent)) = &d.child {
            return Some(parent.clone());
        }
        self.projects
            .iter()
            .find(|p| p.id == d.project_id)
            .and_then(|p| p.main_thread().cloned())
    }

    pub(crate) fn current_git(&self) -> Option<&GitStatus> {
        self.git.get(&self.git_ctx_thread()?)
    }

    /// The branch to show for the selected thread: live status first, else the thread's field.
    pub(crate) fn branch_of(&self, thread: &bunshn_protocol::Thread) -> Option<String> {
        self.git
            .get(&thread.id)
            .and_then(|g| g.branch.clone())
            .or_else(|| thread.branch.clone())
    }

    /// Fetch git status of the context thread (errors, e.g. not a repository, are ignored).
    pub(crate) fn fetch_git(&self, cx: &mut Context<Self>) {
        let Some(id) = self.git_ctx_thread() else {
            return;
        };
        self.request(
            Request::GetGitStatus {
                thread_id: id.clone(),
            },
            cx,
            move |app, reply, cx| {
                if let Some(Ok(Response::GitStatus(s))) = reply {
                    app.git.insert(id, s);
                    cx.notify();
                }
            },
        );
    }

    /// Fetch the branches for the base picker.
    pub(crate) fn fetch_branches(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.git_ctx_thread() else {
            return;
        };
        self.request_in(
            Request::ListBranches { thread_id: id },
            window,
            cx,
            |app, reply, window, cx| {
                match reply {
                    Some(Ok(Response::Branches(b))) => {
                        app.branches = b;
                        app.sync_selects(window, cx);
                    }
                    Some(Err(e)) => notify_err(window, cx, e),
                    _ => {}
                }
                cx.notify();
            },
        );
    }

    /// The composer can still move this thread to a new worktree: a draft, or an idle thread
    /// in the main checkout with no messages; both of a project.
    pub(crate) fn can_new_worktree(&self) -> bool {
        match self.cview() {
            Some(v) => {
                let main = self
                    .selected_thread()
                    .is_none_or(|t| t.workspace == Workspace::Main);
                main && self
                    .project(&v.project_id)
                    .is_some_and(|p| p.folder().is_some())
                    && !v.started
                    && v.status == bunshn_protocol::ThreadStatus::Idle
            }
            None => false,
        }
    }

    /// Where the open thread works, in words.
    pub(crate) fn ws_label(&self) -> &'static str {
        let own = match self.selected_thread().map(|t| &t.workspace) {
            _ if self.new_worktree() => return NEW_WORKTREE,
            Some(Workspace::Worktree { .. }) => return crate::moving::OWN,
            Some(w) => matches!(w, Workspace::Folder { .. }),
            // "No project" is not among those that `project` finds.
            None => self.cview().is_some_and(|v| {
                let p = self.project(&v.project_id);
                p.and_then(|p| p.folder()).is_none()
            }),
        };
        if own { crate::picker::NO_FOLDER } else { LOCAL }
    }

    /// The open thread gets a new worktree with its first message.
    pub(crate) fn new_worktree(&self) -> bool {
        self.ws.new_worktree && (self.draft.is_some() || self.can_new_worktree())
    }

    pub(crate) fn set_new_worktree(
        &mut self,
        on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if on && !self.can_new_worktree() {
            return;
        }
        self.ws = WsDraft {
            new_worktree: on,
            base: None,
        };
        if on {
            self.fetch_git(cx);
            self.fetch_branches(window, cx);
        }
        self.sync_selects(window, cx);
        cx.notify();
    }

    pub(crate) fn set_base(&mut self, name: &str, cx: &mut Context<Self>) {
        let current = self.current_git().and_then(|g| g.branch.clone());
        self.ws.base = (current.as_deref() != Some(name)).then(|| name.to_owned());
        cx.notify();
    }

    /// The base branch the base picker shows.
    pub(crate) fn base_label(&self) -> Option<String> {
        self.ws
            .base
            .clone()
            .or_else(|| self.current_git().and_then(|g| g.branch.clone()))
    }

    /// The thread has a worktree of its own, beside the checkout of a parent.
    pub(crate) fn can_merge(&self, t: &bunshn_protocol::Thread) -> bool {
        let parent = |p: &&bunshn_protocol::Thread| Some(&p.id) == t.parent_id.as_ref();
        matches!(t.workspace, Workspace::Worktree { .. })
            && self
                .threads
                .iter()
                .find(parent)
                .is_some_and(|p| p.project_id == t.project_id && p.workspace != t.workspace)
    }

    /// Merge a sub-thread's branch into its parent's checkout and say how that went.
    pub(crate) fn merge_into_parent(
        &mut self,
        thread_id: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = thread_id.clone();
        self.request_in(
            Request::MergeIntoParent { thread_id },
            window,
            cx,
            move |app, reply, window, cx| match reply {
                // The card in its chat says it, and goes on from there.
                Some(Ok(Response::Merge(MergeOutcome::Conflicts(_))))
                    if app.selected.as_ref() == Some(&id) && app.merge_on_screen().is_some() => {}
                Some(Ok(Response::Merge(outcome))) => {
                    let app = cx.entity().downgrade();
                    window.push_notification(merge_note(outcome, app, id), cx);
                }
                Some(Err(e)) => notify_err(window, cx, e),
                _ => {}
            },
        );
    }

    /// Run a git action (header menu or palette).
    pub(crate) fn run_git(&mut self, cmd: GitCmd, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.selected_thread().cloned() else {
            if cmd == GitCmd::NewWorktree {
                self.set_new_worktree(true, window, cx);
            }
            return;
        };
        match cmd {
            GitCmd::Commit => self.open_commit(thread.id, window, cx),
            GitCmd::Push => self.push(thread.id, window, cx),
            GitCmd::PullRequest => self.open_pr(thread, window, cx),
            GitCmd::NewWorktree => {
                if self.can_new_worktree() {
                    self.show_in_main(window, cx, |app, window, cx| {
                        app.set_new_worktree(true, window, cx);
                        app.input.update(cx, |i, cx| i.focus(window, cx));
                    });
                } else if self.can_move() && thread.workspace == Workspace::Main {
                    self.press_move(thread.id, window, cx);
                } else {
                    notify_err(window, cx, "This thread cannot move to a worktree now.");
                }
            }
            GitCmd::MergeIntoParent => self.merge_into_parent(thread.id, window, cx),
            GitCmd::Move => self.press_move(thread.id, window, cx),
            GitCmd::RemoveWorktree => {
                if matches!(thread.workspace, Workspace::Worktree { .. }) {
                    self.open_remove(thread.id, window, cx);
                } else {
                    notify_err(window, cx, "This thread has no worktree.");
                }
            }
        }
    }

    pub(crate) fn push(
        &mut self,
        thread_id: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_in(
            Request::Push { thread_id },
            window,
            cx,
            |app, reply, window, cx| match reply {
                Some(Ok(_)) => {
                    notify_ok(window, cx, "Pushed");
                    app.fetch_branch_list(false, cx);
                    app.pull_pushed(cx);
                }
                Some(Err(e)) => notify_err(window, cx, e),
                None => {}
            },
        );
    }

    /// The Git menu (branch, sync state and the git actions), a submenu of the tool panel's
    /// "+" menu.
    pub(crate) fn git_menu(
        app: Entity<Self>,
        menu: gpui_kit::component::menu::PopupMenu,
        cx: &App,
    ) -> gpui_kit::component::menu::PopupMenu {
        let a = app.read(cx);
        let thread = a.selected_thread().cloned();
        let st = thread.as_ref().and_then(|t| a.git.get(&t.id)).cloned();
        let is_worktree = thread
            .as_ref()
            .is_some_and(|t| matches!(t.workspace, Workspace::Worktree { .. }));
        let go = |cmd: GitCmd| {
            let app = app.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                app.update(cx, |a, cx| a.run_git(cmd, window, cx));
            }
        };
        let mut menu = menu.min_w(px(260.));
        let Some(st) = st else {
            return menu.item(PopupMenuItem::label("Not a git repository"));
        };
        let branch = st.branch.clone().unwrap_or_else(|| "detached HEAD".into());
        menu = menu
            .item(PopupMenuItem::label(format!(
                "{}{branch}",
                if is_worktree { "worktree · " } else { "" }
            )))
            .item(PopupMenuItem::label(format!(
                "{} · {} changed file{}",
                if st.remote_url.is_none() {
                    "no remote".to_owned()
                } else if st.upstream.is_none() {
                    "not pushed".to_owned()
                } else {
                    sync_label(st.ahead, st.behind)
                },
                st.dirty_files.len(),
                if st.dirty_files.len() == 1 { "" } else { "s" }
            )))
            .separator();
        let force = thread
            .as_ref()
            .and_then(|t| Some((t.id.clone(), a.replacing(t)?.expect.clone())));
        let can_push = st.remote_url.is_some()
            && st.branch.is_some()
            && (st.ahead > 0 || st.upstream.is_none());
        menu = menu
            .item(
                PopupMenuItem::new("Commit…")
                    .icon(icon("git-commit-horizontal"))
                    .disabled(st.dirty_files.is_empty())
                    .on_click(go(GitCmd::Commit)),
            )
            .item(match force {
                Some((id, expect)) => PopupMenuItem::new("Force-push")
                    .icon(icon("upload"))
                    .on_click({
                        let app = app.clone();
                        move |_, window, cx| {
                            let (id, expect) = (id.clone(), expect.clone());
                            app.update(cx, |a, cx| a.force_push(id, expect, window, cx))
                        }
                    }),
                None => PopupMenuItem::new("Push")
                    .icon(icon("upload"))
                    .disabled(!can_push)
                    .on_click(go(GitCmd::Push)),
            })
            .item(
                PopupMenuItem::new("Create pull request…")
                    .icon(icon("git-pull-request-create"))
                    .disabled(st.branch.is_none() || st.remote_url.is_none())
                    .on_click(go(GitCmd::PullRequest)),
            );
        if thread.as_ref().is_some_and(|t| a.can_merge(t)) {
            menu = menu.separator().item(
                PopupMenuItem::new("Merge into parent")
                    .icon(icon("git-merge"))
                    .on_click(go(GitCmd::MergeIntoParent)),
            );
        }
        if is_worktree {
            menu = menu.separator().item(
                PopupMenuItem::new("Remove worktree…")
                    .icon(icon("trash"))
                    .danger()
                    .on_click(go(GitCmd::RemoveWorktree)),
            );
        }
        menu
    }

    pub(crate) fn open_commit(
        &mut self,
        thread_id: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self.commit_view(thread_id, window, cx) {
            Self::show_commit(view, true, window, cx);
        }
    }

    /// The commit dialog for files in the way of `act`, which goes on after the commit.
    pub(crate) fn commit_then(
        &mut self,
        thread_id: ThreadId,
        act: Act,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self.commit_view(thread_id, window, cx) {
            view.update(cx, |v, _| v.then = Some(Then::Act(act)));
            Self::show_commit(view, true, window, cx);
        }
    }

    /// The commit dialog for the checkout of `local`, and then the question about moving `moves`.
    pub(crate) fn commit_then_move(
        &mut self,
        local: ThreadId,
        moves: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self.commit_view(local, window, cx) {
            view.update(cx, |v, _| v.then = Some(Then::Move(moves)));
            // An answer opens it: the user may be writing by now.
            let takes = !self.writes(window, cx);
            self.open_beside(window, cx, |window, cx| {
                Self::show_commit(view, takes, window, cx)
            });
        }
    }

    /// The commit dialog because of an answer: the user may be writing by now.
    pub(crate) fn commit_asked(
        &mut self,
        thread_id: ThreadId,
        then: Option<Act>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self.commit_view(thread_id, window, cx) {
            view.update(cx, |v, _| v.then = then.map(Then::Act));
            let takes = !self.writes(window, cx);
            self.open_beside(window, cx, |window, cx| {
                Self::show_commit(view, takes, window, cx)
            });
        }
    }

    /// `takes`: its message gets the keyboard.
    fn show_commit(view: Entity<CommitView>, takes: bool, window: &mut Window, cx: &mut App) {
        let focus = std::cell::Cell::new(takes);
        let msg = view.read(cx).msg.clone();
        let opened = view.clone();
        window.open_dialog(cx, move |d, window, cx| {
            if focus.replace(false) {
                msg.update(cx, |i, cx| i.focus(window, cx));
            }
            let enter = view.clone();
            d.title("Commit")
                .w(px(560.))
                .on_ok(move |_, window, cx| {
                    // Else the close button has the keyboard: the controls of the body take
                    // Enter themselves (`COMMIT_CONTEXT`).
                    enter.update(cx, |v, cx| {
                        if window.focused(cx) == v.own {
                            v.enter(window, cx);
                        }
                    });
                    false
                })
                .child(view.clone())
        });
        // Read now: `open_beside` puts the keyboard back before the dialog is first drawn.
        let own = window.focused(cx);
        opened.update(cx, |v, _| v.own = own);
    }

    pub(crate) fn commit_view(
        &mut self,
        thread_id: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<CommitView>> {
        let st = self.git.get(&thread_id)?;
        let files = st.dirty_files.iter().cloned().map(Pick::new).collect();
        let can_push = st.remote_url.is_some() && st.branch.is_some();
        let app = cx.entity().downgrade();
        let req = Request::GetDiff {
            thread_id: thread_id.clone(),
            scope: DiffScope::Uncommitted,
        };
        let view = cx.new(|cx| CommitView::new(app, thread_id, files, can_push, window, cx));
        let hunks = view.downgrade();
        // Without an answer whole files can still be picked.
        self.request(req, cx, move |_, reply, cx| {
            if let Some(Ok(Response::Diff(files))) = reply {
                let put = |v: &mut CommitView, cx: &mut Context<CommitView>| {
                    v.put_hunks(files);
                    cx.notify();
                };
                hunks.update(cx, put).ok();
            }
        });
        Some(view)
    }

    fn open_pr(
        &mut self,
        thread: bunshn_protocol::Thread,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let base = self
            .git
            .get(&thread.id)
            .and_then(|g| g.default_branch.clone())
            .unwrap_or_default();
        let last = self.tl.items.iter().rev().find_map(|i| match i {
            crate::timeline::Item::Msg {
                role: Role::Assistant,
                text,
                ..
            } => Some(text.as_str()),
            _ => None,
        });
        let body = default_body(last);
        let app = cx.entity().downgrade();
        let view = cx.new(|cx| PrView::new(app, thread.id, thread.title, body, base, window, cx));
        let focus = std::cell::Cell::new(true);
        let title = view.read(cx).title.clone();
        window.open_dialog(cx, move |d, window, cx| {
            if focus.replace(false) {
                title.update(cx, |i, cx| i.focus(window, cx));
            }
            let enter = view.clone();
            d.title("Create pull request")
                .w(px(600.))
                .on_ok(move |_, window, cx| {
                    enter.update(cx, |v, cx| {
                        if !v.busy {
                            v.submit(window, cx);
                        }
                    });
                    false
                })
                .child(view.clone())
        });
    }

    fn open_remove(&mut self, thread_id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let app = cx.entity().downgrade();
        let delete_branch = self.settings.delete_branch;
        let t = self.threads.iter().find(|t| t.id == thread_id);
        let stashed = t.map_or(0, |t| {
            let own = crate::branchmenu::stashes_of(&self.stashes, t);
            own.iter().map(|s| s.files as usize).sum()
        });
        let branch = t.and_then(|t| match &t.workspace {
            Workspace::Worktree { branch, .. } => Some(branch.clone()),
            _ => None,
        });
        let stops = self.stops_actions(&thread_id);
        let view = cx.new(|_| RemoveView {
            app,
            thread_id,
            branch: branch.unwrap_or_default(),
            stashed,
            stops,
            delete_branch,
            force: false,
            busy: false,
            error: None,
        });
        window.open_dialog(cx, move |d, _, _| {
            let enter = view.clone();
            d.title("Remove worktree")
                .w(px(480.))
                .on_ok(move |_, window, cx| {
                    enter.update(cx, |v, cx| {
                        if !v.busy {
                            v.submit(window, cx);
                        }
                    });
                    false
                })
                .child(view.clone())
        });
    }
}

// ---- commit dialog --------------------------------------------------------------------------

/// A file in the commit dialog.
struct Pick {
    file: DirtyFile,
    on: bool,
    /// Its hunks, if there is more than one to choose from.
    hunks: Vec<(Hunk, bool)>,
    open: bool,
}

impl Pick {
    fn new(file: DirtyFile) -> Self {
        Self {
            file,
            on: true,
            hunks: Vec::new(),
            open: false,
        }
    }

    fn set(&mut self, on: bool) {
        self.on = on;
        self.hunks.iter_mut().for_each(|h| h.1 = on);
    }

    fn set_hunk(&mut self, ix: usize, on: bool) {
        self.hunks[ix].1 = on;
        self.on = self.hunks.iter().any(|h| h.1);
    }

    /// Only some of its hunks are picked.
    fn part(&self) -> bool {
        self.on && self.hunks.iter().any(|h| !h.1)
    }
}

/// The request for what is picked; `None` when nothing is.
fn commit_request(thread_id: ThreadId, message: String, files: &[Pick]) -> Option<Request> {
    if !files.iter().any(Pick::part) {
        let checks: Vec<_> = files.iter().map(|p| (p.file.path.clone(), p.on)).collect();
        return Some(Request::Commit {
            thread_id,
            message,
            paths: commit_paths(&checks)?,
        });
    }
    let picked = |p: &Pick| {
        let hunks = p.hunks.iter().filter(|h| h.1).map(|h| h.0.clone());
        CommitFile {
            path: p.file.path.clone(),
            hunks: p.part().then(|| hunks.collect()),
        }
    };
    Some(Request::CommitHunks {
        thread_id,
        message,
        files: files.iter().filter(|p| p.on).map(picked).collect(),
    })
}

/// The key context of the commit dialog's body: there the dialog's Enter is unbound (`keymap.rs`),
/// so a focused button or checkbox does its own job.
pub(crate) const COMMIT_CONTEXT: &str = "Commit";

/// Lines of a hunk shown in the commit dialog; the Diff tab has them all.
const HUNK_LINES: usize = 30;

pub(crate) struct CommitView {
    app: WeakEntity<BunshnApp>,
    thread_id: ThreadId,
    msg: Entity<TextareaState>,
    files: Vec<Pick>,
    can_push: bool,
    generating: bool,
    busy: bool,
    error: Option<String>,
    /// What the changed files were in the way of.
    then: Option<Then>,
    /// The focus of the dialog itself, outside every control in it.
    own: Option<FocusHandle>,
}

enum Then {
    Act(Act),
    /// Ask about moving this thread again.
    Move(ThreadId),
}

impl CommitView {
    fn new(
        app: WeakEntity<BunshnApp>,
        thread_id: ThreadId,
        files: Vec<Pick>,
        can_push: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let msg = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(4, 10)
                .placeholder("Commit message")
        });
        cx.subscribe_at(&msg, window, |v, _, ev: &InputEvent, window, cx| {
            if matches!(
                ev,
                InputEvent::PressEnter {
                    secondary: true,
                    ..
                }
            ) {
                v.enter(window, cx);
            }
        })
        .detach();
        Self {
            app,
            thread_id,
            msg,
            files,
            can_push,
            generating: false,
            busy: false,
            error: None,
            then: None,
            own: None,
        }
    }

    /// The commit is in: close, and go on with what it was for.
    fn done(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.close_dialog(cx);
        if let Some(then) = self.then.take() {
            let id = self.thread_id.clone();
            let go = |a: &mut BunshnApp, cx: &mut Context<BunshnApp>| match then {
                Then::Act(act) => a.sync_branch(id, act, false, window, cx),
                Then::Move(moves) => a.open_move(moves, window, cx),
            };
            self.app.update(cx, go).ok();
        }
    }

    #[cfg(test)]
    pub(crate) fn paths(&self) -> Vec<String> {
        self.files.iter().map(|p| p.file.path.clone()).collect()
    }

    fn put_hunks(&mut self, files: Vec<FileDiff>) {
        for f in files {
            // Changed since the git status was read: "all files" would commit it unseen.
            if !self.files.iter().any(|p| p.file.path == f.path) {
                self.files.push(Pick::new(DirtyFile {
                    path: f.path.clone(),
                    status: match f.status {
                        FileStatus::Added => DirtyStatus::Added,
                        FileStatus::Modified => DirtyStatus::Modified,
                        FileStatus::Deleted => DirtyStatus::Deleted,
                        FileStatus::Renamed => DirtyStatus::Renamed,
                    },
                    staged: false,
                }));
            }
            // Of a renamed file or half a diff nothing can be picked.
            if f.hunks.len() < 2 || f.truncated || f.old_path.is_some() {
                continue;
            }
            if let Some(p) = self.files.iter_mut().find(|p| p.file.path == f.path) {
                p.hunks = f.hunks.into_iter().map(|h| (h, p.on)).collect();
            }
        }
    }

    /// A file of the list, and its hunks while it is open.
    fn render_pick(&self, i: usize, p: &Pick, pal: &Palette, cx: &mut Context<Self>) -> Div {
        let small = px(crate::theme::text::SM);
        let part = p.part();
        let fold = (!p.hunks.is_empty()).then(|| {
            Button::new(("file-open", i))
                .ghost()
                .xsmall()
                .icon(icon(if p.open {
                    "chevron-down"
                } else {
                    "chevron-right"
                }))
                .tooltip("Pick hunks")
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.files[i].open ^= true;
                    cx.notify();
                }))
        });
        let row = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(24.))
            .child(
                Checkbox::new(("file", i))
                    .checked(p.on && !part)
                    .indeterminate(part)
                    .disabled(self.busy)
                    .on_click(cx.listener(move |v, checked: &bool, _, cx| {
                        v.files[i].set(*checked);
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .w(px(14.))
                    .flex_none()
                    .text_size(px(crate::theme::text::XS))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.muted_fg)
                    .child(status_letter(p.file.status)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(small)
                    .child(p.file.path.clone()),
            )
            .children(fold);
        let hunks = p.hunks.iter().enumerate().filter(|_| p.open);
        let hunks = hunks.map(|(j, (h, on))| {
            let head = div()
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(24.))
                .child(
                    Checkbox::new(SharedString::from(format!("hunk-{i}-{j}")))
                        .checked(*on)
                        .disabled(self.busy)
                        .on_click(cx.listener(move |v, checked: &bool, _, cx| {
                            v.files[i].set_hunk(j, *checked);
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(crate::theme::mono())
                        .text_size(small)
                        .text_color(pal.muted_fg)
                        .child(h.header.clone()),
                );
            let lines = h.lines.iter().take(HUNK_LINES);
            div()
                .pl(px(24.))
                .child(head)
                .children(lines.map(|l| crate::diff::render_line(l, false, pal)))
                .when(h.lines.len() > HUNK_LINES, |d| {
                    let more = h.lines.len() - HUNK_LINES;
                    let more = format!("+ {more} more lines");
                    d.child(div().text_size(small).text_color(pal.muted_fg).child(more))
                })
        });
        div().child(row).children(hunks)
    }

    fn generate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generating = true;
        self.error = None;
        cx.notify();
        let req = Request::GenerateCommitMessage {
            thread_id: self.thread_id.clone(),
        };
        ask(
            &self.app.clone(),
            req,
            window,
            cx,
            |v, reply, window, cx| {
                v.generating = false;
                match reply {
                    Some(Ok(Response::CommitMessage(m))) => {
                        v.msg.update(cx, |i, cx| i.set_value(m, window, cx))
                    }
                    Some(Err(e)) => v.error = Some(e),
                    _ => {}
                }
                cx.notify();
            },
        );
    }

    /// What Enter does: Commit & push, or Commit where nothing can be pushed.
    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.busy && self.files.iter().any(|p| p.on) {
            self.submit(self.can_push, window, cx);
        }
    }

    fn submit(&mut self, push: bool, window: &mut Window, cx: &mut Context<Self>) {
        let message = self.msg.read(cx).value().trim().to_owned();
        if message.is_empty() {
            self.error = Some("Write a commit message first.".into());
            cx.notify();
            return;
        }
        let Some(req) = commit_request(self.thread_id.clone(), message, &self.files) else {
            return;
        };
        self.busy = true;
        self.error = None;
        cx.notify();
        let app = self.app.clone();
        let thread_id = self.thread_id.clone();
        ask(
            &app.clone(),
            req,
            window,
            cx,
            move |v, reply, window, cx| match reply {
                Some(Ok(_)) if push => {
                    ask(
                        &app,
                        Request::Push { thread_id },
                        window,
                        cx,
                        |v, reply, window, cx| match reply {
                            Some(Ok(_)) => {
                                notify_ok(window, cx, "Committed and pushed");
                                v.done(window, cx);
                            }
                            Some(Err(e)) => {
                                // The commit is in; only the push failed.
                                notify_err(window, cx, format!("Committed, push failed: {e}"));
                                v.done(window, cx);
                            }
                            None => v.busy = false,
                        },
                    );
                }
                Some(Ok(_)) => {
                    notify_ok(window, cx, "Committed");
                    v.done(window, cx);
                }
                Some(Err(e)) => {
                    v.busy = false;
                    v.error = Some(e);
                    cx.notify();
                }
                None => {
                    v.busy = false;
                    cx.notify();
                }
            },
        );
    }
}

impl Render for CommitView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = palette(cx);
        let picked = self.files.iter().filter(|p| p.on).count();
        let busy = self.busy;
        let none = picked == 0;
        let mut files = Vec::new();
        for (i, p) in self.files.iter().enumerate() {
            files.push(self.render_pick(i, p, &pal, cx));
        }
        div()
            .key_context(COMMIT_CONTEXT)
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(Textarea::new(&self.msg).disabled(busy))
            .child(
                div().flex().items_center().child(
                    Button::new("generate")
                        .small()
                        .ghost()
                        .icon(icon("sparkles"))
                        .label("Generate")
                        .loading(self.generating)
                        .disabled(self.generating || busy)
                        .on_click(cx.listener(|v, _, window, cx| v.generate(window, cx))),
                ),
            )
            .child(
                div()
                    .text_size(px(crate::theme::text::SM))
                    .text_color(pal.muted_fg)
                    .child(format!("{picked} of {} files", self.files.len())),
            )
            .child(
                div()
                    .id("commit-files")
                    .flex()
                    .flex_col()
                    .max_h(px(if self.files.iter().any(|p| p.open) {
                        360.
                    } else {
                        180.
                    }))
                    .overflow_y_scroll()
                    .px(px(4.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(pal.border)
                    .children(files),
            )
            .when_some(self.error.clone(), |d, e| {
                d.child(
                    div()
                        .text_size(px(crate::theme::text::SM))
                        .text_color(pal.error_fg)
                        .child(e),
                )
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("commit-cancel")
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("commit")
                            .label("Commit")
                            .disabled(busy || none)
                            .on_click(cx.listener(|v, _, window, cx| v.submit(false, window, cx))),
                    )
                    .child(
                        Button::new("commit-push")
                            .primary()
                            .label("Commit & push")
                            .disabled(busy || none || !self.can_push)
                            .on_click(cx.listener(|v, _, window, cx| v.submit(true, window, cx))),
                    ),
            )
    }
}

// ---- pull request dialog --------------------------------------------------------------------

struct PrView {
    app: WeakEntity<BunshnApp>,
    thread_id: ThreadId,
    title: Entity<InputState>,
    body: Entity<TextareaState>,
    base: Entity<InputState>,
    draft: bool,
    busy: bool,
    error: Option<String>,
    /// The host the server said to sign in to, so sign-in is offered right here.
    sign_in: Option<String>,
}

impl PrView {
    fn new(
        app: WeakEntity<BunshnApp>,
        thread_id: ThreadId,
        title: String,
        body: String,
        base: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title_in = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Title");
            s.set_value(title, window, cx);
            s
        });
        let body_in = cx.new(|cx| {
            let mut s = TextareaState::new(window, cx)
                .auto_grow(5, 12)
                .placeholder("Description");
            s.set_value(body, window, cx);
            s
        });
        let base_in = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Base branch");
            s.set_value(base, window, cx);
            s
        });
        Self {
            app,
            thread_id,
            title: title_in,
            body: body_in,
            base: base_in,
            draft: false,
            busy: false,
            error: None,
            sign_in: None,
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.title.read(cx).value().trim().to_owned();
        if title.is_empty() {
            self.error = Some("The title is empty.".into());
            cx.notify();
            return;
        }
        let base = self.base.read(cx).value().trim().to_owned();
        self.busy = true;
        self.error = None;
        self.sign_in = None;
        cx.notify();
        let req = Request::CreatePullRequest {
            thread_id: self.thread_id.clone(),
            title,
            body: self.body.read(cx).value().trim().to_owned(),
            base: (!base.is_empty()).then_some(base),
            draft: self.draft,
        };
        ask(
            &self.app.clone(),
            req,
            window,
            cx,
            |v, reply, window, cx| match reply {
                Some(Ok(Response::PullRequest { url, number })) => {
                    let text = match number {
                        Some(n) => format!("Pull request #{n} created: {url}"),
                        None => format!("Open this link to create the pull request: {url}"),
                    };
                    let u = url.clone();
                    window.push_notification(
                        Notification::success(text).on_click(move |_, _, cx| {
                            crate::linked_image::open_web(&u, cx);
                        }),
                        cx,
                    );
                    crate::linked_image::open_web(&url, cx);
                    window.close_dialog(cx);
                }
                Some(Ok(_)) => window.close_dialog(cx),
                Some(Err(e)) => {
                    v.busy = false;
                    // The server's wording: "sign in to <host> in Settings > …".
                    match e
                        .strip_prefix("sign in to ")
                        .and_then(|r| r.split(' ').next())
                    {
                        Some(host) => v.sign_in = Some(host.to_owned()),
                        None => v.error = Some(e),
                    }
                    cx.notify();
                }
                None => {
                    v.busy = false;
                    cx.notify();
                }
            },
        );
    }
}

impl Render for PrView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = palette(cx);
        let busy = self.busy;
        let label = |t: &'static str| {
            div()
                .text_size(px(crate::theme::text::SM))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.muted_fg)
                .child(t)
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(label("Title"))
            .child(Input::new(&self.title).disabled(busy))
            .child(label("Description"))
            .child(Textarea::new(&self.body).disabled(busy))
            .child(label("Base branch"))
            .child(Input::new(&self.base).disabled(busy))
            .child(
                Switch::new("pr-draft")
                    .label("Create as draft")
                    .checked(self.draft)
                    .on_click(cx.listener(|v, on: &bool, _, cx| {
                        v.draft = *on;
                        cx.notify();
                    })),
            )
            .when_some(self.sign_in.clone(), |d, host| {
                let app = self.app.clone();
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(pal.border)
                        .text_size(px(crate::theme::text::MD))
                        .child(format!(
                            "Sign in to {} to open it",
                            crate::forge::name(&host)
                        ))
                        .child(
                            Button::new("pr-sign-in")
                                .primary()
                                .small()
                                .label("Sign in")
                                .on_click(cx.listener(move |v, _, window, cx| {
                                    v.sign_in = None;
                                    cx.notify();
                                    let host = host.clone();
                                    app.update(cx, |a, cx| a.forge_sign_in_host(host, window, cx))
                                        .ok();
                                })),
                        ),
                )
            })
            .when_some(self.error.clone(), |d, e| {
                d.child(
                    div()
                        .text_size(px(crate::theme::text::SM))
                        .text_color(pal.error_fg)
                        .child(e),
                )
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("pr-cancel")
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("pr-create")
                            .primary()
                            .label("Create")
                            .loading(busy)
                            .disabled(busy)
                            .on_click(cx.listener(|v, _, window, cx| v.submit(window, cx))),
                    ),
            )
    }
}

// ---- remove worktree dialog -----------------------------------------------------------------

struct RemoveView {
    app: WeakEntity<BunshnApp>,
    thread_id: ThreadId,
    /// Checked out in the worktree.
    branch: String,
    /// Files in the thread's stashes, which are not in the worktree.
    stashed: usize,
    /// The actions that this ends.
    stops: Option<String>,
    delete_branch: bool,
    force: bool,
    busy: bool,
    error: Option<String>,
}

impl RemoveView {
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        cx.notify();
        let req = Request::RemoveWorktree {
            thread_id: self.thread_id.clone(),
            delete_branch: self.delete_branch,
            force: self.force,
        };
        ask(
            &self.app.clone(),
            req,
            window,
            cx,
            |v, reply, window, cx| match reply {
                Some(Ok(_)) => {
                    notify_ok(window, cx, "Worktree removed");
                    window.close_dialog(cx);
                }
                Some(Err(e)) => {
                    v.busy = false;
                    v.error = Some(e);
                    cx.notify();
                }
                None => {
                    v.busy = false;
                    cx.notify();
                }
            },
        );
    }
}

impl Render for RemoveView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = palette(cx);
        let busy = self.busy;
        // The server refuses a dirty tree; that is when forcing is on offer.
        let dirty = self
            .error
            .as_deref()
            .is_some_and(|e| e.contains("uncommitted"));
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(crate::theme::text::MD))
                    .text_color(pal.muted_fg)
                    .child("The thread returns to the project's main checkout.")
                    .when(self.stashed > 0, |d| {
                        let files = crate::branchmenu::files(self.stashed);
                        d.child(format!(" Its stash ({files}) stays with it."))
                    })
                    .children(self.stops.as_ref().map(|s| format!(" {s}"))),
            )
            .child(
                Checkbox::new("rm-branch")
                    .label(format!("Delete branch {}", self.branch))
                    .checked(self.delete_branch)
                    .disabled(busy)
                    .on_click(cx.listener(|v, on: &bool, _, cx| {
                        v.delete_branch = *on;
                        cx.notify();
                    })),
            )
            .child(
                Checkbox::new("rm-force")
                    .label("Force (discard uncommitted changes)")
                    .checked(self.force)
                    .disabled(busy)
                    .on_click(cx.listener(|v, on: &bool, _, cx| {
                        v.force = *on;
                        cx.notify();
                    })),
            )
            .when_some(self.error.clone(), |d, e| {
                d.child(
                    div()
                        .text_size(px(crate::theme::text::SM))
                        .text_color(pal.error_fg)
                        .child(e),
                )
                .when(dirty && !self.force, |d| {
                    d.child(
                        div()
                            .text_size(px(crate::theme::text::SM))
                            .text_color(pal.muted_fg)
                            .child("Tick Force to remove it anyway."),
                    )
                })
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("rm-cancel")
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("rm-ok")
                            .danger()
                            .label("Remove")
                            .loading(busy)
                            .disabled(busy)
                            .on_click(cx.listener(|v, _, window, cx| v.submit(window, cx))),
                    ),
            )
    }
}

/// Items for the base-branch select.
pub fn branch_opts(branches: &[String], current: Option<&str>) -> SearchableVec<Opt> {
    let mut names: Vec<String> = branches.to_vec();
    if let Some(c) = current
        && !names.iter().any(|n| n == c)
    {
        names.insert(0, c.to_owned());
    }
    SearchableVec::new(
        names
            .iter()
            .map(|n| Opt::new(n.clone()))
            .collect::<Vec<_>>(),
    )
}

/// Small branch label with its glyph, used in the composer row.
pub fn branch_glyph(worktree: bool) -> &'static str {
    if worktree {
        "folder-git-2"
    } else {
        "git-branch"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn pr_badge_maps_state_to_icon_and_tone() {
        assert_eq!(pr_badge(PrState::Open), ("git-pull-request", Tone::Success));
        assert_eq!(pr_badge(PrState::Merged), ("git-merge", Tone::Primary));
        assert_eq!(
            pr_badge(PrState::Closed),
            ("git-pull-request-closed", Tone::Muted)
        );
    }

    #[core::prelude::v1::test]
    fn picked_hunks_make_another_request_than_whole_files() {
        let hunk = |at| Hunk {
            header: format!("@@ -{at} +{at} @@"),
            old_start: at,
            new_start: at,
            lines: Vec::new(),
        };
        let pick = |path: &str, hunks: Vec<Hunk>| Pick {
            hunks: hunks.into_iter().map(|h| (h, true)).collect(),
            ..Pick::new(DirtyFile {
                path: path.into(),
                status: DirtyStatus::Modified,
                staged: false,
            })
        };
        let mut files = [
            pick("a", vec![hunk(1), hunk(9)]),
            pick("b", vec![]),
            pick("c", vec![]),
        ];
        let req = |files: &[Pick]| commit_request(ThreadId("t".into()), "m".into(), files);
        assert!(matches!(
            req(&files),
            Some(Request::Commit { paths: None, .. })
        ));

        files[0].set_hunk(0, false);
        files[2].set(false);
        assert!(files[0].part());
        let Some(Request::CommitHunks { files: sent, .. }) = req(&files) else {
            panic!("a part of a file is picked");
        };
        let want = [("a", Some(vec![hunk(9)])), ("b", None)];
        let want = want.map(|(path, hunks)| CommitFile {
            path: path.into(),
            hunks,
        });
        assert_eq!(sent, want);

        // The last hunk goes: so does the file.
        files[0].set_hunk(1, false);
        assert!(!files[0].on && !files[0].part());
        assert!(matches!(
            req(&files),
            Some(Request::Commit { paths: Some(p), .. }) if p == ["b"]
        ));
        files[1].set(false);
        assert_eq!(req(&files), None);
    }

    #[core::prelude::v1::test]
    fn commit_paths_sends_none_for_all_and_the_subset_otherwise() {
        let f = |a: bool, b: bool| vec![("a".to_owned(), a), ("b".to_owned(), b)];
        assert_eq!(commit_paths(&f(true, true)), Some(None));
        assert_eq!(
            commit_paths(&f(true, false)),
            Some(Some(vec!["a".to_owned()]))
        );
        assert_eq!(commit_paths(&f(false, false)), None);
    }

    #[core::prelude::v1::test]
    fn pr_body_is_trimmed_and_capped() {
        assert_eq!(default_body(Some("  done\n\n")), "done");
        assert_eq!(default_body(None), "");
        let long = "x".repeat(5000);
        let b = default_body(Some(&long));
        assert_eq!(b.chars().count(), 4001);
        assert!(b.ends_with('…'));
    }

    #[core::prelude::v1::test]
    fn sync_label_reads_naturally() {
        assert_eq!(sync_label(0, 0), "up to date");
        assert_eq!(sync_label(2, 0), "2 ahead");
        assert_eq!(sync_label(0, 3), "3 behind");
        assert_eq!(sync_label(1, 1), "1 ahead · 1 behind");
    }
}

#[cfg(test)]
mod drawn_tests {
    use bunshn_protocol::{DirtyFile, DirtyStatus, Request, Response, ThreadId};
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{AppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext};

    use super::CommitView;
    use crate::BunshnApp;

    /// The commit dialog of a thread with one changed file, open, the keyboard in its message.
    #[allow(clippy::type_complexity)]
    fn commit_dialog(
        remote: bool,
        cx: &mut TestAppContext,
    ) -> (
        Entity<CommitView>,
        impl FnMut(&mut VisualTestContext) -> Vec<&'static str>,
        Entity<BunshnApp>,
        &mut VisualTestContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(&Default::default(), cx);
            crate::keymap::bind(&Default::default(), cx);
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
        let here = ThreadId("t1".into());
        let (cmds, asked) = async_channel::unbounded();
        let view = app.update_in(cx, |app, window, cx| {
            app.envs[0].cmds = cmds;
            app.projects = vec![crate::drawn::project("p", "t1")];
            app.threads = vec![crate::drawn::working(1)];
            app.selected = Some(here.clone());
            let file = DirtyFile {
                path: "a".into(),
                status: DirtyStatus::Modified,
                staged: false,
            };
            let status = bunshn_protocol::GitStatus {
                branch: Some("feat".into()),
                upstream: None,
                ahead: 0,
                behind: 0,
                dirty_files: vec![file],
                is_worktree: false,
                remote_url: remote.then(|| "https://example.com/r.git".into()),
                default_branch: None,
            };
            app.git.insert(here.clone(), status);
            let view = app.commit_view(here.clone(), window, cx).unwrap();
            BunshnApp::show_commit(view.clone(), true, window, cx);
            view
        });
        // The commits and pushes sent so far; each is answered with success.
        let sent = move |cx: &mut VisualTestContext| {
            let mut out = Vec::new();
            loop {
                cx.run_until_parked();
                let Ok(cmd) = asked.try_recv() else {
                    return out;
                };
                match &cmd.req {
                    Request::Commit { .. } => out.push("commit"),
                    Request::Push { .. } => out.push("push"),
                    Request::GenerateCommitMessage { .. } => out.push("generate"),
                    _ => {}
                }
                let _ = cmd.reply.try_send(Ok(Response::Ok));
            }
        };
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (view, sent, app, cx)
    }

    fn open(cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| window.has_active_dialog(cx))
    }

    /// The keyboard leaves the message for the dialog itself.
    fn focus_the_dialog(view: &Entity<CommitView>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            view.read(cx).own.clone().unwrap().focus(window, cx);
            window.draw(cx).clear(cx);
        });
    }

    fn text(view: &Entity<CommitView>, cx: &mut VisualTestContext) -> String {
        cx.update(|_, cx| view.read(cx).msg.read(cx).value().to_string())
    }

    #[gpui_kit::test]
    fn enter_in_the_message_is_a_line_and_with_ctrl_commits(cx: &mut TestAppContext) {
        let (view, mut sent, _, cx) = commit_dialog(true, cx);
        cx.simulate_keystrokes("secondary-enter");
        assert!(sent(cx).is_empty() && open(cx));
        assert!(cx.update(|_, cx| view.read(cx).error.is_some()));
        cx.simulate_input("m");
        cx.simulate_keystrokes("enter");
        assert!(sent(cx).is_empty() && open(cx));
        assert_eq!(text(&view, cx), "m\n");
        // No file picked, or busy.
        for (on, busy) in [(false, false), (true, true)] {
            view.update(cx, |v, _| (v.files[0].on, v.busy) = (on, busy));
            cx.simulate_keystrokes("secondary-enter");
            assert!(sent(cx).is_empty() && open(cx), "on {on} busy {busy}");
        }
        view.update(cx, |v, _| v.busy = false);
        cx.simulate_keystrokes("secondary-enter");
        assert_eq!(sent(cx), ["commit", "push"]);
        assert!(!open(cx));
    }

    #[gpui_kit::test]
    fn ctrl_enter_only_commits_without_a_remote(cx: &mut TestAppContext) {
        let (_, mut sent, _, cx) = commit_dialog(false, cx);
        cx.simulate_input("m");
        cx.simulate_keystrokes("secondary-enter");
        assert_eq!(sent(cx), ["commit"]);
    }

    #[gpui_kit::test]
    fn enter_outside_the_message_commits_and_pushes(cx: &mut TestAppContext) {
        let (view, mut sent, _, cx) = commit_dialog(true, cx);
        cx.simulate_input("m");
        focus_the_dialog(&view, cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(sent(cx), ["commit", "push"]);
    }

    /// A whole key press: a focused button clicks when the key comes up.
    fn press(key: &'static str, cx: &mut VisualTestContext) {
        let keystroke = gpui_kit::Keystroke::parse(key).unwrap();
        cx.simulate_event(gpui_kit::KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(gpui_kit::KeyUpEvent { keystroke });
    }

    /// An answer opens the dialog while the user writes in the chat: the keyboard stays there.
    #[gpui_kit::test]
    fn enter_in_a_dialog_opened_beside_the_writing(cx: &mut TestAppContext) {
        let (view, _, app, cx) = commit_dialog(true, cx);
        app.update_in(cx, |app, window, cx| {
            window.close_all_dialogs(cx);
            app.input.focus_handle(cx).focus(window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        // As `commit_then_move` does.
        app.update_in(cx, |app, window, cx| {
            app.open_beside(window, cx, |window, cx| {
                BunshnApp::show_commit(view.clone(), false, window, cx)
            })
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(app.read(cx).input.focus_handle(cx).is_focused(window));
        });
        focus_the_dialog(&view, cx);
        cx.simulate_keystrokes("enter");
        // No message: the error shows that Enter got through.
        assert!(cx.update(|_, cx| view.read(cx).error.is_some()));
    }

    /// `tabs` moves on from the message: Generate, the file, Cancel, Commit, Commit & push, close.
    fn enter_on_focused(tabs: usize, cx: &mut TestAppContext) -> (Vec<&'static str>, bool, bool) {
        let (view, mut sent, _, cx) = commit_dialog(true, cx);
        cx.simulate_input("m");
        for _ in 0..tabs {
            cx.update(|window, cx| {
                window.focus_next(cx);
                window.draw(cx).clear(cx);
            });
        }
        press("enter", cx);
        let got = sent(cx);
        let ticked = cx.update(|_, cx| view.read(cx).files[0].on);
        (got, open(cx), ticked)
    }

    #[gpui_kit::test]
    fn enter_on_a_file(cx: &mut TestAppContext) {
        assert_eq!(enter_on_focused(2, cx), (vec![], true, false));
    }

    #[gpui_kit::test]
    fn enter_on_cancel_cancels(cx: &mut TestAppContext) {
        assert_eq!(enter_on_focused(3, cx), (vec![], false, true));
    }

    #[gpui_kit::test]
    fn enter_on_commit_only_commits(cx: &mut TestAppContext) {
        assert_eq!(enter_on_focused(4, cx), (vec!["commit"], false, true));
    }

    #[gpui_kit::test]
    fn enter_on_commit_and_push(cx: &mut TestAppContext) {
        assert_eq!(
            enter_on_focused(5, cx),
            (vec!["commit", "push"], false, true)
        );
    }

    #[gpui_kit::test]
    fn enter_on_generate_does_not_commit(cx: &mut TestAppContext) {
        assert_eq!(enter_on_focused(1, cx), (vec!["generate"], true, true));
    }

    #[gpui_kit::test]
    fn enter_on_the_close_button_does_not_commit(cx: &mut TestAppContext) {
        assert_eq!(enter_on_focused(6, cx), (vec![], true, true));
    }
}
