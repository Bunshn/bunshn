//! The branch menu (under the message box and in the header): pull, update, push, switch and
//! create, with what to do about changed files in the way; and the stashes, in the menu, in the
//! chat's panel, and as a card over the message box when one cannot come back.

use bunshn_protocol::{
    BranchHolder, BranchInfo, BranchList, InTheWay, MergeOf, ProjectId, Request, Response, Stash,
    StashFate, SwitchTo, SyncOutcome, Thread, ThreadId, ThreadStatus, UpdateMethod, Workspace,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _, Size, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    input::{Enter, Escape, Input, InputState, MoveDown, MoveUp},
    notification::Notification,
    popover::Popover,
    radio::{Radio, RadioGroup},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::git::{conflict_text, status_letter};
use crate::panel::tip;
use crate::sidebar::{icon, rel_time};
use crate::theme::{self, Palette, palette};

/// Rows built at once; the search finds the rest.
const MAX_ROWS: usize = 60;
const WIDTH: f32 = 460.;

/// Which of the two labels the menu hangs from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Composer,
    Header,
}

/// What the user asked for, kept while changed files are in its way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    Switch(SwitchTo),
    Pull,
    Update,
    /// An update or a pull with the user's answer to how.
    By(MergeOf, UpdateMethod),
    UndoRebase,
    /// Keep the own commits as a branch, and take the remote's.
    TakeRemote,
}

impl Act {
    fn request(self, thread_id: ThreadId, stash: bool) -> Request {
        match self {
            Act::Switch(to) => Request::SwitchBranch {
                thread_id,
                to,
                stash,
            },
            Act::Pull => Request::Pull { thread_id, stash },
            Act::Update => Request::UpdateFromBase { thread_id, stash },
            Act::By(what, method) => Request::BringIn {
                thread_id,
                what,
                method,
                stash,
            },
            Act::UndoRebase => Request::UndoRebase { thread_id, stash },
            Act::TakeRemote => Request::TakeRemote { thread_id, stash },
        }
    }

    fn stash_label(&self) -> &'static str {
        match self {
            Act::Switch(_) => "Stash and switch",
            Act::Pull => "Stash and pull",
            Act::By(MergeOf::Remote, _) | Act::TakeRemote => "Stash and pull",
            Act::By(_, UpdateMethod::Rebase) => "Stash and rebase",
            Act::Update | Act::By(..) => "Stash and update",
            Act::UndoRebase => "Stash and undo",
        }
    }
}

/// A row the keyboard can choose.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pick {
    Switch(SwitchTo),
    /// The branch is in this thread's worktree: go there.
    Open(ThreadId),
}

pub struct BranchMenu {
    open: Option<Place>,
    search: Entity<InputState>,
    query: String,
    /// Only a name for a new branch is asked for.
    naming: bool,
    cursor: Option<usize>,
    rows: Vec<Pick>,
    /// The branches last read, and the thread they are of.
    list: Option<(ThreadId, BranchList)>,
    /// A switch, pull or update is on its way.
    running: bool,
    blocked: Option<(Act, Vec<InTheWay>)>,
    error: Option<String>,
    /// Stashes whose conflict card was put aside.
    aside: Vec<String>,
}

impl BranchMenu {
    pub fn new(window: &mut Window, cx: &mut Context<BunshnApp>) -> Self {
        let search = cx
            .new(|cx| InputState::new(window, cx).placeholder("Find a branch, or name a new one"));
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        Self {
            open: None,
            search,
            query: String::new(),
            naming: false,
            cursor: None,
            rows: Vec::new(),
            list: None,
            running: false,
            blocked: None,
            error: None,
            aside: Vec::new(),
        }
    }

    pub(crate) fn running(&self) -> bool {
        self.running
    }

    /// Gives what it was.
    pub(crate) fn set_running(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.running, on)
    }

    fn list_of(&self, id: &ThreadId) -> Option<&BranchList> {
        let (of, list) = self.list.as_ref()?;
        (of == id).then_some(list)
    }
}

pub(crate) fn files(n: usize) -> String {
    format!("{n} file{}", if n == 1 { "" } else { "s" })
}

fn commits(n: u32, new: bool) -> String {
    let new = if new { "new " } else { "" };
    format!("{n} {new}commit{}", if n == 1 { "" } else { "s" })
}

/// The name a new branch gets from what was typed.
fn new_name(typed: &str) -> String {
    typed.split_whitespace().collect::<Vec<_>>().join("-")
}

/// The branches that match, the current one first, and whether the name typed is still free.
fn found<'a>(list: &'a BranchList, query: &str) -> (Vec<&'a BranchInfo>, bool) {
    let low = query.trim().to_lowercase();
    let mut rows: Vec<_> = (list.branches.iter())
        .filter(|b| b.name.to_lowercase().contains(&low))
        .collect();
    rows.sort_by_key(|b| Some(&b.name) != list.current.as_ref());
    let name = new_name(query);
    let taken = |b: &&BranchInfo| !b.remote && b.name == name;
    let taken = list.branches.iter().any(|b| taken(&b)) || list.current.as_ref() == Some(&name);
    (rows, !name.is_empty() && !taken)
}

/// The stashes a thread has to do with: its own, and those of the checkout it works in.
pub(crate) fn stashes_of<'a>(all: &'a [Stash], t: &Thread) -> Vec<&'a Stash> {
    let here = |s: &&Stash| {
        s.thread_id == t.id
            || (s.project_id == t.project_id
                && match (&s.worktree, &t.workspace) {
                    (None, Workspace::Main) => true,
                    (Some(at), Workspace::Worktree { path, .. }) => at == path,
                    _ => false,
                })
    };
    all.iter().filter(here).collect()
}

/// A line of the menu: `what` can be done, where, and its button. Without a `place`, `what` can be
/// long, as with the name of a branch in it, and takes as many lines as it needs.
fn sync_row(
    glyph: &str,
    what: String,
    place: String,
    button: impl IntoElement,
    pal: &Palette,
) -> AnyElement {
    let what = div().font_weight(FontWeight::MEDIUM).child(what);
    let row = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .min_h(px(30.))
        .px(px(8.))
        .child(mark(glyph, pal.muted_fg));
    let row = match place.is_empty() {
        true => row.child(what.flex_1().min_w_0()),
        false => row.child(what.flex_none()).child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(theme::text::SM))
                .text_color(pal.muted_fg)
                .child(place),
        ),
    };
    row.child(div().flex_none().child(button))
        .into_any_element()
}

