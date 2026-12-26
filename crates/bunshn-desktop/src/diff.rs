//! Diff panel (right dock), turn list, per-file revert and rewind, plus the pieces the timeline
//! and the details panel show about a turn's changes.

use std::collections::HashSet;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;

use bunshn_protocol::{
    ChildReport, DiffLineKind, DiffScope, FileDiff, FileStatus, Request, Response, ThreadId,
    ThreadStatus, TurnId, TurnInfo,
};
use gpui_kit::component::{
    Disableable as _, Selectable as _, Sizable as _, Size, WindowExt as _,
    button::{Button, ButtonGroup, ButtonVariant, ButtonVariants as _},
    searchable_list::SearchableVec,
    select::Select,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::cards::glyph;
use crate::composer::Opt;
use crate::files::in_folder;
use crate::image_gallery::MessageCache;
use crate::picker::leaf;

use crate::settings::PanelTab;
use crate::sidebar::icon;
use crate::theme::{self, palette};

/// What the diff panel shows and has fetched.
pub struct DiffPanel {
    /// "All changes" instead of "This turn".
    pub all: bool,
    /// A turn picked by hand (or from the timeline); `None` follows the latest live turn.
    pub picked: Option<TurnId>,
    pub files: Vec<FileDiff>,
    /// The scope `files` was fetched for; used by revert.
    pub scope: Option<DiffScope>,
    pub loading: bool,
    pub error: Option<String>,
    pub selected: usize,
    /// The file to go to once the diff is here.
    pub go_to: Option<String>,
    /// Paths of collapsed file sections.
    pub collapsed: HashSet<String>,
    /// Files restored since the panel was last re-scoped.
    pub reverted: HashSet<String>,
    /// The flattened sections; only the rows on screen are built (`list`).
    rows: Vec<Row>,
    pub list: ListState,
    /// Bumped per fetch so a stale reply is dropped.
    generation: u64,
}

/// One row of the virtualised diff body: indices into `files`, its hunks and their lines.
#[derive(Clone, Copy)]
enum Row {
    File(usize),
    Note(&'static str),
    Hunk(usize, usize),
    Line(usize, usize, usize),
    Split(usize, usize, Option<usize>, Option<usize>),
}

impl DiffPanel {
    pub fn new() -> Self {
        Self {
            all: false,
            picked: None,
            files: Vec::new(),
            scope: None,
            loading: false,
            error: None,
            selected: 0,
            go_to: None,
            collapsed: HashSet::new(),
            reverted: HashSet::new(),
            rows: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(600.)),
            generation: 0,
        }
    }

    /// Forget everything fetched (a different thread was opened).
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Rebuild the rows after `files`, `collapsed` or the view changed, keeping the scroll place.
    pub fn layout(&mut self, split: bool) {
        let top = self.list.logical_scroll_top();
        let mut rows = Vec::new();
        for (i, f) in self.files.iter().enumerate() {
            rows.push(Row::File(i));
            if self.collapsed.contains(&f.path) {
                continue;
            }
            if f.binary {
                rows.push(Row::Note("Binary file"));
            }
            for (j, h) in f.hunks.iter().enumerate() {
                rows.push(Row::Hunk(i, j));
                if split {
                    rows.extend(
                        split_rows(&h.lines)
                            .into_iter()
                            .map(|(l, r)| Row::Split(i, j, l, r)),
                    );
                } else {
                    rows.extend((0..h.lines.len()).map(|k| Row::Line(i, j, k)));
                }
            }
            if f.truncated {
                rows.push(Row::Note("Diff truncated"));
            }
        }
        self.list.reset(rows.len());
        self.rows = rows;
        self.list.scroll_to(top);
    }

    /// Scroll so file `i`'s header is at the top.
    fn scroll_to_file(&self, i: usize) {
        if let Some(ix) = self
            .rows
            .iter()
            .position(|r| matches!(r, Row::File(f) if *f == i))
        {
            self.list.scroll_to(ListOffset {
                item_ix: ix,
                offset_in_item: px(0.),
            });
        }
    }
}

/// The latest turn's changes, for the details panel (hunks dropped).
pub struct Latest {
    pub thread_id: ThreadId,
    pub turn: TurnInfo,
    pub files: Vec<FileDiff>,
}

fn turn_label(turns: &[TurnInfo], id: &TurnId) -> Option<String> {
    turns
        .iter()
        .position(|t| &t.turn_id == id)
        .map(|i| format!("Turn {}", i + 1))
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn status_letter(s: FileStatus) -> &'static str {
    match s {
        FileStatus::Added => "A",
        FileStatus::Modified => "M",
        FileStatus::Deleted => "D",
        FileStatus::Renamed => "R",
    }
}

/// A file in one of the project's other `folders` begins with that folder's name.
fn shown_path(f: &FileDiff, folders: &[String]) -> String {
    let short = |path: &str| match in_folder(folders, path) {
        Some((folder, rest)) => format!("{}/{rest}", leaf(folder)),
        None => path.to_owned(),
    };
    match &f.old_path {
        Some(old) if f.status == FileStatus::Renamed => {
            format!("{} → {}", short(old), short(&f.path))
        }
        _ => short(&f.path),
    }
}

/// The name of a folder above its files, as high as one of them.
fn folder_row(name: SharedString, pal: &theme::Palette) -> Div {
    let row = div()
        .flex()
        .items_center()
        .h(px(30.))
        .px(px(8.))
        .text_size(px(crate::theme::text::SM))
        .font_weight(FontWeight::MEDIUM)
        .text_color(pal.muted_fg)
        .child(name);
    div().w_full().pb(px(2.)).child(row)
}

fn reverted_tag(pal: &theme::Palette) -> Div {
    div()
        .flex_none()
        .px(px(6.))
        .h(px(18.))
        .flex()
        .items_center()
        .rounded(px(4.))
        .border_1()
        .border_color(pal.input)
        .text_size(px(crate::theme::text::XS))
        .font_weight(FontWeight::MEDIUM)
        .text_color(pal.muted_fg)
        .child("Reverted")
}

fn counts(pal: &theme::Palette, add: u32, del: u32, size: f32) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.))
        .font_family(theme::mono())
        .text_size(px(size))
        .child(div().text_color(pal.success_fg).child(format!("+{add}")))
        .child(
            div()
                .text_color(pal.error_fg)
                .child(format!("\u{2212}{del}")),
        )
}

