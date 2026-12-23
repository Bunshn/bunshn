//! Files tab: the thread's workspace as a lazy tree (one `ListDir` per opened folder), with
//! uncommitted files marked from git status, and a read-only viewer (gpui-kit `Editor`) that
//! takes the wide dock while a file is open. Supported languages get the server's language
//! diagnostics (squiggles plus a problems strip) and hover.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use bunshn_protocol::{
    CodeSymbol, DirEntry, DirtyStatus, LspDiagnostic, Request, Response, Severity, ThreadId,
};
use gpui_kit::component::{
    Selectable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    highlighter::{Diagnostic, DiagnosticSeverity},
    input::{Editor, EditorState, HoverProvider, Position, Rope},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Hover text without its pictures. The popup draws them by itself, and an SVG in a `data:`
/// address can name a file on another computer (see `diagram::closed`).
fn no_pictures(md: &str) -> String {
    let mut out = md.replace("![", "[");
    // `<image>` counts as `<img>`; `< img` is plain text.
    for (i, _) in out.to_ascii_lowercase().rmatch_indices("<im") {
        out.insert(i + 1, ' ');
    }
    out
}

/// Hover text from the thread's server (`Request::LspHover`).
struct ServerHover {
    cmds: async_channel::Sender<crate::net::Cmd>,
    thread: ThreadId,
    path: String,
    /// The file's diagnostics: gpui-kit shows its own popover over these, and a hover popover
    /// on top of it would overlap, so hover stays quiet inside them.
    diags: Rc<std::cell::RefCell<Vec<LspDiagnostic>>>,
}

impl HoverProvider for ServerHover {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<lsp_types::Hover>>> {
        let s = text.to_string();
        let mut at = offset.min(s.len());
        while !s.is_char_boundary(at) {
            at -= 1;
        }
        let before = &s[..at];
        let line = before.matches('\n').count() as u32;
        let column = before.rsplit('\n').next().unwrap_or("").chars().count() as u32;
        let on_diag = self.diags.borrow().iter().any(|d| {
            (d.line, d.column) <= (line, column) && (line, column) <= (d.end_line, d.end_column)
        });
        if on_diag {
            return Task::ready(Ok(None));
        }
        let (reply, rx) = async_channel::bounded(1);
        let req = Request::LspHover {
            thread_id: self.thread.clone(),
            path: self.path.clone(),
            line,
            column,
        };
        let sent = self.cmds.try_send(crate::net::Cmd { req, reply }).is_ok();
        cx.background_spawn(async move {
            if !sent {
                return Ok(None);
            }
            Ok(match rx.recv().await {
                Ok(Ok(Response::Text(t))) if !t.is_empty() => Some(lsp_types::Hover {
                    contents: lsp_types::HoverContents::Markup(lsp_types::MarkupContent {
                        kind: lsp_types::MarkupKind::Markdown,
                        value: no_pictures(&t),
                    }),
                    range: None,
                }),
                _ => None,
            })
        })
    }
}

fn to_editor(d: &LspDiagnostic) -> Diagnostic {
    let severity = match d.severity {
        Severity::Error => DiagnosticSeverity::Error,
        Severity::Warning => DiagnosticSeverity::Warning,
        Severity::Info => DiagnosticSeverity::Info,
        Severity::Hint => DiagnosticSeverity::Hint,
    };
    let mut out = Diagnostic::new(
        Position::new(d.line, d.column)..Position::new(d.end_line, d.end_column),
        d.message.clone(),
    )
    .with_severity(severity);
    out.source = d.source.clone().map(Into::into);
    out.code = d.code.clone().map(Into::into);
    out
}

use crate::BunshnApp;
use crate::settings::PanelTab;
use crate::sidebar::icon;
use crate::theme::{Palette, palette};

#[derive(Default)]
pub(crate) struct FilesState {
    /// The thread the tree belongs to; another selection reloads it.
    pub(crate) thread: Option<ThreadId>,
    /// Loaded folders by path ("" is the root).
    dirs: HashMap<String, Vec<DirEntry>>,
    open: HashSet<String>,
    error: Option<String>,
    pub(crate) view: Option<Viewing>,
    /// The tree column shows the viewed file's outline instead of the folders.
    outline: bool,
}

pub(crate) struct Viewing {
    path: String,
    size: u64,
    truncated: bool,
    /// `None` while loading or for a binary file.
    editor: Option<Entity<EditorState>>,
    binary: bool,
    error: Option<String>,
    /// Language-server diagnostics; `checking` until they arrive.
    diags: Vec<LspDiagnostic>,
    checking: bool,
    /// Why there are none (no language server installed, or it failed).
    lsp_note: Option<String>,
    /// `diags`, shared with the hover provider.
    hover_diags: Rc<std::cell::RefCell<Vec<LspDiagnostic>>>,
    /// The file's definitions (tree-sitter), for the outline; `None` until they arrive.
    symbols: Option<Result<Vec<CodeSymbol>, String>>,
    /// Line and column to put the cursor on once the text is in.
    goto: Option<(u32, u32)>,
    loaded: bool,
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    }
}