impl BunshnApp {
    /// The other threads that a switch in the checkout of `t` moves too.
    fn also_moved(&self, t: &Thread) -> Vec<&Thread> {
        let same = |o: &&Thread| {
            o.id != t.id
                && !o.archived
                && !crate::flow::is_side(o)
                && o.project_id == t.project_id
                && o.workspace == t.workspace
        };
        self.threads.iter().filter(same).collect()
    }

    pub(crate) fn quoted(&self, id: &ThreadId) -> String {
        let t = self.threads.iter().find(|t| &t.id == id);
        t.map_or_else(|| "another thread".to_owned(), |t| format!("“{}”", t.title))
    }

    /// Why nothing can be switched or updated just now.
    pub(crate) fn branches_off(&self, t: &Thread, list: Option<&BranchList>) -> Option<String> {
        if t.status != ThreadStatus::Idle {
            return Some("after this turn".to_owned());
        }
        let working = |o: &&&Thread| o.status != ThreadStatus::Idle;
        if let Some(o) = self.also_moved(t).iter().find(working) {
            return Some(format!("“{}” is working here", o.title));
        }
        let busy = list?.busy.as_ref()?;
        Some(format!("a {busy} is under way here"))
    }

    pub(crate) fn put_stashes(&mut self, env_id: &str, stashes: Vec<Stash>) {
        let envs = &self.project_env;
        self.stashes
            .retain(|s| envs.get(&s.project_id).is_some_and(|e| *e != env_id));
        self.stashes.extend(stashes);
    }

    pub(crate) fn stashes_changed(
        &mut self,
        project: &ProjectId,
        stashes: Vec<Stash>,
        cx: &mut Context<Self>,
    ) {
        self.stashes.retain(|s| s.project_id != *project);
        self.stashes.extend(stashes);
        // The diff of one that is gone.
        let shown = self.diff.stash.as_ref();
        if shown.is_some_and(|id| !self.stashes.iter().any(|s| s.id == *id)) {
            self.leave_stash_diff(cx);
        }
        self.fetch_branch_list(false, cx);
    }

    /// Read the branches of the open thread; with `fetch` ask the remote as well.
    pub(crate) fn fetch_branch_list(&mut self, fetch: bool, cx: &mut Context<Self>) {
        let Some(id) = self.git_ctx_thread() else {
            return;
        };
        // Outside the menu they only say which stashes' branches are gone.
        let t = self.threads.iter().find(|t| t.id == id);
        let has_stash = t.is_some_and(|t| !stashes_of(&self.stashes, t).is_empty());
        if self.branch_menu.open.is_none() && !has_stash {
            return;
        }
        let thread_id = id.clone();
        let req = match fetch {
            true => Request::Fetch { thread_id },
            false => Request::ListBranchesDetailed { thread_id },
        };
        self.request(req, cx, move |app, reply, cx| {
            match reply {
                Some(Ok(Response::BranchList(mut list))) => {
                    if let (false, Some(old)) = (fetch, app.branch_menu.list_of(&id)) {
                        list.fetch_error = old.fetch_error.clone();
                    }
                    app.branch_menu.list = Some((id, list));
                }
                Some(Err(e)) => app.branch_menu.error = Some(e),
                _ => return,
            }
            cx.notify();
        });
    }

    pub(crate) fn open_branch_menu(
        &mut self,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let m = &mut self.branch_menu;
        m.open = Some(place);
        (m.cursor, m.naming) = (None, false);
        (m.blocked, m.error) = (None, None);
        m.search.update(cx, |s, cx| s.set_value("", window, cx));
        // At once what is known here, then what the remote has.
        self.fetch_branch_list(false, cx);
        self.fetch_branch_list(true, cx);
        cx.notify();
    }

    /// The user pressed it outside the menu: what it asks gets the keyboard, unless they write by
    /// then.
    pub(crate) fn press_sync(
        &mut self,
        thread: ThreadId,
        act: Act,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.blur(cx);
        self.sync_branch(thread, act, false, window, cx);
    }