fn badge(pal: &theme::Palette, s: FileStatus) -> Div {
    let tone = match s {
        FileStatus::Added => pal.success_fg,
        FileStatus::Modified => pal.primary,
        FileStatus::Deleted => pal.error_fg,
        FileStatus::Renamed => pal.warning_fg,
    };
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(18.))
        .rounded(px(9.))
        .bg(tone.opacity(0.18))
        .text_color(tone)
        .text_size(px(crate::theme::text::XS))
        .font_weight(FontWeight::SEMIBOLD)
        .child(status_letter(s))
}

impl BunshnApp {
    // ---- turns ------------------------------------------------------------------------------

    /// The turn "This turn" shows: the picked one, else the latest live turn with a checkpoint.
    pub(crate) fn diff_turn(&self) -> Option<&TurnInfo> {
        match &self.diff.picked {
            Some(id) => self.turns.iter().find(|t| &t.turn_id == id),
            None => self
                .turns
                .iter()
                .rev()
                .find(|t| t.has_checkpoint && !t.reverted),
        }
    }

    fn diff_scope(&self) -> Option<DiffScope> {
        if self.diff.all {
            self.turns
                .iter()
                .any(|t| t.has_checkpoint && !t.reverted)
                .then_some(DiffScope::Thread)
        } else {
            self.diff_turn()
                .filter(|t| t.has_checkpoint)
                .map(|t| DiffScope::Turn(t.turn_id.clone()))
        }
    }

    pub(crate) fn idle(&self) -> bool {
        self.selected_thread()
            .is_some_and(|t| t.status == ThreadStatus::Idle)
    }

    /// Fetch the selected thread's turns, then refresh whatever depends on them.
    pub(crate) fn fetch_turns(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        self.request_in(
            Request::GetTurns {
                thread_id: id.clone(),
            },
            window,
            cx,
            move |app, reply, window, cx| {
                if app.selected.as_ref() != Some(&id) {
                    return;
                }
                if let Some(Ok(Response::Turns(t))) = reply {
                    app.turns = t;
                    app.sync_turn_sel(window, cx);
                    app.refresh_diff(cx);
                    app.refresh_latest(cx);
                    if let Some(place) = app.offers.at_end.take() {
                        app.agent_shows(&id, place, window, cx);
                    }
                    cx.notify();
                }
            },
        );
    }