/// Editor language: the extension, or the file name when there is none (`Makefile`,
/// `Dockerfile`); syntect resolves either as a token, unknown ones stay plain text.
fn language(path: &str) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => ext.to_ascii_lowercase(),
        _ => name.to_string(),
    }
}

fn size_label(n: u64) -> String {
    match n {
        0..=1023 => format!("{n} B"),
        1024..=1_048_575 => format!("{:.1} KB", n as f64 / 1024.),
        _ => format!("{:.1} MB", n as f64 / 1_048_576.),
    }
}

impl BunshnApp {
    /// Load the root of the selected thread's tree when it is not loaded yet.
    pub(crate) fn files_sync(&mut self, cx: &mut Context<Self>) {
        if self.settings.panel_tab != PanelTab::Files || !self.settings.details_open {
            return;
        }
        if self.files.thread != self.selected {
            self.files = FilesState {
                thread: self.selected.clone(),
                ..Default::default()
            };
        }
        // Also retries a root that never arrived (asked before the connection was up).
        if !self.files.dirs.contains_key("") {
            self.files_fetch(String::new(), cx);
        }
    }

    fn files_fetch(&mut self, dir: String, cx: &mut Context<Self>) {
        let Some(id) = self.files.thread.clone() else {
            return;
        };
        self.request(
            Request::ListDir {
                thread_id: id.clone(),
                path: dir.clone(),
            },
            cx,
            move |app, reply, cx| {
                if app.files.thread.as_ref() != Some(&id) {
                    return;
                }
                match reply {
                    Some(Ok(Response::Dir(entries))) => {
                        app.files.dirs.insert(dir, entries);
                    }
                    Some(Err(e)) => app.files.error = Some(e),
                    _ => {}
                }
                cx.notify();
            },
        );
    }

    fn files_toggle(&mut self, dir: String, cx: &mut Context<Self>) {
        if !self.files.open.remove(&dir) {
            self.files.open.insert(dir.clone());
            if !self.files.dirs.contains_key(&dir) {
                self.files_fetch(dir, cx);
            }
        }
        cx.notify();
    }