    /// For a question that comes in its place: the menu's own text box is gone with it.
    fn menu_to_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.branch_menu.open = None;
        if self.branch_menu.search.focus_handle(cx).is_focused(window) {
            window.blur(cx);
        }
    }

    /// Do it, or show what is in the way.
    pub(crate) fn sync_branch(
        &mut self,
        thread: ThreadId,
        act: Act,
        stash: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if std::mem::replace(&mut self.branch_menu.running, true) {
            return;
        }
        self.branch_menu.error = None;
        cx.notify();
        let req = act.clone().request(thread.clone(), stash);
        self.request_in(req, window, cx, move |app, reply, window, cx| {
            app.branch_menu.running = false;
            cx.notify();
            let shown = app.git_ctx_thread().as_ref() == Some(&thread);
            let error = match reply {
                Some(Ok(Response::Sync(SyncOutcome::Done))) => {
                    app.branch_menu.blocked = None;
                    if matches!(act, Act::Switch(_)) {
                        app.branch_menu.open = None;
                    }
                    app.fetch_branch_list(false, cx);
                    return app.checkout_moved(&thread, window, cx);
                }
                Some(Ok(Response::Sync(SyncOutcome::Blocked(files)))) => {
                    if shown {
                        // It can come after the commit dialog, with the menu closed.
                        app.branch_menu.open.get_or_insert(Place::Composer);
                        app.branch_menu.blocked = Some((act, files));
                    }
                    return;
                }
                // Nothing was changed; the card in the chat goes on from there.
                Some(Ok(Response::Sync(SyncOutcome::Conflicts(_)))) => {
                    app.branch_menu.open = None;
                    if shown {
                        app.tl_list.set_follow_mode(FollowMode::Tail);
                    }
                    return;
                }
                Some(Ok(Response::Sync(SyncOutcome::OnRemote(ask)))) => {
                    app.menu_to_question(window, cx);
                    return app.ask_rebase(thread, ask, stash, window, cx);
                }
                Some(Ok(Response::Sync(SyncOutcome::Replaced(own)))) => {
                    app.menu_to_question(window, cx);
                    return app.ask_replaced(thread, own, stash, window, cx);
                }
                Some(Err(e)) => e,
                Some(Ok(_)) => return,
                None => "the connection was lost".to_owned(),
            };
            app.fetch_git(cx);
            if shown && app.branch_menu.open.is_some() {
                app.branch_menu.error = Some(error);
                app.fetch_branch_list(false, cx);
            } else {
                window.push_notification(Notification::error(error), cx);
            }
        });
    }

    /// The files on disk are others now.
    pub(crate) fn checkout_moved(
        &mut self,
        thread: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.files.stale |= self.files.thread.as_ref() == Some(thread);
        self.code.stale |= self.code.thread.as_ref() == Some(thread);
        self.reload_stale(window, cx);
        self.fetch_git(cx);
        if self.selected.as_ref() == Some(thread) {
            self.refresh_diff(cx);
        }
    }

    fn pick_branch(&mut self, pick: Pick, window: &mut Window, cx: &mut Context<Self>) {
        match pick {
            Pick::Open(id) => {
                self.branch_menu.open = None;
                self.select(id, window, cx);
            }
            Pick::Switch(to) => {
                let Some(id) = self.git_ctx_thread() else {
                    return;
                };
                self.branch_menu.blocked = None;
                self.sync_branch(id, Act::Switch(to), false, window, cx);
            }
        }
    }

    fn branch_key(&mut self, key: Option<bool>, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let n = self.branch_menu.rows.len();
        match key {
            Some(_) if n == 0 => {}
            Some(down) => {
                self.branch_menu.cursor = Some(match (self.branch_menu.cursor, down) {
                    (None, true) => 0,
                    (None, false) => n - 1,
                    (Some(i), true) => (i + 1) % n,
                    (Some(i), false) => (i + n - 1) % n,
                });
            }
            None => {
                let row = self.branch_menu.cursor.unwrap_or(0);
                if let Some(pick) = self.branch_menu.rows.get(row).cloned()
                    && self.branch_menu.cursor.is_some()
                {
                    self.pick_branch(pick, window, cx);
                }
            }
        }
        cx.notify();
    }

    /// The branch as a button that opens the menu.
    pub(crate) fn render_branch_label(
        &self,
        place: Place,
        glyph: &'static str,
        branch: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let open = self.branch_menu.open == Some(place);
        let size = match place {
            Place::Composer => theme::glyph::MD,
            Place::Header => theme::glyph::SM,
        };
        let id = match place {
            Place::Composer => "branch-label",
            Place::Header => "branch-label-top",
        };
        let label = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .min_w_0()
            .text_size(px(theme::text::SM))
            .when(place == Place::Header, |d| {
                d.font_weight(FontWeight::MEDIUM)
            })
            .text_color(if open { pal.foreground } else { pal.muted_fg })
            .child(icon(glyph).with_size(Size::Size(px(size))))
            .child(
                div()
                    .debug_selector(|| format!("{id}-name"))
                    .min_w_0()
                    .truncate()
                    .child(branch),
            )
            .child(icon("chevron-down").with_size(Size::Size(px(theme::glyph::SM))));
        let trigger = Button::new(id)
            .ghost()
            .small()
            .disabled(!self.connected())
            .when(place == Place::Header, |b| b.flex_shrink(1.).min_w_0())
            .child(label);
        let slot = StyleRefinement::default().max_w(px(320.));
        let slot = match place {
            Place::Composer => slot,
            // In a narrow window the branch gets shorter before the thread's title does.
            Place::Header => slot.flex().min_w(px(72.)).flex_shrink(1000.),
        };
        let app = cx.entity();
        let toggle = app.clone();
        Popover::new(SharedString::from(format!("{id}-pop")))
            .anchor(match place {
                Place::Composer => Anchor::BottomLeft,
                Place::Header => Anchor::TopLeft,
            })
            .open(open)
            .on_open_change(move |open, window, cx| {
                let open = *open;
                toggle.update(cx, |a, cx| {
                    if open {
                        a.open_branch_menu(place, window, cx);
                    } else if a.branch_menu.open == Some(place) {
                        a.branch_menu.open = None;
                    }
                    cx.notify();
                });
            })
            .trigger_style(slot)
            .trigger(trigger)
            .track_focus(&self.branch_menu.search.read(cx).focus_handle(cx))
            .content(move |_, window, cx| app.update(cx, |a, cx| a.render_branch_menu(window, cx)))
            .into_any_element()
    }

    pub(crate) fn render_branch_menu(
        &mut self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let id = self.git_ctx_thread();
        let thread = self.threads.iter().find(|t| Some(&t.id) == id.as_ref());
        let Some(t) = thread.cloned() else {
            return div().into_any_element();
        };
        let list = self.branch_menu.list_of(&t.id).cloned();
        let off = self.branches_off(&t, list.as_ref());
        let on = off.is_none() && !self.branch_menu.running;
        let typed = self.branch_menu.search.read(cx).value().to_string();
        if typed != self.branch_menu.query {
            self.branch_menu.query = typed.clone();
            // What was typed picks the first row that fits; Enter takes it.
            self.branch_menu.cursor = (!typed.trim().is_empty()).then_some(0);
        }
        self.branch_menu.rows.clear();
        let mates = match self.also_moved(&t)[..] {
            [] => None,
            [one] => Some(format!("also moves “{}”", one.title)),
            ref more => Some(format!("also moves {} other threads", more.len())),
        };

        let mut col = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .w(px(WIDTH))
            .max_w(px(WIDTH))
            .text_size(px(theme::text::MD))
            .capture_action(cx.listener(|a, _: &MoveUp, w, cx| a.branch_key(Some(false), w, cx)))
            .capture_action(cx.listener(|a, _: &MoveDown, w, cx| a.branch_key(Some(true), w, cx)))
            .capture_action(cx.listener(|a, _: &Enter, w, cx| a.branch_key(None, w, cx)))
            .capture_action(cx.listener(|a, _: &Escape, _, cx| {
                cx.stop_propagation();
                a.branch_menu.open = None;
                cx.notify();
            }));
        if let Some(l) = &list {
            let top = self.render_sync_rows(&t, l, on, &pal, cx);
            if !top.is_empty() {
                let line = div().h(px(1.)).my(px(4.)).bg(pal.border);
                col = col.children(top).child(line);
            }
        }
        let note = |text: String| {
            div()
                .px(px(8.))
                .text_size(px(theme::text::SM))
                .text_color(pal.muted_fg)
                .child(text)
        };
        col = col
            .child(
                Input::new(&self.branch_menu.search)
                    .small()
                    .prefix(icon("search").text_color(pal.muted_fg)),
            )
            .children(
                off.or_else(|| mates.as_ref().map(|m| m.replacen("also", "Also", 1)))
                    .map(note),
            )
            .children(
                self.branch_menu
                    .error
                    .clone()
                    .map(|e| note(e).text_color(pal.error_fg)),
            );
        let Some(list) = list else {
            return col.into_any_element();
        };

        let (rows, free) = found(&list, &typed);
        let more = rows.len().saturating_sub(MAX_ROWS);
        let mut built = Vec::new();
        let hide = self.branch_menu.naming || list.empty;
        for (ix, b) in rows.into_iter().take(MAX_ROWS).enumerate() {
            if !hide {
                built.push(self.render_branch(ix, b, &t, &list, on, mates.as_deref(), &pal, cx));
            }
        }
        if more > 0 && !hide {
            built.push(note(format!("{more} more, type to find them")).into_any_element());
        }
        if !built.is_empty() {
            col = col.child(
                div()
                    .id("branch-rows")
                    .flex()
                    .flex_col()
                    .max_h(px(340.))
                    .overflow_y_scroll()
                    .children(built),
            );
        }
        let name = new_name(&typed);
        let naming = self.branch_menu.naming || !name.is_empty();
        let new = if free {
            Some((format!("New branch {name} from here"), true))
        } else {
            (!naming).then(|| ("New branch from here…".to_owned(), false))
        };
        col.children(new.map(|(label, make)| {
            let at = self.branch_menu.rows.len();
            if make && on {
                let to = SwitchTo::New(name.clone());
                self.branch_menu.rows.push(Pick::Switch(to));
            }
            let keyed = make && on && self.branch_menu.cursor == Some(at);
            row_box("branch-new", keyed, on, &pal)
                .border_t_1()
                .border_color(pal.border)
                .child(mark("plus", pal.muted_fg))
                .child(div().flex_1().min_w_0().truncate().child(label))
                .when(on, |d| {
                    d.on_click(cx.listener(move |a, _, window, cx| {
                        if make {
                            let to = SwitchTo::New(name.clone());
                            return a.pick_branch(Pick::Switch(to), window, cx);
                        }
                        a.branch_menu.naming = true;
                        let search = a.branch_menu.search.clone();
                        search.update(cx, |s, cx| s.focus(window, cx));
                        cx.notify();
                    }))
                })
        }))
        .into_any_element()
    }

    /// What needs doing: pull, update, push, and stashes of this branch or of one that is gone.
    fn render_sync_rows(
        &self,
        t: &Thread,
        l: &BranchList,
        on: bool,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let remote = l.remote.clone().unwrap_or_default();
        let row = |glyph: &str, what: String, place: String, button: Button| {
            sync_row(glyph, what, place, button.outline().small(), pal)
        };
        let act = |id: &'static str, label: &'static str, act: Act, cx: &mut Context<Self>| {
            let id_of = t.id.clone();
            Button::new(id)
                .label(label)
                .disabled(!on)
                .on_click(cx.listener(move |a, _, window, cx| {
                    a.branch_menu.blocked = None;
                    a.sync_branch(id_of.clone(), act.clone(), false, window, cx);
                }))
        };
        // Under the row it began at, whichever way it goes on.
        let blocked = |row: MergeOf, cx: &mut Context<Self>| {
            let (act, files) = self.branch_menu.blocked.as_ref()?;
            let of = match act {
                Act::Pull | Act::TakeRemote => MergeOf::Remote,
                Act::Update => MergeOf::Base,
                Act::By(what, _) => *what,
                Act::Switch(_) | Act::UndoRebase => return None,
            };
            (of == row).then(|| {
                blocked_box(pal)
                    .child(self.render_blocked(t, act.clone(), files, on, pal, cx))
                    .into_any_element()
            })
        };
        let mut rows = Vec::new();
        if l.behind > 0 {
            let button = act("branch-pull", "Pull", Act::Pull, cx);
            let place = format!("on {remote}");
            rows.push(row("arrow-down", commits(l.behind, true), place, button));
            rows.extend(blocked(MergeOf::Remote, cx));
        }
        if let Some(base) = l.base.as_ref().filter(|_| l.base_behind > 0) {
            let label = if l.rebases { "Rebase" } else { "Update" };
            let mut button = act("branch-update", label, Act::Update, cx);
            if l.rebases && l.behind > 0 {
                button = button.disabled(true).tooltip("Pull first");
            } else if let Some(why) = &l.merges_why {
                button = button.tooltip(format!("Merges, not rebases: {why}"));
            }
            let what = commits(l.base_behind, true);
            rows.push(row("git-merge", what, format!("on {base}"), button));
            rows.extend(blocked(MergeOf::Base, cx));
        }
        let rebased = self.rebased_in(t);
        if let Some(r) = rebased.filter(|r| r.undo) {
            let what = format!("Rebased onto {}", r.from);
            let button = self.undo_button(t, cx);
            rows.push(row("git-merge", what, String::new(), button));
            if let Some((Act::UndoRebase, files)) = &self.branch_menu.blocked {
                let act = Act::UndoRebase;
                let files = self.render_blocked(t, act, files, on, pal, cx);
                rows.push(blocked_box(pal).child(files).into_any_element());
            }
        }
        if let Some((r, p)) = rebased.and_then(|r| Some((r, r.push.as_ref()?))) {
            // Someone's new commits have the row for a pull.
            if !p.moved {
                let button = self.push_button(t, p, cx);
                let what = bunshn_client::pulls::replaces(p, &r.branch);
                rows.push(row("arrow-up", what, String::new(), button));
            }
        } else if l.ahead > 0 && l.remote.is_some() {
            let id = t.id.clone();
            let button = Button::new("branch-push")
                .label("Push")
                .disabled(self.branch_menu.running)
                .on_click(cx.listener(move |a, _, window, cx| a.push(id.clone(), window, cx)));
            let what = commits(l.ahead, false);
            rows.push(row("arrow-up", what, "not pushed".to_owned(), button));
        }
        if let Some(why) = &l.fetch_error {
            let text = format!("could not reach {remote}: {why}");
            rows.push(
                div()
                    .id("fetch-error")
                    .px(px(8.))
                    .truncate()
                    .text_size(px(theme::text::SM))
                    .text_color(pal.warning_fg)
                    .tooltip(tip(why.clone()))
                    .child(text)
                    .into_any_element(),
            );
        }
        for s in stashes_of(&self.stashes, t) {
            if self.stash_place(s, l) != StashPlace::Elsewhere {
                rows.push(self.render_stash(s, t, true, cx));
            }
        }
        rows
    }

    #[allow(clippy::too_many_arguments)]
    fn render_branch(
        &mut self,
        ix: usize,
        b: &BranchInfo,
        t: &Thread,
        list: &BranchList,
        on: bool,
        mates: Option<&str>,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = list.current.as_ref() == Some(&b.name);
        let to = match b.remote {
            true => SwitchTo::Remote(b.name.clone()),
            false => SwitchTo::Local(b.name.clone()),
        };
        let act = Act::Switch(to.clone());
        let stashed: u32 = stashes_of(&self.stashes, t)
            .iter()
            .filter(|s| s.branch == b.name)
            .map(|s| s.files)
            .sum();
        let blocked = (self.branch_menu.blocked.clone()).filter(|(of, _)| *of == act);
        let tail = match &b.held {
            Some(BranchHolder::Local) => "in the local checkout".to_owned(),
            Some(BranchHolder::Thread(id)) => format!("in {}", self.quoted(id)),
            Some(BranchHolder::Folder(path)) => {
                format!("in {}", path.rsplit(['/', '\\']).next().unwrap_or(path))
            }
            None if blocked.is_some() => mates.unwrap_or_default().to_owned(),
            None if stashed > 0 && !current => format!("{} stashed", files(stashed as usize)),
            None if current => String::new(),
            None => rel_time(b.at),
        };
        let pick = match &b.held {
            _ if current => None,
            Some(BranchHolder::Thread(id)) => Some(Pick::Open(id.clone())),
            Some(_) => None,
            None => on.then_some(Pick::Switch(to)),
        };
        let keyed = pick.as_ref().is_some_and(|p| {
            self.branch_menu.rows.push(p.clone());
            self.branch_menu.cursor == Some(self.branch_menu.rows.len() - 1)
        });
        let lead = match (current, b.remote) {
            (true, _) => mark("check", pal.primary),
            (_, true) => mark("cloud", pal.muted_fg),
            _ => div().w(px(theme::glyph::MD)).flex_none().into_any_element(),
        };
        let dim = b.held.is_some() || (!on && !current);
        let row = row_box(("branch", ix), keyed, pick.is_some(), pal)
            .when(current, |d| d.bg(pal.accent))
            .child(lead)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::mono())
                    .when(dim, |d| d.text_color(pal.muted_fg))
                    .child(b.name.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .max_w(px(200.))
                    .truncate()
                    .text_size(px(theme::text::SM))
                    .text_color(pal.muted_fg)
                    .child(tail),
            )
            .when_some(pick, |d, pick| {
                d.on_click(
                    cx.listener(move |a, _, window, cx| a.pick_branch(pick.clone(), window, cx)),
                )
            });
        match blocked {
            None => row.into_any_element(),
            Some((act, files)) => blocked_box(pal)
                .child(row)
                .child(self.render_blocked(t, act, &files, on, pal, cx))
                .into_any_element(),
        }
    }

    /// The changed files in the way of `act`, and the two ways on.
    fn render_blocked(
        &self,
        t: &Thread,
        act: Act,
        blocked: &[InTheWay],
        on: bool,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let small = px(theme::text::SM);
        let back = match act {
            Act::Switch(_) => "Stashed changes come back when you return to this branch.",
            _ => "Stashed changes come back right after.",
        };
        let label = act.stash_label();
        let (stash, commit) = ((t.id.clone(), act.clone()), (t.id.clone(), act));
        self.render_in_the_way(blocked, pal)
            .pl(px(30.))
            .pr(px(10.))
            .pb(px(8.))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        Button::new("stash-and-go")
                            .primary()
                            .small()
                            .icon(icon("archive"))
                            .label(label)
                            .disabled(!on)
                            .on_click(cx.listener(move |a, _, window, cx| {
                                let (id, act) = stash.clone();
                                a.sync_branch(id, act, true, window, cx)
                            })),
                    )
                    .child(
                        Button::new("commit-and-go")
                            .outline()
                            .small()
                            .icon(icon("git-commit-horizontal"))
                            .label("Commit…")
                            .disabled(!on)
                            .on_click(cx.listener(move |a, _, window, cx| {
                                let (id, act) = commit.clone();
                                a.branch_menu.open = None;
                                a.commit_then(id, act, window, cx)
                            })),
                    ),
            )
            .child(div().text_size(small).text_color(pal.muted_fg).child(back))
    }

    /// The changed files in the way, and whose they are.
    pub(crate) fn render_in_the_way(&self, blocked: &[InTheWay], pal: &Palette) -> Div {
        const SHOWN: usize = 100;
        let n = blocked.len();
        let head = match n {
            1 => "1 changed file is in the way".to_owned(),
            n => format!("{n} changed files are in the way"),
        };
        let small = px(theme::text::SM);
        let names = blocked.iter().take(SHOWN).map(|f| {
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .h(px(26.))
                .font_family(theme::mono())
                .text_size(small)
                .child(
                    div()
                        .flex_none()
                        .text_color(pal.warning_fg)
                        .child(status_letter(f.file.status)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(f.file.path.clone()),
                )
                .children(f.thread.as_ref().map(|id| {
                    div()
                        .flex_none()
                        .max_w(px(160.))
                        .truncate()
                        .font_family(theme::sans())
                        .text_color(pal.muted_fg)
                        .child(self.quoted(id))
                }))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .text_color(pal.warning_fg)
                    .font_weight(FontWeight::MEDIUM)
                    .child(head),
            )
            .child(
                div()
                    .id("in-the-way")
                    .max_h(px(140.))
                    .overflow_y_scroll()
                    .px(px(10.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(pal.border)
                    .bg(pal.background)
                    .children(names)
                    .when(n > SHOWN, |d| {
                        d.child(
                            div()
                                .text_size(small)
                                .child(format!("and {} more", n - SHOWN)),
                        )
                    }),
            )
    }

    // ---- stashes ------------------------------------------------------------------------------

    fn stash_place(&self, s: &Stash, l: &BranchList) -> StashPlace {
        if l.current.as_ref() == Some(&s.branch) {
            StashPlace::Here
        } else if l.branches.iter().any(|b| !b.remote && b.name == s.branch) {
            StashPlace::Elsewhere
        } else {
            StashPlace::Gone
        }
    }

    /// One stash; a press shows its diff. In the menu only with the button that is needed there.
    fn render_stash(
        &self,
        s: &Stash,
        t: &Thread,
        in_menu: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let list = self.branch_menu.list_of(&t.id);
        // Before the branches are known the checkout's own is.
        let here = self.branch_of(t).as_ref() == Some(&s.branch);
        let place = match list {
            Some(l) => self.stash_place(s, l),
            None if here => StashPlace::Here,
            None => StashPlace::Elsewhere,
        };
        let on = self.branches_off(t, list).is_none() && !self.branch_menu.running;
        let note = match place {
            StashPlace::Gone => format!("{} · branch is gone", s.branch),
            StashPlace::Here if in_menu => String::new(),
            _ => s.branch.clone(),
        };
        let key = |name: &str| SharedString::from(format!("{name}-{}-{in_menu}", s.id));
        let back = match place {
            StashPlace::Here => Some("Bring back"),
            StashPlace::Gone => Some("Bring back here"),
            StashPlace::Elsewhere => None,
        };
        let back = back.map(|label| {
            let (thread, id) = (t.id.clone(), s.id.clone());
            Button::new(key("stash-back"))
                .outline()
                .small()
                .label(label)
                .disabled(!on)
                .on_click(cx.listener(move |a, _, window, cx| {
                    a.bring_back(thread.clone(), id.clone(), window, cx)
                }))
        });
        let show = s.id.clone();
        let head = div()
            .id(key("stash"))
            .flex()
            .items_center()
            .gap(px(8.))
            .min_h(px(30.))
            .px(px(if in_menu { 8. } else { 6. }))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|d| d.bg(pal.accent.opacity(0.5)))
            .tooltip(tip("Show the changes".to_owned()))
            .child(mark("archive", pal.muted_fg))
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .child(if in_menu {
                        format!("{} stashed", files(s.files as usize))
                    } else {
                        files(s.files as usize)
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(theme::text::SM))
                    .text_color(pal.muted_fg)
                    .child(note),
            )
            .on_click(cx.listener(move |a, _, window, cx| {
                a.branch_menu.open = None;
                a.show_stash(show.clone(), window, cx)
            }));
        if in_menu {
            return head.children(back).into_any_element();
        }
        let head = head.child(
            div()
                .flex_none()
                .text_size(px(theme::text::SM))
                .text_color(pal.muted_fg)
                .child(rel_time(s.created_at)),
        );
        let (keep, drop) = (s.clone(), s.clone());
        let thread = t.id.clone();
        let buttons = div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .pl(px(28.))
            .children(back)
            .child(
                Button::new(key("stash-keep"))
                    .outline()
                    .small()
                    .label("Keep as a branch")
                    .on_click(cx.listener(move |a, _, window, cx| {
                        a.stash_to_branch(thread.clone(), keep.id.clone(), window, cx)
                    })),
            )
            .child(
                Button::new(key("stash-drop"))
                    .ghost()
                    .small()
                    .icon(icon("trash"))
                    .tooltip("Delete")
                    .on_click(cx.listener(move |a, _, window, cx| {
                        a.confirm_drop_stash(drop.clone(), window, cx)
                    })),
            );
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(head)
            .child(buttons)
            .into_any_element()
    }

    /// The stashes for the chat's panel, from an older server: a one-line summary and the rows.
    pub(crate) fn render_stashes(
        &self,
        t: &Thread,
        cx: &mut Context<Self>,
    ) -> Option<(String, AnyElement)> {
        let mine = stashes_of(&self.stashes, t);
        if mine.is_empty() {
            return None;
        }
        let n: u32 = mine.iter().map(|s| s.files).sum();
        let rows: Vec<_> = (mine.iter().rev())
            .map(|s| self.render_stash(s, t, false, cx))
            .collect();
        let body = div().flex().flex_col().gap(px(10.)).children(rows);
        Some((files(n as usize), body.into_any_element()))
    }

    /// The card over the message box for a stash of this branch that conflicts with it.
    pub(crate) fn render_stash_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = self.selected_thread()?;
        if self.merge_in(t).is_some() {
            return None;
        }
        let branch = self.branch_of(t)?;
        let s = stashes_of(&self.stashes, t).into_iter().rev().find(|s| {
            s.branch == branch && !s.conflicts.is_empty() && !self.branch_menu.aside.contains(&s.id)
        })?;
        let pal = palette(cx);
        let (thread, id) = (t.id.clone(), s.id.clone());
        let (show, aside) = (s.id.clone(), s.id.clone());
        let small = px(theme::text::SM);
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .p(px(12.))
                .rounded(px(10.))
                .border_1()
                .border_color(pal.warning_fg)
                .bg(pal.card)
                .text_size(px(theme::text::MD))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(mark("archive", pal.warning_fg))
                        .child(
                            div()
                                .flex_1()
                                .font_weight(FontWeight::MEDIUM)
                                .child(format!(
                                    "{} stashed here cannot come back: these changed meanwhile",
                                    files(s.files as usize)
                                )),
                        )
                        .child(
                            Button::new("stash-aside")
                                .ghost()
                                .xsmall()
                                .icon(icon("x"))
                                .tooltip("Not now")
                                .on_click(cx.listener(move |a, _, _, cx| {
                                    a.branch_menu.aside.push(aside.clone());
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .pl(px(22.))
                        .font_family(theme::mono())
                        .text_size(small)
                        .child(conflict_text(&s.conflicts)),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .pl(px(22.))
                        .children(self.solve_buttons(t, Some(s.id.clone()), cx))
                        .child(
                            Button::new("stash-card-keep")
                                .outline()
                                .small()
                                .icon(icon("git-branch-plus"))
                                .label("Keep as a branch")
                                .on_click(cx.listener(move |a, _, window, cx| {
                                    a.stash_to_branch(thread.clone(), id.clone(), window, cx)
                                })),
                        )
                        .child(
                            Button::new("stash-card-show")
                                .outline()
                                .small()
                                .label("View diff")
                                .on_click(cx.listener(move |a, _, window, cx| {
                                    a.show_stash(show.clone(), window, cx)
                                })),
                        ),
                )
                .into_any_element(),
        )
    }

    fn bring_back(
        &mut self,
        thread: ThreadId,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Asked for again, so the answer is wanted again too.
        self.branch_menu.aside.retain(|a| *a != id);
        let req = Request::RestoreStash {
            thread_id: thread.clone(),
            id,
        };
        self.request_in(req, window, cx, move |app, reply, window, cx| {
            match reply {
                Some(Ok(Response::Sync(SyncOutcome::Conflicts(files)))) => {
                    let note = Notification::error(conflict_text(&files))
                        .title("These changed meanwhile, nothing was brought back");
                    window.push_notification(note, cx);
                }
                Some(Ok(_)) => {
                    app.branch_menu.open = None;
                    app.checkout_moved(&thread, window, cx);
                }
                Some(Err(e)) => window.push_notification(Notification::error(e), cx),
                None => {}
            }
            cx.notify();
        });
    }

    fn stash_to_branch(
        &mut self,
        thread_id: ThreadId,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let req = Request::StashToBranch { thread_id, id };
        self.request_in(req, window, cx, |_, reply, window, cx| match reply {
            Some(Ok(Response::Branches(names))) => {
                let note = Notification::success(names.concat()).title("Kept as a branch");
                window.push_notification(note, cx);
            }
            Some(Err(e)) => window.push_notification(Notification::error(e), cx),
            _ => {}
        });
    }

    fn confirm_drop_stash(&mut self, s: Stash, window: &mut Window, cx: &mut Context<Self>) {
        let app = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, s) = (app.clone(), s.clone());
            alert
                .title(format!(
                    "Delete {} stashed on {}?",
                    files(s.files as usize),
                    s.branch
                ))
                .description("This cannot be undone.")
                .confirm()
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Cancel")
                .on_ok(move |_, _, cx| {
                    let (thread_id, id) = (s.thread_id.clone(), s.id.clone());
                    app.update(cx, |app, cx| {
                        app.fire(Request::DropStash { thread_id, id }, cx)
                    });
                    true
                })
        });
    }

    /// The stashes of a thread, or of a project's threads, and of their sub-threads, which can be
    /// in other projects.
    pub(crate) fn doomed_stashes(&self, of: Result<&ThreadId, &ProjectId>) -> Vec<Stash> {
        let doomed = |s: &&Stash| {
            if of.is_err_and(|project| s.project_id == *project) {
                return true;
            }
            let mut at = Some(&s.thread_id);
            // The cap keeps a broken parent loop from running away.
            for _ in 0..64 {
                let Some(id) = at else { return false };
                let t = self.threads.iter().find(|t| &t.id == id);
                let top = match of {
                    Ok(top) => id == top,
                    Err(project) => t.is_some_and(|t| t.project_id == *project),
                };
                if top {
                    return true;
                }
                at = t.and_then(|t| t.parent_id.as_ref());
            }
            false
        };
        self.stashes.iter().filter(doomed).cloned().collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StashPlace {
    /// Its branch is checked out: it can come back.
    Here,
    /// It comes back by itself when its branch does.
    Elsewhere,
    Gone,
}

pub(crate) fn mark(name: &str, colour: Hsla) -> AnyElement {
    icon(name)
        .with_size(Size::Size(px(theme::glyph::MD)))
        .text_color(colour)
        .into_any_element()
}

fn row_box(id: impl Into<ElementId>, keyed: bool, live: bool, pal: &Palette) -> Stateful<Div> {
    let hover = pal.accent.opacity(0.5);
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .h(px(30.))
        .px(px(8.))
        .rounded(px(6.))
        .when(keyed, |d| d.bg(pal.accent))
        .when(live, |d| d.cursor_pointer().hover(move |s| s.bg(hover)))
}

fn blocked_box(pal: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .my(px(2.))
        .rounded(px(8.))
        .border_1()
        .border_color(pal.warning_fg)
        .bg(pal.accent.opacity(0.4))
}

/// What becomes of the stashes, in the question before a thread or project is deleted.
pub(crate) struct FateView {
    what: String,
    pub fate: StashFate,
}

impl FateView {
    /// `None` when there are no stashes to ask about.
    pub fn new(stashes: &[Stash], cx: &mut App) -> Option<Entity<Self>> {
        if stashes.is_empty() {
            return None;
        }
        let on: Vec<String> = (stashes.iter())
            .map(|s| format!("{} on {}", files(s.files as usize), s.branch))
            .collect();
        let what = format!("Stashed: {}", on.join(", "));
        Some(cx.new(|_| Self {
            what,
            fate: StashFate::KeepAsBranch,
        }))
    }
}

impl Render for FateView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .pt(px(8.))
            .text_size(px(theme::text::MD))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child(self.what.clone()),
            )
            .child(
                RadioGroup::vertical("stash-fate")
                    .child(Radio::new("fate-keep").label("Keep as a branch"))
                    .child(Radio::new("fate-delete").label("Delete them too"))
                    .selected_index(Some((self.fate == StashFate::Delete) as usize))
                    .on_click(cx.listener(|v, ix: &usize, _, cx| {
                        v.fate = match ix {
                            0 => StashFate::KeepAsBranch,
                            _ => StashFate::Delete,
                        };
                        cx.notify();
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    // Not all of it: gpui-kit's glob import has its own `test` attribute.
    use super::{Act, FateView, Pick, Place, found, new_name, stashes_of, sync_row};
    use crate::drawn::{self, working};
    use bunshn_protocol::{
        BranchInfo, BranchList, DirtyFile, DirtyStatus, InTheWay, ProjectId, Request, Response,
        Stash, StashFate, SwitchTo, SyncOutcome, Thread, ThreadId, ThreadStatus, Workspace,
    };
    use gpui_kit::{
        InteractiveElement as _, ParentElement as _, Styled as _, TestAppContext, div, px,
    };

    fn branch(name: &str, remote: bool) -> BranchInfo {
        BranchInfo {
            name: name.into(),
            remote,
            at: 0,
            held: None,
        }
    }

    fn list() -> BranchList {
        BranchList {
            current: Some("mine".into()),
            branches: vec![
                branch("main", false),
                branch("mine", false),
                branch("origin/release", true),
            ],
            ..BranchList::default()
        }
    }

    fn stash(id: &str, thread: &str, worktree: Option<&str>) -> Stash {
        Stash {
            id: id.into(),
            project_id: ProjectId("p".into()),
            thread_id: ThreadId(thread.into()),
            branch: "main".into(),
            worktree: worktree.map(Into::into),
            created_at: 0,
            files: 2,
            conflicts: Vec::new(),
        }
    }

    /// The line names the whole branch that a force-push replaces, however long it is.
    #[gpui_kit::test]
    fn a_long_line_keeps_its_button_in_the_menu(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(&Default::default(), cx);
        });
        let cx = cx.add_empty_window();
        let at = gpui_kit::point(px(0.), px(0.));
        cx.draw(at, gpui_kit::size(px(320.), px(400.)), |_, cx| {
            let button = div().debug_selector(|| "go".into()).w(px(90.)).h(px(24.));
            let what = "3 commits replace 3 on origin/bunshn/a-branch-with-quite-a-long-name";
            let pal = crate::theme::palette(cx);
            div().w_full().child(sync_row(
                "arrow-up",
                what.into(),
                String::new(),
                button,
                &pal,
            ))
        });
        let go = cx.debug_bounds("go").expect("the button");
        assert!(go.right() <= px(320.), "{go:?}");
        assert_eq!(go.size.width, px(90.));
    }

    #[core::prelude::v1::test]
    fn the_search_finds_branches_and_offers_a_new_one() {
        let l = list();
        let names = |q: &str| {
            let (rows, free) = found(&l, q);
            let rows: Vec<_> = rows.iter().map(|b| b.name.as_str()).collect();
            (rows.join(" "), free)
        };
        assert_eq!(names(""), ("mine main origin/release".into(), false));
        assert_eq!(names("MA"), ("main".into(), true));
        assert_eq!(names("main"), ("main".into(), false));
        assert_eq!(names("retry limits"), (String::new(), true));
        assert_eq!(new_name(" retry  limits "), "retry-limits");
    }

    #[core::prelude::v1::test]
    fn a_thread_sees_its_own_stashes_and_those_of_its_checkout() {
        let all = [
            stash("local", "t2", None),
            stash("own", "t1", Some("/wt1")),
            stash("other", "t3", Some("/wt3")),
        ];
        let seen = |t: &Thread| -> Vec<String> {
            let seen = stashes_of(&all, t);
            seen.iter().map(|s| s.id.clone()).collect()
        };
        // Its worktree was removed: it is in the local checkout, and still has its own.
        let mut t = working(1);
        assert_eq!(seen(&t), ["local", "own"]);
        t.workspace = Workspace::Worktree {
            path: "/wt1".into(),
            branch: "x".into(),
        };
        assert_eq!(seen(&t), ["own"]);
    }

    /// Files in the way open the row, and "Stash and switch" asks for the same switch again.
    #[gpui_kit::test]
    fn a_blocked_switch_goes_on_with_a_stash(cx: &mut TestAppContext) {
        let (app, cx) = drawn::app(cx);
        let (net, sent) = async_channel::unbounded::<crate::net::Cmd>();
        let id = ThreadId("t1".into());
        let to = SwitchTo::Local("main".into());
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.envs[0].cmds = net;
            app.put_project(env, drawn::project("p", "t1"));
            let mut other = working(2);
            other.title = "Message search".into();
            other.status = ThreadStatus::Idle;
            app.threads = vec![working(1), other];
            app.selected = Some(id.clone());
            app.branch_menu.open = Some(Place::Composer);
            app.branch_menu.list = Some((id.clone(), list()));
            let t = app.threads[0].clone();
            let off = app.branches_off(&t, None);
            assert_eq!(off.as_deref(), Some("after this turn"));
            app.render_branch_menu(window, cx);
            assert_eq!(app.branch_menu.rows, [], "nothing to press while it works");
            app.threads[0].status = ThreadStatus::Idle;
            app.render_branch_menu(window, cx);
            assert_eq!(app.branch_menu.rows[0], Pick::Switch(to.clone()));
            app.pick_branch(Pick::Switch(to.clone()), window, cx);
        });
        let ask = sent.try_recv().unwrap();
        let switch = |stash| Request::SwitchBranch {
            thread_id: ThreadId("t1".into()),
            to: SwitchTo::Local("main".into()),
            stash,
        };
        assert_eq!(ask.req, switch(false));
        let file = DirtyFile {
            path: "a.rs".into(),
            status: DirtyStatus::Modified,
            staged: false,
        };
        let thread = Some(ThreadId("t2".into()));
        let blocked = SyncOutcome::Blocked(vec![InTheWay { file, thread }]);
        ask.reply.try_send(Ok(Response::Sync(blocked))).unwrap();
        cx.run_until_parked();
        app.update_in(cx, |app, window, cx| {
            let (act, files) = app.branch_menu.blocked.clone().unwrap();
            assert_eq!((act.clone(), files.len()), (Act::Switch(to), 1));
            app.render_branch_menu(window, cx);
            app.sync_branch(id, act, true, window, cx);
        });
        let ask = sent.try_recv().unwrap();
        assert_eq!(ask.req, switch(true));
        ask.reply
            .try_send(Ok(Response::Sync(SyncOutcome::Done)))
            .unwrap();
        cx.run_until_parked();
        app.update(cx, |app, _| {
            assert!(app.branch_menu.open.is_none() && app.branch_menu.blocked.is_none());
        });
    }

    #[gpui_kit::test]
    fn stashes_of_sub_threads_are_asked_about_too(cx: &mut TestAppContext) {
        let (app, cx) = drawn::app(cx);
        app.update(cx, |app, cx| {
            app.threads = vec![working(1), working(2), working(3)];
            app.threads[1].parent_id = Some(ThreadId("t1".into()));
            app.stashes = vec![stash("child", "t2", None), stash("other", "t3", None)];
            let doomed = app.doomed_stashes(Ok(&ThreadId("t1".into())));
            assert_eq!(doomed.len(), 1);
            assert_eq!(doomed[0].id, "child");
            let view = FateView::new(&doomed, cx).unwrap();
            assert_eq!(view.read(cx).fate, StashFate::KeepAsBranch);
            assert!(FateView::new(&[], cx).is_none());
            let all = app.doomed_stashes(Err(&ProjectId("p".into())));
            assert_eq!(all.len(), 2);
            // A sub-thread can work in another project.
            app.threads[1].project_id = ProjectId("q".into());
            app.stashes[0].project_id = ProjectId("q".into());
            let all = app.doomed_stashes(Err(&ProjectId("p".into())));
            assert_eq!(all.len(), 2);
            let all = app.doomed_stashes(Err(&ProjectId("q".into())));
            assert_eq!(all.len(), 1);
        });
    }
}