    /// Fill the turn select with the turns that have a checkpoint.
    pub(crate) fn sync_turn_sel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items: Vec<Opt> = self
            .turns
            .iter()
            .enumerate()
            .filter(|(_, t)| t.has_checkpoint)
            .map(|(i, _)| Opt::new(format!("Turn {}", i + 1)))
            .collect();
        let cur = self
            .diff_turn()
            .and_then(|t| turn_label(&self.turns, &t.turn_id))
            .map(SharedString::from);
        self.turn_sel.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(items), window, cx);
            if let Some(c) = &cur {
                s.set_selected_value(c, window, cx);
            }
        });
    }

    /// A turn picked in the select, by its "Turn N" label.
    pub(crate) fn pick_turn(&mut self, label: &str, cx: &mut Context<Self>) {
        let ix = label
            .strip_prefix("Turn ")
            .and_then(|n| n.parse::<usize>().ok())
            .and_then(|n| n.checked_sub(1));
        if let Some(t) = ix.and_then(|i| self.turns.get(i)) {
            self.diff.picked = Some(t.turn_id.clone());
            self.diff.all = false;
            self.diff.reverted.clear();
            self.refresh_diff(cx);
            cx.notify();
        }
    }

    // ---- the tab --------------------------------------------------------------------------

    pub(crate) fn toggle_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.diff_open() {
            self.settings.details_open = false;
            self.save_settings();
            cx.notify();
        } else {
            self.pick_tab(PanelTab::Diff, window, cx);
        }
    }

    /// Open the panel on one turn ("View diff" in the timeline).
    pub(crate) fn open_diff_turn(
        &mut self,
        turn: Option<TurnId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.diff.all = false;
        self.diff.reverted.clear();
        self.diff.picked = turn;
        self.set_panel_tab(PanelTab::Diff, window, cx);
    }

    pub(crate) fn set_diff_all(&mut self, all: bool, cx: &mut Context<Self>) {
        if self.diff.all != all {
            self.diff.all = all;
            self.diff.reverted.clear();
            self.refresh_diff(cx);
            cx.notify();
        }
    }

    /// Fetch the diff of the current scope (no-op while the panel is closed).
    pub(crate) fn refresh_diff(&mut self, cx: &mut Context<Self>) {
        if !self.diff_open() {
            return;
        }
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        self.diff.generation += 1;
        let generation = self.diff.generation;
        let Some(scope) = self.diff_scope() else {
            self.diff.files.clear();
            self.diff.layout(self.settings.diff_split);
            self.diff.scope = None;
            self.diff.loading = false;
            self.diff.error = None;
            return;
        };
        self.diff.loading = true;
        self.request(
            Request::GetDiff {
                thread_id: thread_id.clone(),
                scope: scope.clone(),
            },
            cx,
            move |app, reply, cx| {
                if app.diff.generation != generation || app.selected.as_ref() != Some(&thread_id) {
                    return;
                }
                app.diff.loading = false;
                match reply {
                    Some(Ok(Response::Diff(files))) => {
                        app.diff.selected = app.diff.selected.min(files.len().saturating_sub(1));
                        app.diff.files = files;
                        app.diff.scope = Some(scope);
                        app.diff.error = None;
                    }
                    Some(Ok(_)) | None => {}
                    Some(Err(e)) => {
                        app.diff.files.clear();
                        app.diff.error = Some(e);
                    }
                }
                let go_to = app.diff.go_to.take();
                if let Some(path) = &go_to {
                    app.diff.collapsed.remove(path);
                }
                app.diff.layout(app.settings.diff_split);
                let mut files = app.diff.files.iter();
                if let Some(ix) = files.position(|f| Some(&f.path) == go_to.as_ref()) {
                    app.diff.selected = ix;
                    app.diff.scroll_to_file(ix);
                }
                cx.notify();
            },
        );
    }

    /// Keep the details panel's "Changes this turn" block current.
    pub(crate) fn refresh_latest(&mut self, cx: &mut Context<Self>) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        let turn = self
            .turns
            .last()
            .filter(|t| t.has_checkpoint && !t.reverted && t.files_changed > 0)
            .cloned();
        let Some(turn) = turn else {
            self.latest = None;
            return;
        };
        if !self.settings.details_open {
            return;
        }
        if self
            .latest
            .as_ref()
            .is_some_and(|l| l.thread_id == thread_id && l.turn == turn)
        {
            return;
        }
        self.request(
            Request::GetDiff {
                thread_id: thread_id.clone(),
                scope: DiffScope::Turn(turn.turn_id.clone()),
            },
            cx,
            move |app, reply, cx| {
                if app.selected.as_ref() != Some(&thread_id) {
                    return;
                }
                if let Some(Ok(Response::Diff(mut files))) = reply {
                    for f in &mut files {
                        f.hunks.clear();
                    }
                    app.latest = Some(Latest {
                        thread_id,
                        turn,
                        files,
                    });
                    cx.notify();
                }
            },
        );
    }

    /// Restore the selected file (both paths of a rename), one request at a time.
    fn revert_selected(&mut self, cx: &mut Context<Self>) {
        let (Some(f), Some(scope), Some(thread_id)) = (
            self.diff.files.get(self.diff.selected),
            self.diff.scope.clone(),
            self.selected.clone(),
        ) else {
            return;
        };
        let mut paths = vec![f.path.clone()];
        paths.extend(f.old_path.clone());
        self.revert_paths(thread_id, scope, paths, cx);
    }

    fn revert_paths(
        &mut self,
        thread_id: ThreadId,
        scope: DiffScope,
        mut paths: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = paths.pop() else {
            return;
        };
        self.request(
            Request::RevertFile {
                thread_id: thread_id.clone(),
                scope: scope.clone(),
                path,
            },
            cx,
            move |app, reply, cx| match reply {
                Some(Ok(_)) => app.revert_paths(thread_id, scope, paths, cx),
                Some(Err(e)) => {
                    app.error = Some(e);
                    cx.notify();
                }
                None => {}
            },
        );
    }

    /// Ask before rewinding. With `edit`, the prompt goes into the composer afterwards.
    pub(crate) fn confirm_rewind(
        &mut self,
        turn_id: TurnId,
        edit: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let app = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, turn_id, edit) = (app.clone(), turn_id.clone(), edit.clone());
            alert
                .title("Rewind workspace to before this turn?")
                .description(
                    "Files changed in this and later turns are restored. The conversation continues.",
                )
                .confirm()
                .ok_text("Rewind")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Cancel")
                .on_ok(move |_, window, cx| {
                    let (turn_id, edit) = (turn_id.clone(), edit.clone());
                    app.update(cx, |app, cx| app.rewind(turn_id, edit, window, cx));
                    true
                })
        });
    }

    fn rewind(
        &mut self,
        turn_id: TurnId,
        edit: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        let id = thread_id.clone();
        self.request_in(
            Request::RewindToTurn { thread_id, turn_id },
            window,
            cx,
            move |app, reply, window, cx| {
                match reply {
                    Some(Err(e)) => app.error = Some(e),
                    Some(Ok(_)) => {
                        if let Some(text) = edit {
                            app.restore(crate::unsent::message(id, text), window, cx);
                            app.input.update(cx, |i, cx| i.focus(window, cx));
                        }
                    }
                    None => {}
                }
                cx.notify();
            },
        );
    }

    // ---- rendering --------------------------------------------------------------------------

    /// The Diff tab's toolbar: scope and turn on the left, view toggles on the right.
    fn render_diff_actions(&self, cx: &mut Context<Self>) -> (AnyElement, AnyElement) {
        let app = cx.entity();
        let all = self.diff.all;
        let live_turns = self.turns.iter().filter(|t| t.has_checkpoint).count();
        let seg = ButtonGroup::new("diff-scope")
            .small()
            .child(Button::new("scope-turn").label("This turn").selected(!all))
            .child(Button::new("scope-all").label("All changes").selected(all))
            .on_click({
                let app = app.clone();
                move |ix, _, cx| {
                    let all = ix.contains(&1);
                    app.update(cx, |a, cx| a.set_diff_all(all, cx));
                }
            });
        let left =
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(seg)
                .when(!all && live_turns > 1, |d| {
                    d.child(
                        div()
                            .w(px(104.))
                            .child(Select::new(&self.turn_sel).small().menu_width(px(140.))),
                    )
                });
        let right = div()
            .flex()
            .items_center()
            .child(self.render_wrap_toggle(cx).mr(px(6.)))
            .child(
                Button::new("diff-unified")
                    .icon(icon("rows-3"))
                    .ghost()
                    .small()
                    .selected(!self.settings.diff_split)
                    .tooltip("Unified view")
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.settings.diff_split = false;
                        app.diff.layout(false);
                        app.save_settings();
                        cx.notify();
                    })),
            )
            .child(
                Button::new("diff-split-btn")
                    .icon(icon("columns-2"))
                    .ghost()
                    .small()
                    .selected(self.settings.diff_split)
                    .tooltip("Split view")
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.settings.diff_split = true;
                        app.diff.layout(true);
                        app.save_settings();
                        cx.notify();
                    })),
            )
            .child(
                Button::new("diff-collapse")
                    .icon(icon("chevrons-down-up"))
                    .ghost()
                    .small()
                    .tooltip("Collapse all")
                    .on_click(cx.listener(|app, _, _, cx| {
                        let paths: Vec<String> =
                            app.diff.files.iter().map(|f| f.path.clone()).collect();
                        let all_closed = paths.iter().all(|p| app.diff.collapsed.contains(p));
                        if all_closed {
                            app.diff.collapsed.clear();
                        } else {
                            app.diff.collapsed.extend(paths);
                        }
                        app.diff.layout(app.settings.diff_split);
                        cx.notify();
                    })),
            );
        (left.into_any_element(), right.into_any_element())
    }

    /// The Diff tab: file list, per-file sections and the revert / rewind footer.
    pub(crate) fn render_diff_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let all = self.diff.all;

        let body: AnyElement = if self.diff.files.is_empty() {
            self.render_diff_empty(&pal)
        } else {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(self.render_file_list(&pal, cx))
                .child(self.render_sections(cx))
                .into_any_element()
        };

        let viewed = self.diff_turn();
        let can_revert = self.idle()
            && self
                .diff
                .files
                .get(self.diff.selected)
                .is_some_and(|f| !self.diff.reverted.contains(&f.path));
        let can_rewind =
            self.idle() && !all && viewed.is_some_and(|t| t.has_checkpoint && !t.reverted);
        let rewind_turn = viewed.map(|t| t.turn_id.clone());
        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .flex_wrap()
            .flex_none()
            .min_h(px(52.))
            .px_4()
            .py_2()
            .border_t_1()
            .border_color(pal.border)
            .child(
                div()
                    .text_size(px(crate::theme::text::SM))
                    .text_color(pal.muted_fg)
                    .child(if self.diff.files.is_empty() {
                        "0 files".to_owned()
                    } else {
                        format!(
                            "{} of {} files",
                            self.diff.selected + 1,
                            self.diff.files.len()
                        )
                    }),
            )
            .child(div().flex_1())
            .child(
                Button::new("revert-file")
                    .outline()
                    .icon(icon("undo-2"))
                    .label("Revert file")
                    .disabled(!can_revert)
                    .on_click(cx.listener(|app, _, _, cx| app.revert_selected(cx))),
            )
            .when(!all, |d| {
                d.child(
                    Button::new("rewind-turn")
                        .outline()
                        .icon(icon("rotate-ccw"))
                        .label("Rewind to this turn")
                        .disabled(!can_rewind)
                        .on_click(cx.listener(move |app, _, window, cx| {
                            if let Some(id) = rewind_turn.clone() {
                                app.confirm_rewind(id, None, window, cx);
                            }
                        })),
                )
            });

        let (left, right) = self.render_diff_actions(cx);
        let toolbar = crate::panel::toolbar(&pal)
            .child(left)
            .child(div().flex_1())
            .child(right);
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(pal.background)
            .child(toolbar)
            .child(body)
            .child(footer)
            .into_any_element()
    }

    fn render_diff_empty(&self, pal: &theme::Palette) -> AnyElement {
        let (glyph, text) = if self.diff.loading {
            ("loader", "Loading…".to_owned())
        } else if let Some(e) = &self.diff.error {
            ("circle-alert", e.clone())
        } else if self.diff.all {
            ("file-diff", "No changes yet".to_owned())
        } else if let Some(t) = self.diff_turn() {
            if t.has_checkpoint {
                ("file-diff", "No changes in this turn".to_owned())
            } else {
                (
                    "triangle-alert",
                    "Checkpoints unavailable for this turn".to_owned(),
                )
            }
        } else if self.turns.last().is_some_and(|t| !t.has_checkpoint) {
            (
                "triangle-alert",
                "Checkpoints unavailable for this turn".to_owned(),
            )
        } else if self.turns.is_empty() {
            ("file-diff", "No changes yet".to_owned())
        } else {
            ("file-diff", "No changes in this turn".to_owned())
        };
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .text_color(pal.muted_fg)
            .child(icon(glyph).with_size(Size::Size(px(crate::theme::glyph::XL))))
            .child(div().text_size(px(crate::theme::text::MD)).child(text))
            .into_any_element()
    }

    /// Only the rows on screen are built: a turn can change thousands of files.
    fn render_file_list(&self, pal: &theme::Palette, cx: &mut Context<Self>) -> AnyElement {
        // With changes in several folders, the name of each stands above its files.
        let folders = self.thread_folders();
        let of = |f: &FileDiff| in_folder(&folders, &f.path).map(|(folder, _)| folder.to_owned());
        let several = self.diff.files.iter().any(|f| of(f).is_some());
        let mut rows = Vec::new();
        let mut last = None;
        for (i, f) in self.diff.files.iter().enumerate() {
            let folder = of(f);
            if several && last.as_ref() != Some(&folder) {
                let name = folder.clone().unwrap_or_else(|| self.thread_root());
                rows.push(Err(SharedString::from(leaf(&name).to_owned())));
                last = Some(folder);
            }
            rows.push(Ok(i));
        }
        uniform_list(
            "diff-files",
            rows.len(),
            cx.processor(move |app: &mut Self, range: Range<usize>, _, cx| {
                let row = |r: &Result<usize, SharedString>| match r {
                    Ok(i) => app.render_file_row(*i, &folders, cx),
                    Err(name) => folder_row(name.clone(), &palette(cx)),
                };
                rows[range].iter().map(row).collect()
            }),
        )
        .with_sizing_behavior(ListSizingBehavior::Infer)
        .flex_none()
        .max_h(px(160.))
        .p(px(8.))
        .border_b_1()
        .border_color(pal.border)
        .into_any_element()
    }

    fn render_file_row(&self, i: usize, folders: &[String], cx: &mut Context<Self>) -> Div {
        let pal = palette(cx);
        let Some(f) = self.diff.files.get(i) else {
            return div();
        };
        let selected = i == self.diff.selected;
        let row = div()
            .id(("diff-file", i))
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(30.))
            .px(px(8.))
            .rounded(px(6.))
            .cursor_pointer()
            .text_size(px(crate::theme::text::SM))
            .when(selected, |d| d.bg(pal.accent.opacity(0.7)))
            .hover(|s| s.bg(pal.accent.opacity(0.5)))
            .on_click(cx.listener(move |app, _, _, cx| {
                app.diff.selected = i;
                // Open the section if it was collapsed, then bring it into view.
                if let Some(f) = app.diff.files.get(i)
                    && app.diff.collapsed.remove(&f.path)
                {
                    app.diff.layout(app.settings.diff_split);
                }
                app.diff.scroll_to_file(i);
                cx.notify();
            }))
            .child(
                icon("file-diff")
                    .with_size(Size::Size(px(crate::theme::glyph::MD)))
                    .text_color(pal.muted_fg),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::mono())
                    // Its folder stands above it.
                    .child(match in_folder(folders, &f.path) {
                        Some((_, rest)) if f.old_path.is_none() => rest.to_owned(),
                        _ => shown_path(f, folders),
                    }),
            )
            .when(self.diff.reverted.contains(&f.path), |d| {
                d.child(reverted_tag(&pal))
            })
            .child(counts(&pal, f.additions, f.deletions, 12.))
            .child(badge(&pal, f.status));
        div().w_full().pb(px(2.)).child(row)
    }

    fn render_sections(&self, cx: &mut Context<Self>) -> AnyElement {
        list(
            self.diff.list.clone(),
            // In a block, so a row is as wide as the tab and not as its text.
            cx.processor(|app: &mut Self, ix: usize, _, cx| {
                div().child(app.render_diff_row(ix, cx)).into_any_element()
            }),
        )
        .flex_1()
        .min_h_0()
        .into_any_element()
    }

    fn render_diff_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let Some(&row) = self.diff.rows.get(ix) else {
            return div().into_any_element();
        };
        let hunk = |i: usize, j: usize| self.diff.files.get(i).and_then(|f| f.hunks.get(j));
        let wrap = self.settings.wrap_code;
        match row {
            Row::File(i) => match self.diff.files.get(i) {
                Some(f) => self.render_file_header(i, f, &pal, cx),
                None => div().into_any_element(),
            },
            Row::Note(text) => div()
                .px_4()
                .py(px(10.))
                .text_size(px(crate::theme::text::SM))
                .text_color(pal.muted_fg)
                .child(text)
                .into_any_element(),
            Row::Hunk(i, j) => match hunk(i, j) {
                Some(h) => div()
                    .px_4()
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .font_family(theme::mono())
                    .text_size(px(crate::theme::text::SM))
                    .bg(pal.code_bg)
                    .text_color(pal.muted_fg)
                    .child(h.header.clone())
                    .into_any_element(),
                None => div().into_any_element(),
            },
            Row::Line(i, j, k) => match hunk(i, j).and_then(|h| h.lines.get(k)) {
                Some(l) => render_line(l, wrap, &pal).into_any_element(),
                None => div().into_any_element(),
            },
            Row::Split(i, j, l, r) => match hunk(i, j) {
                Some(h) => {
                    let get = |k: Option<usize>| k.and_then(|k| h.lines.get(k));
                    render_split_line(get(l), get(r), wrap, &pal).into_any_element()
                }
                None => div().into_any_element(),
            },
        }
    }

    fn render_file_header(
        &self,
        i: usize,
        f: &FileDiff,
        pal: &theme::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = !self.diff.collapsed.contains(&f.path);
        let path = f.path.clone();
        div()
            .id(("diff-sec", i))
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(40.))
            .px_4()
            .cursor_pointer()
            .bg(pal.background)
            .border_b_1()
            .border_color(pal.border)
            .on_click(cx.listener(move |app, _, _, cx| {
                app.diff.selected = i;
                if !app.diff.collapsed.remove(&path) {
                    app.diff.collapsed.insert(path.clone());
                }
                app.diff.layout(app.settings.diff_split);
                cx.notify();
            }))
            .child(
                icon(if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                })
                .with_size(Size::Size(px(crate::theme::glyph::MD)))
                .text_color(pal.muted_fg),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::mono())
                    .text_size(px(crate::theme::text::SM))
                    .child(shown_path(f, &self.thread_folders())),
            )
            .child(badge(pal, f.status))
            .when(self.diff.reverted.contains(&f.path), |d| {
                d.child(reverted_tag(pal))
            })
            .child(div().flex_1())
            .child(counts(pal, f.additions, f.deletions, 12.))
            .into_any_element()
    }

    // ---- timeline and details pieces --------------------------------------------------------

    /// "Changed N files +A −D · View diff" under a finished turn.
    pub(crate) fn render_changed_row(&self, t: &TurnInfo, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let id = t.turn_id.clone();
        div()
            .id(SharedString::from(format!("changed-{}", t.turn_id.0)))
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(26.))
            .text_size(px(crate::theme::text::SM))
            .text_color(pal.muted_fg)
            .child(icon("file-diff").with_size(Size::Size(px(crate::theme::glyph::MD))))
            .child(format!(
                "Changed {} file{}",
                t.files_changed,
                if t.files_changed == 1 { "" } else { "s" }
            ))
            .child(counts(&pal, t.additions, t.deletions, 12.))
            .child("·")
            .child(
                div()
                    .id(SharedString::from(format!("viewdiff-{}", t.turn_id.0)))
                    .cursor_pointer()
                    .text_color(pal.primary)
                    .hover(|s| s.underline())
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.open_diff_turn(Some(id.clone()), window, cx)
                    }))
                    .child("View diff"),
            )
            .into_any_element()
    }

    /// A sub-thread's report, which came as a prompt: one line that opens to its reply.
    /// `state` names its fold.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_report(
        &self,
        state: String,
        report: ChildReport<'_>,
        prepared: &MessageCache,
        at: i64,
        reverted: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let group = SharedString::from(state.clone());
        let open = self.tl.group_open.get(&state).copied().unwrap_or(false);
        let toggle = state.clone();
        let folds = report.reply.is_some();
        let kid = self.threads.iter().find(|t| t.id.0 == report.id);
        let header = div()
            .id(SharedString::from(state.clone()))
            .group(group.clone())
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(22.))
            .text_size(px(crate::theme::text::SM))
            .text_color(pal.muted_fg)
            .when(folds, |d| {
                d.cursor_pointer()
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.tl.group_open.insert(toggle.clone(), !open);
                        cx.notify();
                    }))
                    .child(glyph(
                        if open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        theme::glyph::MD,
                        pal.muted_fg,
                    ))
            })
            .child(if report.ok {
                glyph("circle-check", theme::glyph::MD, pal.success_fg)
            } else {
                glyph("circle-x", theme::glyph::MD, pal.error_fg)
            })
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(report.heading()),
            )
            .children(kid.map(|t| {
                let go = t.id.clone();
                Button::new(SharedString::from(format!("{state}-open")))
                    .ghost()
                    .xsmall()
                    .icon(icon("maximize-2"))
                    .tooltip("Open sub-thread")
                    .on_click(cx.listener(move |app, _, window, cx| {
                        cx.stop_propagation();
                        app.open_thread(go.clone(), window, cx)
                    }))
            }))
            .child(div().flex_1())
            .when(reverted, |d| d.child(reverted_tag(&pal)))
            .when(self.settings.show_timestamps, |d| {
                d.child(crate::timeline::hover_time(at, group, &pal))
            });
        let body = report.reply.filter(|_| open).map(|body| {
            let workspace = self.image_workspace().map(Rc::<Path>::from);
            let message = prepared.prepare(body, workspace.as_ref(), false);
            div().pl(px(20.)).child(self.rich_text(
                format!("{state}-body"),
                message.markdown(body),
                &pal,
                cx,
            ))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(header)
            .children(body)
            .into_any_element()
    }

    /// A message that steered a running turn: there is nothing to edit or fork from.
    pub(crate) fn render_steered_msg(
        &self,
        ix: usize,
        text: &str,
        at: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.user_bubble(ix, text, at, false, Vec::new(), cx)
    }

    /// The `n`-th user message with its "Edit from here" and "Fork from here" actions and,
    /// for a reverted turn, a tag.
    pub(crate) fn render_user_msg(
        &self,
        ix: usize,
        n: u32,
        text: &str,
        at: i64,
        turn: Option<&TurnInfo>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reverted = turn.is_some_and(|t| t.reverted);
        let can_edit = turn.is_some_and(|t| t.has_checkpoint && !t.reverted) && self.idle();
        let edit = turn.filter(|_| can_edit).map(|t| {
            let id = t.turn_id.clone();
            let prompt = text.to_owned();
            Button::new(("edit-from", ix))
                .ghost()
                .xsmall()
                .icon(icon("pencil"))
                .tooltip("Edit from here")
                .on_click(cx.listener(move |app, _, window, cx| {
                    app.confirm_rewind(id.clone(), Some(prompt.clone()), window, cx)
                }))
        });
        // A new thread with the conversation before this message, and this prompt to edit.
        let fork = self.idle().then(|| {
            let prompt = text.to_owned();
            Button::new(("fork-from", ix))
                .ghost()
                .xsmall()
                .icon(icon("git-fork"))
                .tooltip("Fork from here")
                .on_click(cx.listener(move |app, _, window, cx| {
                    app.fork_draft(Some(n), Some(prompt.clone()), window, cx)
                }))
        });
        let actions = edit.into_iter().chain(fork).collect();
        self.user_bubble(ix, text, at, reverted, actions, cx)
    }

    fn user_bubble(
        &self,
        ix: usize,
        text: &str,
        at: i64,
        reverted: bool,
        actions: Vec<Button>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let group = SharedString::from(format!("umsg-{ix}"));
        let time = self
            .settings
            .show_timestamps
            .then(|| crate::timeline::hover_time(at, group.clone(), &pal));
        let (files, said) = bunshn_protocol::split_attachments(text);
        let line = div()
            .group(group.clone())
            .flex()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .when(reverted, |d| d.child(reverted_tag(&pal)))
            .children(time)
            .children(actions.into_iter().map(|b| {
                div()
                    .opacity(0.)
                    .group_hover(group.clone(), |s| s.opacity(1.))
                    .child(b)
            }))
            .when(!said.is_empty(), |d| {
                d.child(
                    div()
                        .max_w(relative(0.85))
                        .px(px(14.))
                        .py(px(10.))
                        .rounded(px(16.))
                        .bg(pal.message_surface)
                        .child(said.to_string()),
                )
            });
        if files.is_empty() {
            return line.into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(self.render_sent_files(&files, cx))
            .child(line)
            .into_any_element()
    }

    /// The latest turn's changes for the Context tab's Changes card: up to 5 files and a "View diff" button.
    pub(crate) fn render_changes_block(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pal = palette(cx);
        let latest = self
            .latest
            .as_ref()
            .filter(|l| Some(&l.thread_id) == self.selected.as_ref())?;
        let turn_id = latest.turn.turn_id.clone();
        let folders = self.thread_folders();
        let rows = latest.files.iter().take(5).map(|f| {
            let full = shown_path(f, &folders);
            let mut name = basename(&f.path);
            // Files of one name are told apart by their folder.
            if latest
                .files
                .iter()
                .filter(|o| basename(&o.path) == name)
                .count()
                > 1
            {
                name = &full;
            }
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(24.))
                .text_size(px(crate::theme::text::SM))
                .child(
                    icon("file-diff")
                        .with_size(Size::Size(px(crate::theme::glyph::MD)))
                        .text_color(pal.muted_fg),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(theme::mono())
                        .child(name.to_owned()),
                )
                .child(counts(&pal, f.additions, f.deletions, 12.))
        });
        let more = latest.files.len().saturating_sub(5);
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .children(rows)
                .when(more > 0, |d| {
                    d.child(
                        div()
                            .text_size(px(crate::theme::text::SM))
                            .text_color(pal.muted_fg)
                            .child(format!("+ {more} more")),
                    )
                })
                .child(
                    Button::new("details-view-diff")
                        .outline()
                        .icon(icon("diff"))
                        .label("View diff")
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.open_diff_turn(Some(turn_id.clone()), window, cx)
                        })),
                )
                .into_any_element(),
        )
    }
}