    /// Reload the open folders and the viewed file (the agent may have changed them).
    pub(crate) fn files_refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.files.thread.is_none() {
            return;
        }
        let dirs: Vec<String> = std::iter::once(String::new())
            .chain(self.files.open.iter().cloned())
            .collect();
        for d in dirs {
            self.files_fetch(d, cx);
        }
        if let Some(path) = self.files.view.as_ref().map(|v| v.path.clone()) {
            self.open_file(path, window, cx);
        }
    }

    /// The viewed file while it is still this one: other threads have files with the same path.
    fn viewing(&mut self, id: &ThreadId, path: &str) -> Option<&mut Viewing> {
        let same = self.files.thread.as_ref() == Some(id);
        let view = self.files.view.as_mut();
        view.filter(|v| same && v.path == path)
    }

    pub(crate) fn open_file(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.files.thread.clone() else {
            return;
        };
        // Keep the editor (and its scroll) when reloading the same file.
        let editor = self
            .files
            .view
            .take()
            .filter(|v| v.path == path)
            .and_then(|v| v.editor);
        self.files.view = Some(Viewing {
            path: path.clone(),
            size: 0,
            truncated: false,
            editor,
            binary: false,
            error: None,
            diags: Vec::new(),
            checking: false,
            lsp_note: None,
            hover_diags: Rc::default(),
            symbols: None,
            goto: None,
            loaded: false,
        });
        cx.notify();
        self.request_in(
            Request::ReadFile {
                thread_id: id.clone(),
                path: path.clone(),
            },
            window,
            cx,
            move |app, reply, window, cx| {
                let cmds = app
                    .route(&Request::LspHover {
                        thread_id: id.clone(),
                        path: path.clone(),
                        line: 0,
                        column: 0,
                    })
                    .cmds
                    .clone();
                let Some(v) = app.viewing(&id, &path) else {
                    return;
                };
                match reply {
                    Some(Ok(Response::File(f))) => {
                        v.size = f.size;
                        v.truncated = f.truncated;
                        v.binary = f.text.is_none();
                        if let Some(text) = f.text {
                            let lang = language(&path);
                            match &v.editor {
                                Some(e) => e.update(cx, |s, cx| {
                                    s.set_highlighter(lang, cx);
                                    s.set_value(text, window, cx)
                                }),
                                None => {
                                    v.editor = Some(cx.new(|cx| {
                                        EditorState::new(window, cx)
                                            .language(lang)
                                            .line_number(true)
                                            .searchable(true)
                                            .soft_wrap(false)
                                            .default_value(text)
                                    }));
                                }
                            }
                            if let Some(e) = &v.editor {
                                let hover = Rc::new(ServerHover {
                                    cmds,
                                    thread: id.clone(),
                                    path: path.clone(),
                                    diags: v.hover_diags.clone(),
                                });
                                e.update(cx, |s, cx| {
                                    s.lsp_mut().hover_provider = Some(hover);
                                    s.refresh(cx);
                                });
                            }
                            v.loaded = true;
                            if let (Some(e), Some((l, c))) = (&v.editor, v.goto.take()) {
                                e.update(cx, |s, cx| {
                                    s.set_cursor_position(Position::new(l, c), window, cx)
                                });
                            }
                            app.outline_fetch(id.clone(), path.clone(), cx);
                            app.check_file(id, path, window, cx);
                        }
                    }
                    Some(Err(e)) => v.error = Some(e),
                    _ => {}
                }
                cx.notify();
            },
        );
    }

    /// Ask the server's language server about the viewed file.
    fn check_file(
        &mut self,
        id: ThreadId,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(v) = self.files.view.as_mut() {
            v.checking = true;
        }
        let req = Request::LspDiagnostics {
            thread_id: id.clone(),
            path: path.clone(),
        };
        self.request_in(req, window, cx, move |app, reply, _, cx| {
            let Some(v) = app.viewing(&id, &path) else {
                return;
            };
            v.checking = false;
            match reply {
                Some(Ok(Response::Diagnostics { diagnostics, .. })) => {
                    v.lsp_note = None;
                    if let Some(e) = &v.editor {
                        e.update(cx, |s, cx| {
                            if let Some(set) = s.diagnostics_mut() {
                                set.clear();
                                for d in &diagnostics {
                                    set.push(to_editor(d));
                                }
                            }
                            s.refresh(cx);
                        });
                    }
                    v.hover_diags.borrow_mut().clone_from(&diagnostics);
                    v.diags = diagnostics;
                }
                // Not a language Bunshn knows: nothing to say.
                Some(Err(e)) if e.starts_with("no language server for") => {}
                Some(Err(e)) => v.lsp_note = Some(e),
                _ => {}
            }
            cx.notify();
        });
    }

    /// The viewed file's definitions, for the outline.
    fn outline_fetch(&mut self, id: ThreadId, path: String, cx: &mut Context<Self>) {
        let req = Request::CodeOutline {
            thread_id: id.clone(),
            path: path.clone(),
        };
        self.request(req, cx, move |app, reply, cx| {
            let Some(v) = app.viewing(&id, &path) else {
                return;
            };
            v.symbols = match reply {
                Some(Ok(Response::Symbols(s))) => Some(Ok(s)),
                Some(Err(e)) => Some(Err(e)),
                _ => None,
            };
            cx.notify();
        });
    }

    /// Open `path` in the Files tab with the cursor at `line`, `column` (0-based), showing its
    /// folders in the tree.
    pub(crate) fn open_file_at(
        &mut self,
        path: String,
        line: u32,
        column: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_panel_tab(PanelTab::Files, window, cx);
        let mut dir = String::new();
        for part in path
            .split('/')
            .collect::<Vec<_>>()
            .iter()
            .rev()
            .skip(1)
            .rev()
        {
            dir = join(&dir, part);
            self.files.open.insert(dir.clone());
            if !self.files.dirs.contains_key(&dir) {
                self.files_fetch(dir.clone(), cx);
            }
        }
        match &self.files.view {
            Some(v) if v.path == path && v.loaded => self.files_goto(line, column, window, cx),
            _ => {
                self.open_file(path, window, cx);
                if let Some(v) = self.files.view.as_mut() {
                    v.goto = Some((line, column));
                }
            }
        }
    }

    /// Put the viewed file's cursor at `line`, `column` (scrolling to it).
    fn files_goto(&mut self, line: u32, column: u32, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(e) = self.files.view.as_ref().and_then(|v| v.editor.clone()) {
            e.update(cx, |s, cx| {
                s.set_cursor_position(Position::new(line, column), window, cx)
            });
        }
    }

    /// Uncommitted status of `path` (a file), or of something under it (a folder).
    fn dirty(&self, path: &str, dir: bool) -> Option<DirtyStatus> {
        let git = self.git.get(self.files.thread.as_ref()?)?;
        git.dirty_files
            .iter()
            .find(|f| {
                if dir {
                    f.path.starts_with(&format!("{path}/"))
                } else {
                    f.path == path
                }
            })
            .map(|f| if dir { DirtyStatus::Modified } else { f.status })
    }

    pub(crate) fn render_files(&self, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        if let Some(e) = &self.files.error {
            return div()
                .p_4()
                .text_size(px(crate::theme::text::MD))
                .text_color(pal.error_fg)
                .child(e.clone())
                .into_any_element();
        }
        let Some(root) = self.files.dirs.get("") else {
            return div()
                .p_4()
                .text_size(px(crate::theme::text::MD))
                .text_color(pal.muted_fg)
                .child("Loading…")
                .into_any_element();
        };
        let mut rows = Vec::new();
        match self.files.view.as_ref().filter(|_| self.files.outline) {
            Some(v) => self.outline_rows(&pal, v, &mut rows, cx),
            None => self.file_rows(&pal, "", root, 0, &mut rows, cx),
        }
        let right = self.settings.files_tree_right;
        let tree = div()
            .id("files-tree")
            .flex_none()
            .w(relative(0.32))
            .min_w(px(150.))
            .max_w(px(280.))
            .h_full()
            .overflow_y_scroll()
            .map(|d| {
                if right {
                    d.border_l_1()
                } else {
                    d.border_r_1()
                }
            })
            .border_color(pal.border)
            .py_2()
            .px_1()
            .text_size(px(crate::theme::text::MD))
            .children(rows);
        let viewer = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(self.render_files_actions(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_file_view(&pal, cx)),
            );
        let row = div().flex().size_full();
        if right {
            row.child(viewer).child(tree)
        } else {
            row.child(tree).child(viewer)
        }
        .into_any_element()
    }

    fn file_rows(
        &self,
        pal: &Palette,
        dir: &str,
        entries: &[DirEntry],
        depth: usize,
        out: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        for e in entries {
            let path = join(dir, &e.name);
            let open = e.is_dir && self.files.open.contains(&path);
            let viewing = self.files.view.as_ref().is_some_and(|v| v.path == path);
            let dirty = self.dirty(&path, e.is_dir);
            let tone = dirty.map(|s| match s {
                DirtyStatus::Added | DirtyStatus::Untracked => pal.success,
                DirtyStatus::Deleted | DirtyStatus::Conflicted => pal.error,
                _ => pal.warning_fg,
            });
            let glyph = match (e.is_dir, open) {
                (true, true) => "folder-open",
                (true, false) => "folder",
                _ => "file",
            };
            let p = path.clone();
            let is_dir = e.is_dir;
            out.push(
                div()
                    .id(SharedString::from(format!("f:{path}")))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(26.))
                    .pl(px(8. + 14. * depth as f32))
                    .pr_2()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .when(viewing, |d| d.bg(pal.accent))
                    .when(!viewing, |d| d.hover(|s| s.bg(pal.accent.opacity(0.5))))
                    .child(div().w(px(12.)).flex_none().when(is_dir, |d| {
                        d.child(
                            icon(if open {
                                "chevron-down"
                            } else {
                                "chevron-right"
                            })
                            .with_size(Size::Size(px(crate::theme::glyph::SM)))
                            .text_color(pal.muted_fg),
                        )
                    }))
                    .child(
                        icon(glyph)
                            .with_size(Size::Size(px(crate::theme::glyph::MD)))
                            .text_color(if is_dir { pal.info } else { pal.muted_fg }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(tone.unwrap_or(pal.foreground))
                            .child(e.name.clone()),
                    )
                    .when_some(tone, |d, t| {
                        d.child(div().flex_none().size(px(6.)).rounded_full().bg(t))
                    })
                    .on_click(cx.listener(move |app, _, window, cx| {
                        if is_dir {
                            app.files_toggle(p.clone(), cx);
                        } else {
                            app.open_file(p.clone(), window, cx);
                        }
                    }))
                    .into_any_element(),
            );
            if open && let Some(kids) = self.files.dirs.get(&path) {
                self.file_rows(pal, &path, kids, depth + 1, out, cx);
            }
        }
    }

    /// The viewed file's definitions, nested as in the source; a click moves the cursor there.
    fn outline_rows(
        &self,
        pal: &Palette,
        v: &Viewing,
        out: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        let note = |s: &str| {
            div()
                .px_2()
                .py_1()
                .text_color(pal.muted_fg)
                .child(s.to_owned())
                .into_any_element()
        };
        let syms = match &v.symbols {
            None => return out.push(note("Reading…")),
            Some(Err(_)) => return out.push(note("No outline for this file type.")),
            Some(Ok(s)) if s.is_empty() => return out.push(note("No definitions.")),
            Some(Ok(s)) => s,
        };
        for (i, s) in syms.iter().enumerate() {
            let (tag, color) = crate::codemap::kind_tag(pal, &s.kind, &s.signature);
            let line = s.line;
            out.push(
                div()
                    .id(("outline", i))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(24.))
                    .pl(px(8. + 14. * s.depth as f32))
                    .pr_2()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .hover(|st| st.bg(pal.accent.opacity(0.5)))
                    .tooltip(crate::panel::tip(format!(
                        "{}  (line {})",
                        s.signature,
                        line + 1
                    )))
                    .child(
                        div()
                            .flex_none()
                            .w(px(42.))
                            .font_family(crate::theme::mono())
                            .text_size(px(crate::theme::text::XS))
                            .text_color(color)
                            .child(tag),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(crate::theme::mono())
                            .text_size(px(crate::theme::text::SM))
                            .child(s.name.clone()),
                    )
                    .on_click(
                        cx.listener(move |app, _, window, cx| app.files_goto(line, 0, window, cx)),
                    )
                    .into_any_element(),
            );
        }
    }

    /// The viewer's toolbar: the viewed file's path and size, and Reload.
    fn render_files_actions(&self, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        crate::panel::toolbar(&pal)
            .min_w_0()
            .when_some(self.files.view.as_ref(), |d, v| {
                d.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(crate::theme::mono())
                        .text_size(px(crate::theme::text::SM))
                        .text_color(pal.muted_fg)
                        .child(v.path.clone()),
                )
                .when(v.size > 0, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(crate::theme::text::SM))
                            .text_color(pal.muted_fg)
                            .child(size_label(v.size)),
                    )
                })
                .child(problems_summary(&pal, v))
            })
            .child(div().flex_1())
            .child(
                Button::new("files-outline")
                    .icon(icon("list-tree"))
                    .ghost()
                    .small()
                    .selected(self.files.outline)
                    .tooltip(if self.files.outline {
                        "Show folders"
                    } else {
                        "Show outline"
                    })
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.files.outline = !app.files.outline;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("files-side")
                    .icon(icon(if self.settings.files_tree_right {
                        "panel-left"
                    } else {
                        "panel-right"
                    }))
                    .ghost()
                    .small()
                    .tooltip(if self.settings.files_tree_right {
                        "Move the tree to the left"
                    } else {
                        "Move the tree to the right"
                    })
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.settings.files_tree_right = !app.settings.files_tree_right;
                        app.save_settings();
                        cx.notify();
                    })),
            )
            .child(
                Button::new("files-reload")
                    .icon(icon("refresh-cw"))
                    .ghost()
                    .small()
                    .tooltip("Reload")
                    .on_click(cx.listener(|app, _, window, cx| app.files_refresh(window, cx))),
            )
            .into_any_element()
    }

    /// The viewed file in a read-only editor, or a hint.
    fn render_file_view(&self, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let note = |text: String| {
            div()
                .p_4()
                .text_size(px(crate::theme::text::MD))
                .text_color(pal.muted_fg)
                .child(text)
                .into_any_element()
        };
        let Some(v) = &self.files.view else {
            return note("No file open".into());
        };
        let body: AnyElement = match (&v.editor, &v.error) {
            (_, Some(e)) => note(e.clone()),
            (Some(ed), None) => div()
                .flex_1()
                .min_h_0()
                .font_family(crate::theme::mono())
                .text_size(px(crate::theme::text::SM))
                .child(Editor::new(ed).readonly(true).bordered(false).h_full())
                .into_any_element(),
            (None, None) if v.binary => note("Binary file, not shown.".into()),
            (None, None) => note("Loading…".into()),
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .when(v.truncated, |d| {
                d.child(
                    div()
                        .px_4()
                        .py_1()
                        .text_size(px(crate::theme::text::SM))
                        .bg(pal.muted)
                        .text_color(pal.warning_fg)
                        .child("Large file: showing the first 1 MB."),
                )
            })
            .child(body)
            .when(!v.diags.is_empty(), |d| {
                d.child(problems_list(pal, &v.diags, cx))
            })
            .into_any_element()
    }
}