/// A line as it is drawn, cut where nobody reads on: past the widest screen, or after pages of
/// one wrapped line. A line of a minified file can be megabytes.
fn drawn(text: &str, wrap: bool) -> String {
    let most = if wrap { 20_000 } else { 2000 };
    let cut = text.char_indices().nth(most).map(|(i, _)| i);
    let mut s = text[..cut.unwrap_or(text.len())].replace('\t', "    ");
    if cut.is_some() {
        s.push('…');
    } else if s.is_empty() {
        s.push(' ');
    }
    s
}

fn line_text(text: &str, wrap: bool) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .pr(px(8.))
        .when(!wrap, |d| d.whitespace_nowrap().overflow_hidden())
        .child(drawn(text, wrap))
}

/// One unified-view line: both line numbers, the mark, the text.
fn render_line(l: &bunshn_protocol::DiffLine, wrap: bool, pal: &theme::Palette) -> Div {
    let gutter = |n: Option<u32>, bg: Option<Hsla>| {
        div()
            .flex_none()
            .w(px(48.))
            .pr(px(8.))
            .text_right()
            .text_color(pal.muted_fg)
            .when_some(bg, |d, bg| d.bg(bg))
            .child(n.map(|n| n.to_string()).unwrap_or_default())
    };
    let (tint, mark, mark_color) = match l.kind {
        DiffLineKind::Add => (Some(pal.success), "+", pal.success_fg),
        DiffLineKind::Del => (Some(pal.error), "\u{2212}", pal.error_fg),
        DiffLineKind::Context => (None, " ", pal.muted_fg),
    };
    div()
        .flex()
        .line_height(px(20.))
        .overflow_hidden()
        .font_family(theme::mono())
        .text_size(px(crate::theme::text::SM))
        .when_some(tint, |d, c| d.bg(c.opacity(0.13)))
        .child(gutter(l.old_line, tint.map(|c| c.opacity(0.1))))
        .child(gutter(l.new_line, tint.map(|c| c.opacity(0.1))))
        .child(
            div()
                .flex_none()
                .w(px(20.))
                .text_center()
                .text_color(mark_color)
                .child(mark),
        )
        .child(line_text(&l.text, wrap))
}

/// One split-view row: old on the left, new on the right.
fn render_split_line(
    l: Option<&bunshn_protocol::DiffLine>,
    r: Option<&bunshn_protocol::DiffLine>,
    wrap: bool,
    pal: &theme::Palette,
) -> Div {
    let half = |l: Option<&bunshn_protocol::DiffLine>, left: bool| {
        let (tint, n) = match l {
            Some(l) => (
                match l.kind {
                    DiffLineKind::Add => Some(pal.success),
                    DiffLineKind::Del => Some(pal.error),
                    DiffLineKind::Context => None,
                },
                if left { l.old_line } else { l.new_line },
            ),
            // Nothing on this side: a hatched-looking muted cell.
            None => (None, None),
        };
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .when_some(tint, |d, c| d.bg(c.opacity(0.13)))
            .when(l.is_none(), |d| d.bg(pal.code_bg.opacity(0.6)))
            .child(
                div()
                    .flex_none()
                    .w(px(44.))
                    .pr(px(8.))
                    .text_right()
                    .text_color(pal.muted_fg)
                    .when_some(tint, |d, c| d.bg(c.opacity(0.1)))
                    .child(n.map(|n| n.to_string()).unwrap_or_default()),
            )
            .child(line_text(l.map_or("", |l| &l.text), wrap).pl(px(6.)))
    };
    div()
        .flex()
        .w_full()
        .line_height(px(20.))
        .font_family(theme::mono())
        .text_size(px(crate::theme::text::SM))
        .child(half(l, true))
        .child(div().w(px(1.)).bg(pal.border))
        .child(half(r, false))
}