fn severity_color(pal: &Palette, s: Severity) -> Hsla {
    match s {
        Severity::Error => pal.error_fg,
        Severity::Warning => pal.warning_fg,
        Severity::Info | Severity::Hint => pal.info_fg,
    }
}

/// "2 errors · 1 warning", "No problems", "Checking…" or why there is no language server.
fn problems_summary(pal: &Palette, v: &Viewing) -> AnyElement {
    let label = |text: String, color: Hsla| {
        div()
            .flex_none()
            .text_size(px(crate::theme::text::SM))
            .text_color(color)
            .child(text)
            .into_any_element()
    };
    if v.checking {
        return label("Checking…".into(), pal.muted_fg);
    }
    if let Some(note) = &v.lsp_note {
        return div()
            .id("lsp-note")
            .min_w_0()
            .truncate()
            .text_size(px(crate::theme::text::SM))
            .text_color(pal.muted_fg)
            .child("No language server")
            .tooltip({
                let note = note.clone();
                move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(note.clone()).build(window, cx)
                }
            })
            .into_any_element();
    }
    let count = |s: Severity| v.diags.iter().filter(|d| d.severity == s).count();
    let (errors, warnings) = (count(Severity::Error), count(Severity::Warning));
    let others = v.diags.len() - errors - warnings;
    let plural = |n: usize, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
    let mut parts = Vec::new();
    if errors > 0 {
        parts.push(plural(errors, "error"));
    }
    if warnings > 0 {
        parts.push(plural(warnings, "warning"));
    }
    if others > 0 {
        parts.push(plural(others, "note"));
    }
    match (parts.is_empty(), v.editor.is_some() && v.diags.is_empty()) {
        (true, true) if !v.binary => label("No problems".into(), pal.success_fg),
        (true, _) => div().into_any_element(),
        (false, _) => {
            let color = if errors > 0 {
                pal.error_fg
            } else {
                pal.warning_fg
            };
            label(parts.join(" · "), color)
        }
    }
}

/// The file's diagnostics under the editor, most severe first; a click moves the cursor there.
fn problems_list(
    pal: &Palette,
    diags: &[LspDiagnostic],
    cx: &mut Context<BunshnApp>,
) -> AnyElement {
    let mut sorted: Vec<&LspDiagnostic> = diags.iter().collect();
    sorted.sort_by_key(|d| (d.severity as u8, d.line, d.column));
    div()
        .id("problems")
        .flex_none()
        .max_h(px(140.))
        .overflow_y_scroll()
        .border_t_1()
        .border_color(pal.border)
        .py_1()
        .children(sorted.into_iter().enumerate().map(|(i, d)| {
            let (line, column) = (d.line, d.column);
            div()
                .id(("problem", i))
                .cursor_pointer()
                .hover(|s| s.bg(pal.accent.opacity(0.5)))
                .on_click(
                    cx.listener(move |app, _, window, cx| app.files_goto(line, column, window, cx)),
                )
                .flex()
                .gap_2()
                .px_3()
                .py(px(2.))
                .text_size(px(crate::theme::text::SM))
                .child(
                    div()
                        .flex_none()
                        .w(px(64.))
                        .font_family(crate::theme::mono())
                        .text_color(pal.muted_fg)
                        .child(format!("{}:{}", d.line + 1, d.column + 1)),
                )
                .child(
                    div()
                        .flex_none()
                        .size(px(8.))
                        .mt(px(5.))
                        .rounded_full()
                        .bg(severity_color(pal, d.severity)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(pal.foreground)
                        .child(match &d.source {
                            Some(s) => format!("{}  ({s})", d.message),
                            None => d.message.clone(),
                        }),
                )
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    #[core::prelude::v1::test]
    fn hover_text_has_no_pictures() {
        let md = "é ![a](data:image/svg+xml,x) <IMG src=x> <image href=x> <i>b</i> [c](d)";
        assert_eq!(
            super::no_pictures(md),
            "é [a](data:image/svg+xml,x) < IMG src=x> < image href=x> <i>b</i> [c](d)"
        );
    }
}