/// Rows for the split view, as indices into `lines`: context on both sides; each run of
/// deletions is paired line by line with the additions that follow it, the shorter side padded
/// with blanks.
pub fn split_rows(lines: &[bunshn_protocol::DiffLine]) -> Vec<(Option<usize>, Option<usize>)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].kind == DiffLineKind::Context {
            out.push((Some(i), Some(i)));
            i += 1;
            continue;
        }
        let dels = i;
        while i < lines.len() && lines[i].kind == DiffLineKind::Del {
            i += 1;
        }
        let (dels, adds) = (dels..i, i);
        while i < lines.len() && lines[i].kind == DiffLineKind::Add {
            i += 1;
        }
        let adds = adds..i;
        for k in 0..dels.len().max(adds.len()) {
            let d = (k < dels.len()).then(|| dels.start + k);
            let a = (k < adds.len()).then(|| adds.start + k);
            out.push((d, a));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[core::prelude::v1::test]
    fn split_rows_pair_deletions_with_additions() {
        use bunshn_protocol::DiffLine;
        let l = |kind, o: Option<u32>, n: Option<u32>, t: &str| DiffLine {
            kind,
            old_line: o,
            new_line: n,
            text: t.into(),
        };
        let lines = vec![
            l(DiffLineKind::Context, Some(1), Some(1), "a"),
            l(DiffLineKind::Del, Some(2), None, "b"),
            l(DiffLineKind::Del, Some(3), None, "c"),
            l(DiffLineKind::Add, None, Some(2), "B"),
            l(DiffLineKind::Add, None, Some(3), "C"),
            l(DiffLineKind::Add, None, Some(4), "D"),
            l(DiffLineKind::Context, Some(4), Some(5), "e"),
        ];
        let rows: Vec<(Option<&str>, Option<&str>)> = super::split_rows(&lines)
            .into_iter()
            .map(|(a, b)| {
                (
                    a.map(|x| lines[x].text.as_str()),
                    b.map(|x| lines[x].text.as_str()),
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                (Some("a"), Some("a")),
                (Some("b"), Some("B")),
                (Some("c"), Some("C")),
                (None, Some("D")),
                (Some("e"), Some("e")),
            ]
        );
    }

    use super::*;

    fn file(path: &str, old: Option<&str>, status: FileStatus) -> FileDiff {
        FileDiff {
            path: path.into(),
            old_path: old.map(Into::into),
            status,
            additions: 0,
            deletions: 0,
            binary: false,
            truncated: false,
            hunks: Vec::new(),
        }
    }

    #[core::prelude::v1::test]
    fn renames_show_both_paths_and_basenames_drop_dirs() {
        let r = file("src/b.rs", Some("src/a.rs"), FileStatus::Renamed);
        assert_eq!(shown_path(&r, &[]), "src/a.rs → src/b.rs");
        let m = file("src/b.rs", None, FileStatus::Modified);
        assert_eq!(shown_path(&m, &[]), "src/b.rs");
        let folders = ["C:/w/web".to_owned()];
        let shown = |path| shown_path(&file(path, None, FileStatus::Added), &folders);
        assert_eq!(shown("C:/w/web/a.css"), "web/a.css");
        assert_eq!(shown("C:/w/website/a.css"), "C:/w/website/a.css");
        assert_eq!(basename("a/b/c.rs"), "c.rs");
    }

    #[core::prelude::v1::test]
    fn a_long_line_is_cut_between_characters() {
        assert_eq!(drawn("\té", false), "    é");
        assert_eq!(drawn("", true), " ");
        let long = "é".repeat(1 << 20);
        assert_eq!(drawn(&long, false), "é".repeat(2000) + "…");
        assert_eq!(drawn(&long, true), "é".repeat(20_000) + "…");
    }
}
