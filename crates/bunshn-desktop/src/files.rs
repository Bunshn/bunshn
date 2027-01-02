//! Files tab: the thread's workspace as a lazy tree (one `ListDir` per opened folder), with
//! uncommitted files marked from git status, and a viewer (gpui-kit `Editor`) with a tab for each
//! open file, which can be edited there (`edits.rs`). Supported languages get the server's language diagnostics (squiggles
//! plus a problems strip) and hover. Markdown opens as a page, and Mermaid, SVG and HTML files
//! as a picture; a toggle shows their source.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use bunshn_client::edit::plain;
use bunshn_client::review::Comment;
use bunshn_client::words::shorten;
use bunshn_protocol::{
    CodeSymbol, DirEntry, DirtyStatus, FileText, LANGUAGE_SERVERS_OFF, LspDiagnostic, Request,
    Response, Severity, ShownPlace, ThreadId,
};
use gpui_kit::component::{
    Selectable as _, Sizable as _, Size,
    button::{Button, ButtonGroup, ButtonVariants as _},
    highlighter::{Diagnostic, DiagnosticSeverity},
    input::{Editor, EditorState, HoverProvider, Position, Rope, RopeExt as _},
    text::{
        FrontmatterPlugin, MarkdownExtensions, MarkdownNode, TextView, TextViewState, markdown_ast,
    },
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

/// `text` as Markdown that shows it as it is, line breaks kept: gpui-kit's diagnostic popover
/// draws a message as Markdown.
fn as_markdown(text: &str) -> String {
    let mut out = String::new();
    for (i, line) in text.trim_end().lines().enumerate() {
        if i > 0 {
            // A hard line break.
            out.push_str("\\\n");
        }
        let words = line.trim_start_matches([' ', '\t']);
        // As references, so that an indent is neither dropped nor makes a code block.
        for c in line[..line.len() - words.len()].chars() {
            out.push_str(if c == '\t' { "&#9;" } else { "&#32;" });
        }
        for c in words.chars() {
            if c.is_ascii_punctuation() {
                out.push('\\');
            }
            out.push(c);
        }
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
        as_markdown(&d.message),
    )
    .with_severity(severity);
    out.source = d.source.clone().map(Into::into);
    out.code = d.code.clone().map(Into::into);
    out
}

fn put_diags(e: &mut EditorState, diags: &[LspDiagnostic], cx: &mut Context<EditorState>) {
    if let Some(set) = e.diagnostics_mut() {
        set.clear();
        for d in diags {
            set.push(to_editor(d));
        }
    }
    e.refresh(cx);
}

use crate::BunshnApp;
use crate::diagram::Kind;
use crate::edits::put_text;
use crate::image_gallery::label_pictures;
use crate::linked_image;
use crate::net::Reply;
use crate::open_in::Place;
use crate::settings::PanelTab;
use crate::sidebar::icon;
use crate::theme::{Palette, palette};

/// Markup the viewer can draw, by the file's ending.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Markup {
    Page,
    Picture(Kind),
}

impl Markup {
    fn of(path: &str) -> Option<Markup> {
        match language(path).as_str() {
            "md" | "markdown" | "mdown" | "mkd" | "mdx" => Some(Markup::Page),
            ext => Kind::from_info(ext).map(Markup::Picture),
        }
    }

    /// Its name in `Settings::markup_source`.
    fn key(self) -> &'static str {
        match self {
            Markup::Page => "Markdown",
            Markup::Picture(kind) => kind.label(),
        }
    }
}

/// How pages are read: front matter as a list, and diagram fences drawn by `app` on a page
/// `room` px wide.
pub(crate) fn page_extensions(
    app: WeakEntity<BunshnApp>,
    room: fn(&BunshnApp) -> f32,
) -> MarkdownExtensions {
    MarkdownExtensions::default()
        .frontmatter()
        .plugin(FrontmatterPlugin::new())
        .plugin(crate::math::Math::inline())
        .plugin(crate::math::Math::block())
        .block_parser(|node, cx| {
            let markdown_ast::Node::Code(code) = node else {
                return None;
            };
            let lang = code.lang.clone()?;
            let kind = Kind::from_info(&lang)?.for_source(&code.value);
            Some(
                MarkdownNode::new("diagram", (kind, lang, code.value.clone()))
                    .text(code.value.clone())
                    .markdown(cx.node_source(node).unwrap_or_default().to_owned()),
            )
        })
        .block_renderer("diagram", move |node, _, cx| {
            let drawn = node.data::<(Kind, String, String)>().and_then(|d| {
                let id = format!("page-{}", node.source_range()?.start);
                app.update(cx, |app, cx| {
                    let width = room(app) - 2. * PAGE_PAD;
                    app.render_diagram(id, d.0, &d.1, &d.2, width, &palette(cx), cx)
                })
                .ok()
            });
            drawn.unwrap_or_else(|| div().into_any_element())
        })
}

/// Width of the tree beside the viewer in a Files tab of `width` px.
fn tree_width(width: f32, names: bool) -> f32 {
    match names {
        true => (width * 0.45).clamp(180., 360.),
        false => (width * 0.32).clamp(150., 280.),
    }
}

/// Room at the sides of a page, px.
pub(crate) const PAGE_PAD: f32 = 16.;

/// Where the heading that `#name` links to starts in Markdown `text`. Named as on GitHub: in
/// small letters, spaces as dashes, other marks left out.
fn heading(text: &str, name: &str) -> Option<usize> {
    let mut at = 0;
    let mut fenced = false;
    for line in text.split_inclusive('\n') {
        let start = at;
        at += line.len();
        let line = line.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            fenced = !fenced;
        }
        let title = line.trim_start_matches('#');
        if fenced || title.len() == line.len() || !title.starts_with(' ') {
            continue;
        }
        let slug: String = title
            .trim()
            .to_lowercase()
            .chars()
            .filter_map(|c| match c {
                ' ' => Some('-'),
                c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
                _ => None,
            })
            .collect();
        if slug == name.to_lowercase() {
            return Some(start);
        }
    }
    None
}

/// Scroll a page of `text` to the heading a `#name` link leads to.
pub(crate) fn scroll_to_heading(
    page: &Entity<TextViewState>,
    text: &str,
    name: &str,
    cx: &mut App,
) {
    let Some(at) = heading(text, name) else {
        return;
    };
    let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
    page.update(cx, |p, cx| {
        if let Some(r) = p.rendered_text().range_for_source(at..end) {
            // Scrolled to from the end, a heading comes to the top, as in a browser.
            let list = p.list_state();
            list.scroll_to(ListOffset {
                item_ix: list.item_count(),
                offset_in_item: px(0.),
            });
            let _ = p.reveal_range(r, cx);
        }
    });
}

#[derive(Default)]
pub(crate) struct FilesState {
    /// Files changed on disk while the tab was hidden; reloaded when it is shown.
    pub stale: bool,
    /// The thread the tree belongs to; another selection reloads it.
    pub(crate) thread: Option<ThreadId>,
    /// Loaded folders by path ("" is the root).
    dirs: HashMap<String, Vec<DirEntry>>,
    open: HashSet<String>,
    error: Option<String>,
    /// The open files, a tab each. One is read when its tab is first shown, and again each time
    /// it is shown after that.
    views: Vec<Viewing>,
    /// The one shown, by its place in `views`.
    shown: usize,
    tabs: ScrollHandle,
    /// The files open in other threads, and the one shown.
    pub(crate) kept: HashMap<ThreadId, (Vec<At>, usize)>,
    /// Documents of sub-threads that are not there any more, by the thread that showed them.
    pub(crate) gone: HashSet<(ThreadId, String)>,
    /// The tree column shows the viewed file's outline instead of the folders.
    outline: bool,
}

/// A row in the list of files.
#[derive(Default)]
pub(crate) struct Row {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    /// Another folder of the project.
    pub apart: bool,
    pub depth: usize,
    /// Its folder, where the row does not stand in it.
    pub beside: Option<String>,
}

/// An open file: its path, and the sub-thread in whose folder it is, if not in the open thread's.
type At = (Option<ThreadId>, String);

impl FilesState {
    /// The thread in whose folder the file of a tab is.
    fn owner<'a>(&'a self, v: &'a Viewing) -> Option<&'a ThreadId> {
        v.of.as_ref().or(self.thread.as_ref())
    }

    fn view(&self) -> Option<&Viewing> {
        self.views.get(self.shown)
    }

    fn view_mut(&mut self) -> Option<&mut Viewing> {
        self.views.get_mut(self.shown)
    }

    /// The path of the shown file, if it is one of the open thread's own.
    pub(crate) fn shown_path(&self) -> Option<String> {
        let v = self.view().filter(|v| v.of.is_none())?;
        Some(v.path.clone())
    }

    /// The shown page's text, once it is made.
    #[cfg(test)]
    pub(crate) fn page_text(&self) -> Option<&str> {
        let v = self.view()?;
        v.page.as_ref().map(|_| v.text.as_ref())
    }

    #[cfg(test)]
    pub(crate) fn no_folders(&mut self) {
        self.dirs.insert(String::new(), Vec::new());
    }

    #[cfg(test)]
    pub(crate) fn page_list(&self, cx: &App) -> Option<ListState> {
        Some(self.view()?.page.as_ref()?.read(cx).list_state().clone())
    }
}

#[derive(Default)]
struct Viewing {
    /// The sub-thread in whose folder it is, if not in the open thread's.
    of: Option<ThreadId>,
    path: String,
    size: u64,
    truncated: bool,
    /// `None` while loading or for a binary file.
    editor: Option<Entity<EditorState>>,
    /// The text a markup file is drawn from; empty for other files.
    text: SharedString,
    /// A Markdown file's page.
    page: Option<Entity<TextViewState>>,
    /// The page follows its end, as it is being written.
    follows: bool,
    /// The file's text that `page` is, or is being, made from.
    page_from: Option<SharedString>,
    /// Shown as source though it could be drawn.
    source: bool,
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
}

impl Viewing {
    /// How the file is drawn now; `None` shows its text. One that was cut short may not draw.
    fn drawn(&self) -> Option<Markup> {
        let markup = Markup::of(&self.path)?;
        let whole = markup == Markup::Page || !self.truncated;
        (!self.source && !self.text.is_empty() && whole).then_some(markup)
    }
}

/// A Markdown file up to this long is made into its page at once (a few ms).
pub(crate) const PAGE_AT_ONCE: usize = 16 * 1024;

/// Put the cursor at a line and column, and the keyboard too if `focus`. The line is marked
/// either way, unless it is the first: that is the whole file.
fn put_cursor(
    editor: &Entity<EditorState>,
    (line, column): (u32, u32),
    focus: bool,
    window: &mut Window,
    cx: &mut App,
) {
    editor.update(cx, |e, cx| {
        let at = e.text().position_to_offset(&Position::new(line, column));
        e.set_selected_range(at..at, cx);
        e.set_active_line_only_when_focused(line == 0, window, cx);
        if focus {
            e.focus(window, cx);
        }
    });
}

/// The folder of `folders` that the full path `path` lies in, and the path inside it.
pub(crate) fn in_folder<'a>(folders: &'a [String], path: &'a str) -> Option<(&'a str, &'a str)> {
    folders.iter().find_map(|f| {
        let rest = path.strip_prefix(f.as_str())?.strip_prefix('/')?;
        Some((f.as_str(), rest))
    })
}

pub(crate) fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

pub(crate) fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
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

pub(crate) fn size_label(n: u64) -> String {
    match n {
        0..=1023 => format!("{n} B"),
        1024..=1_048_575 => format!("{:.1} KB", n as f64 / 1024.),
        _ => format!("{:.1} MB", n as f64 / 1_048_576.),
    }
}

/// The server's word for a file or folder that is not there, and for no other failure.
fn not_there(error: &str) -> bool {
    error.contains("no such path") || error.contains("workspace is missing")
}

impl BunshnApp {
    /// The other folders of the open thread's project, as the server begins the paths in them.
    pub(crate) fn thread_folders(&self) -> Vec<String> {
        let project = self
            .selected_thread()
            .and_then(|t| self.project(&t.project_id));
        let slashed = |f: &String| {
            // Not this machine's rule: the server can run elsewhere.
            let f = if f.starts_with('/') {
                f.clone()
            } else {
                f.replace('\\', "/")
            };
            f.trim_end_matches('/').to_owned()
        };
        project.map_or_else(Vec::new, |p| p.folders.iter().map(slashed).collect())
    }

    /// Load the root of the selected thread's tree when it is not loaded yet, and the file that
    /// was shown in it.
    pub(crate) fn files_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.settings.places.on_show(PanelTab::Files) {
            return;
        }
        if !self.at_home(PanelTab::Files, window, cx) {
            // The editors are the window's that has the tool: it goes on when it is drawn.
            self.files.stale = true;
            return cx.notify();
        }
        if self.files.thread != self.selected {
            self.put_files_away(window, cx);
            let old = std::mem::take(&mut self.files);
            let mut kept = old.kept;
            if let Some(id) = old.thread.filter(|_| !old.views.is_empty()) {
                let paths = old.views.into_iter().map(|v| (v.of, v.path)).collect();
                kept.insert(id, (paths, old.shown));
            }
            let back = self.selected.as_ref().and_then(|id| kept.remove(id));
            self.files.kept = kept;
            self.files.thread = self.selected.clone();
            // With those that are not saved, also from the last run of the app.
            let mut back = back;
            for path in self.selected.iter().flat_map(|id| self.unsaved_of(id)) {
                let (paths, _) = back.get_or_insert_default();
                let at = (None, path);
                if !paths.contains(&at) {
                    paths.push(at);
                }
            }
            if let Some((paths, shown)) = back {
                let (of, path) = paths[shown].clone();
                let views = paths.into_iter();
                self.files.views = views.map(|(of, p)| self.new_view(of, p)).collect();
                self.open_file_in(of, path, window, cx);
            }
            self.find_anew(window, cx);
        }
        // Also retries a root that never arrived (asked before the connection was up).
        if !self.files.dirs.contains_key("") {
            self.files_fetch(String::new(), cx);
        }
        if std::mem::take(&mut self.files.stale) {
            self.files_refresh(window, cx);
        }
    }

    /// Reload what changed on disk in the Files tab, if it is on screen.
    pub(crate) fn reload_stale(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.files.stale && self.in_sight(PanelTab::Files) {
            self.files_sync(window, cx);
        }
        if self.code.stale && self.in_sight(PanelTab::Files) {
            self.code_sync(cx);
        }
    }

    /// The editors are drawn in `window` from now on, with what is typed in them.
    pub(crate) fn files_house(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.own_house(window, cx);
        let Some(id) = self.files.thread.clone() else {
            return;
        };
        for ix in 0..self.files.views.len() {
            let v = &mut self.files.views[ix];
            let Some(old) = v.editor.take() else { continue };
            let key = (v.of.clone().unwrap_or_else(|| id.clone()), v.path.clone());
            let (text, picked, scroll) = {
                let e = old.read(cx);
                (e.value(), e.selected_range(), e.scroll_offset())
            };
            // The line it was opened at is behind it: the cursor may have moved since.
            let goto = v.goto.take();
            self.file_text(&key, text.into(), window, cx);
            let v = &mut self.files.views[ix];
            v.goto = goto;
            if let Some(e) = v.editor.clone() {
                e.update(cx, |e, cx| {
                    e.set_selected_range(picked, cx);
                    e.set_scroll_offset(scroll, cx);
                    put_diags(e, &v.diags, cx);
                });
            }
            self.edit_marks(&key, cx);
        }
    }

    /// Another thread's files take the place of these: what is typed in them stays, and is saved.
    fn put_files_away(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.files.thread.clone() else {
            return;
        };
        for ix in 0..self.files.views.len() {
            let v = &mut self.files.views[ix];
            let Some(e) = v.editor.take() else { continue };
            let key = (v.of.clone().unwrap_or_else(|| id.clone()), v.path.clone());
            self.edit_put_away(&key, plain(&e.read(cx).value()));
            self.save_file(&key, false, window, cx);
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
                    // One folder that is gone does not hide the tree.
                    Some(Err(e)) if !dir.is_empty() => app.error = Some(e),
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
        self.find_file(window, cx);
        if let Some((of, path)) = self.files.view().map(|v| (v.of.clone(), v.path.clone())) {
            self.open_file_in(of, path, window, cx);
        }
    }

    /// The open file `path` of this thread: other threads have files with the same path.
    fn viewing(&mut self, id: &ThreadId, path: &str) -> Option<&mut Viewing> {
        let mut views = self.files.views.iter();
        let ix = views.position(|v| self.files.owner(v) == Some(id) && v.path == path)?;
        self.files.views.get_mut(ix)
    }

    fn new_view(&self, of: Option<ThreadId>, path: String) -> Viewing {
        let kinds = &self.settings.markup_source;
        let source = Markup::of(&path).is_some_and(|m| kinds.iter().any(|k| k == m.key()));
        Viewing {
            of,
            path,
            source,
            ..Default::default()
        }
    }

    /// The file that is shown, by its thread and path.
    pub(crate) fn shown_file(&self) -> Option<(ThreadId, String)> {
        let v = self.files.view()?;
        Some((self.files.owner(v)?.clone(), v.path.clone()))
    }

    /// The editor of an open file.
    pub(crate) fn file_editor(&self, id: &ThreadId, path: &str) -> Option<Entity<EditorState>> {
        let mut views = self.files.views.iter();
        let v = views.find(|v| self.files.owner(v) == Some(id) && v.path == path)?;
        v.editor.clone()
    }

    /// Show `path` in its tab, or in a new one, and read it. A file read before keeps what it
    /// shows until the answer is in, and its scroll after that.
    pub(crate) fn open_file(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.open_file_in(None, path, window, cx)
    }

    /// The same for a file in the folder of the sub-thread `of`.
    fn open_file_in(
        &mut self,
        of: Option<ThreadId>,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = of.clone().or(self.files.thread.clone()) else {
            return;
        };
        if let Some(left) = self
            .shown_file()
            .filter(|l| *l != (id.clone(), path.clone()))
        {
            self.save_file(&left, false, window, cx);
        }
        let mut views = self.files.views.iter();
        let ix = views.position(|v| v.of == of && v.path == path);
        let ix = ix.unwrap_or_else(|| {
            let view = self.new_view(of.clone(), path.clone());
            self.files.views.push(view);
            self.files.views.len() - 1
        });
        self.files.shown = ix;
        self.files.tabs.scroll_to_item(ix);
        let v = &mut self.files.views[ix];
        v.goto = None;
        v.error = None;
        cx.notify();
        if of.is_none() && self.places_left(&path) > 0 {
            self.solve_sync(window, cx);
        }
        self.read_file(&(id, path), window, cx);
    }

    /// The same for a file that an agent went on with: it stays where the user is in it.
    pub(crate) fn read_grown(
        &mut self,
        key: &(ThreadId, String),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let v = self.viewing(&key.0, &key.1);
        if let Some(v) = v.filter(|v| v.editor.is_some()) {
            v.goto = None;
        }
        self.read_file(key, window, cx);
    }

    /// Read the file again. Its tab shows what it is now, with what is typed and not saved.
    pub(crate) fn read_file(
        &mut self,
        key: &(ThreadId, String),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = key.clone();
        let req = Request::ReadFile {
            thread_id: key.0.clone(),
            path: key.1.clone(),
        };
        self.request_in_files(req, window, cx, move |app, reply, window, cx| {
            match reply {
                Some(Ok(Response::File(f))) => app.file_read(&key, f, window, cx),
                Some(Err(e)) if not_there(&e) && app.look_above(&key, window, cx) => {}
                Some(Err(e)) => {
                    let kept = app.edit_unread(&key, &e);
                    // Text from the last run, with no editor yet.
                    let text = app.unsaved_text(&key).filter(|_| kept);
                    if let Some(v) = app.viewing(&key.0, &key.1) {
                        match text {
                            Some(text) if v.editor.is_none() => {
                                app.file_text(&key, text, window, cx)
                            }
                            Some(_) => {}
                            None => v.error = Some(e),
                        }
                    }
                }
                _ => {}
            }
            cx.notify();
        });
    }

    /// The document of a sub-thread that was in its folder may be in the open thread's by now: that
    /// folder goes when its work is merged. False if there is nowhere else to look.
    fn look_above(
        &mut self,
        (kid, path): &(ThreadId, String),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let project = |id: &ThreadId| {
            let t = self.threads.iter().find(|t| t.id == *id);
            t.map(|t| t.project_id.clone())
        };
        let up = self.files.thread.clone();
        let same = up.as_ref().is_some_and(|up| project(up) == project(kid));
        if !same || self.unsaved(kid, path) {
            return false;
        }
        let mut views = self.files.views.iter();
        let open = views.any(|v| v.of.as_ref() == Some(kid) && v.path == *path);
        let Some(up) = up.filter(|_| open) else {
            return false;
        };
        let at = (kid.clone(), path.clone());
        let req = Request::ReadFile {
            thread_id: up,
            path: path.clone(),
        };
        self.request_in_files(req, window, cx, move |app, reply, window, cx| {
            let Some(Ok(Response::File(_))) = reply else {
                let error = match reply {
                    Some(Err(e)) if !not_there(&e) => Some(e),
                    Some(_) => {
                        app.files.gone.insert(at.clone());
                        Some("No longer there".to_owned())
                    }
                    None => None,
                };
                if let Some(v) = app.viewing(&at.0, &at.1).filter(|_| error.is_some()) {
                    v.error = error;
                }
                return cx.notify();
            };
            let shown = app.shown_file().as_ref() == Some(&at);
            let mut views = app.files.views.iter();
            let Some(ix) = views.position(|v| v.of.as_ref() == Some(&at.0) && v.path == at.1)
            else {
                return;
            };
            // Its tab becomes that of the file up there, if there is none yet.
            let twin = |v: &Viewing| v.of.is_none() && v.path == at.1;
            if app.files.views.iter().any(twin) {
                app.files.views.remove(ix);
                if app.files.shown > ix {
                    app.files.shown -= 1;
                }
            } else {
                app.files.views[ix] = app.new_view(None, at.1.clone());
            }
            if shown {
                app.open_file(at.1, window, cx);
            }
        });
        true
    }

    /// The path of a file that a sub-thread showed, from its folder.
    pub(crate) fn document_path(&self, kid: &ThreadId, path: &str) -> String {
        let its = self.threads.iter().find(|t| t.id == *kid);
        let root = its.map(|t| self.thread_dir(t)).unwrap_or_default();
        let path = shorten(path, &root).replace('\\', "/");
        path.trim_start_matches("./").to_owned()
    }

    /// Open what a sub-thread showed, beside the chat.
    pub(crate) fn open_document(
        &mut self,
        kid: &ThreadId,
        place: ShownPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ShownPlace::File { path, line } = place else {
            return self.go_to(place, window, cx);
        };
        let its = self.threads.iter().find(|t| t.id == *kid);
        let root = its.map(|t| self.thread_dir(t));
        let path = self.document_path(kid, &path);
        // It may be there again: it is looked for now.
        self.files.gone.remove(&(kid.clone(), path.clone()));
        let line = line.unwrap_or(1).saturating_sub(1);
        // It works in the same folder.
        if root.is_none_or(|root| root == self.thread_root()) {
            return self.open_file_at(path, line, 0, window, cx);
        }
        let kid = kid.clone();
        self.set_panel_tab(PanelTab::Files, window, cx);
        self.in_tool(PanelTab::Files, window, cx, move |app, window, cx| {
            if !app.review.writing() {
                window.focus(app.boards.focus(PanelTab::Files), cx);
            }
            if app.files.thread != app.selected {
                app.files_sync(window, cx);
            }
            app.open_file_in(Some(kid), path, window, cx);
            if let Some(v) = app.files.view_mut() {
                v.goto = Some((line, 0));
                v.source |= line > 0;
            }
        });
    }

    /// Like `request_in`: the answer goes on in the window that has the editors.
    pub(crate) fn request_in_files(
        &self,
        req: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Option<Reply>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.request_in(req, window, cx, |app, reply, window, cx| {
            app.in_tool(PanelTab::Files, window, cx, |app, window, cx| {
                done(app, reply, window, cx)
            })
        });
    }

    /// The server's answer to `read_file`.
    fn file_read(
        &mut self,
        key: &(ThreadId, String),
        f: FileText,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (id, path) = key;
        if self.viewing(id, path).is_none() {
            // Its tab is not here, but there may be text that is not saved.
            if self.unsaved(id, path) {
                self.edit_arrived(key, &f, window, cx);
                self.edit_go_on(key, window, cx);
            }
            return;
        }
        let known = self.editing(key);
        let text = f
            .text
            .is_some()
            .then(|| self.edit_read(key, &f, window, cx));
        let new = self.editing(key) && !known;
        let Some(v) = self.viewing(id, path) else {
            return;
        };
        if new {
            // One made only for reading does not tell what is typed.
            v.editor = None;
        }
        let fresh = v.editor.is_none();
        v.size = f.size;
        v.truncated = f.truncated;
        v.binary = text.is_none();
        let Some(text) = text else {
            if self.edit_unread(key, "it is no longer text") {
                self.viewing(id, path)
                    .into_iter()
                    .for_each(|v| v.binary = false);
            }
            return;
        };
        // A drawn page runs no scripts, so one that needs them may be empty.
        let html = Markup::of(path) == Some(Markup::Picture(Kind::Html));
        v.source |= fresh && html && text.contains("<script");
        self.file_text(key, text, window, cx);
        self.file_drawn_again(key, window, cx);
        self.edit_marks(key, cx);
        self.edit_go_on(key, window, cx);
    }

    /// Put the text in the file's editor, at the place that was asked for.
    fn file_text(
        &mut self,
        key: &(ThreadId, String),
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (id, path) = key;
        let cmds = self
            .route(&Request::LspHover {
                thread_id: id.clone(),
                path: path.clone(),
                line: 0,
                column: 0,
            })
            .cmds
            .clone();
        let wrap = self.settings.wrap_code;
        // `open_file_at` put it there: the user has not gone on elsewhere.
        let waits =
            self.boards.focus(PanelTab::Files).is_focused(window) && window.is_window_active();
        let Some(v) = self.viewing(id, path) else {
            return;
        };
        let had = v.editor.as_ref();
        let had = had.is_some_and(|e| e.focus_handle(cx).is_focused(window));
        let lang = language(path);
        // An editor puts its cursor in the middle when it is first laid out; later it only
        // brings it into view.
        v.editor = v.editor.take().filter(|_| v.goto.is_none());
        let fresh = v.editor.is_none();
        let e = match v.editor.take() {
            Some(e) => {
                put_text(&e, &text, window, cx);
                e
            }
            None => cx.new(|cx| {
                EditorState::new(window, cx)
                    .language(lang)
                    .line_number(true)
                    .searchable(true)
                    .soft_wrap(wrap)
                    // As many as half the view has.
                    .cursor_surrounding_lines(Some(1000))
                    .active_line_only_when_focused(true)
                    .default_value(text)
            }),
        };
        v.editor = Some(e.clone());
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
        // Kept for the next answer, if the place was asked for twice.
        if let Some(at) = v.goto {
            put_cursor(&e, at, waits || had, window, cx);
        }
        if fresh {
            self.edit_shown(key, &e, window, cx);
        }
    }

    /// The file has another text on the server, which the editor has too: draw its page or
    /// picture, and look for problems and definitions.
    pub(crate) fn file_drawn_again(
        &mut self,
        key: &(ThreadId, String),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (id, path) = key;
        let Some(v) = self.viewing(id, path) else {
            return;
        };
        let Some(text) = v.editor.as_ref().map(|e| e.read(cx).value()) else {
            return;
        };
        let mut changed = None;
        match Markup::of(path) {
            Some(Markup::Page) => {
                if v.page_from.as_ref() != Some(&text) {
                    v.page_from = Some(text.clone());
                    changed = Some(text);
                }
            }
            Some(Markup::Picture(_)) => v.text = text,
            None => {}
        }
        if let Some(source) = changed {
            self.page_make(id.clone(), path.clone(), source, cx);
        }
        self.outline_fetch(id.clone(), path.clone(), cx);
        self.check_file(id.clone(), path.clone(), window, cx);
    }

    /// Make a Markdown file's page. Finding the pictures parses the whole text (0.8 s for 1 MB),
    /// so a long one is prepared in the background.
    fn page_make(
        &mut self,
        id: ThreadId,
        path: String,
        source: SharedString,
        cx: &mut Context<Self>,
    ) {
        let root = self.image_workspace();
        let (dir, text) = (folder(&path).to_owned(), source.clone());
        let label = move || {
            let drawn = |url: &str| {
                linked_image::drawn(&linked_image::from_root(url, &dir), root.as_deref())
            };
            SharedString::from(label_pictures(&text, drawn).into_owned())
        };
        if source.len() <= PAGE_AT_ONCE {
            return self.page_put(&id, &path, &source, label(), cx);
        }
        let page = cx.background_spawn(async move { label() });
        cx.spawn(async move |this, cx| {
            let page = page.await;
            this.update(cx, |app, cx| app.page_put(&id, &path, &source, page, cx))
                .ok();
        })
        .detach();
    }

    fn page_put(
        &mut self,
        id: &ThreadId,
        path: &str,
        source: &SharedString,
        page: SharedString,
        cx: &mut Context<Self>,
    ) {
        let written = self.being_written(&(id.clone(), path.to_owned()));
        // A newer text may be on its way.
        let Some(v) = self
            .viewing(id, path)
            .filter(|v| v.page_from.as_ref() == Some(source))
        else {
            return;
        };
        match &v.page {
            Some(p) => p.update(cx, |p, cx| p.set_text(&page, cx)),
            None => {
                v.page = Some(cx.new(|cx| TextViewState::markdown(&page, cx)));
                v.follows = false;
            }
        }
        if let Some(p) = &v.page {
            crate::plans::follow_end(p, &mut v.follows, written, cx);
        }
        v.text = page;
        cx.notify();
    }

    /// Ask the server's language server about the viewed file.
    fn check_file(
        &mut self,
        id: ThreadId,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(v) = self.viewing(&id, &path) {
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
                        e.update(cx, |s, cx| put_diags(s, &diagnostics, cx));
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

    fn allow_language_servers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.files.view();
        let Some((id, path)) =
            view.and_then(|v| Some((self.files.owner(v)?.clone(), v.path.clone())))
        else {
            return;
        };
        let req = Request::AllowLanguageServers {
            thread_id: id.clone(),
        };
        self.request_in(req, window, cx, move |app, reply, window, cx| match reply {
            Some(Ok(_)) => app.check_file(id, path, window, cx),
            Some(Err(e)) => {
                if let Some(v) = app.viewing(&id, &path) {
                    v.lsp_note = Some(e);
                    cx.notify();
                }
            }
            None => {}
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

    /// Close the file in tab `ix`. When it was the one shown, the one before it takes its place.
    fn close_file(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.files.views.get(ix) else {
            return;
        };
        let (of, path) = (v.of.clone(), v.path.clone());
        if let Some(id) = self.files.owner(v).cloned()
            && !self.edit_close(&(id, path.clone()), window, cx)
        {
            // It goes once it is saved. Until then, and if it cannot be, the user sees why.
            if ix != self.files.shown {
                self.open_file_in(of, path, window, cx);
            }
            return;
        }
        let files = &mut self.files;
        files.views.remove(ix);
        let was_shown = ix == files.shown;
        if ix < files.shown || was_shown {
            files.shown = files.shown.saturating_sub(1);
        }
        let next = files.view().filter(|_| was_shown);
        match next.map(|v| (v.of.clone(), v.path.clone())) {
            Some((of, path)) => self.open_file_in(of, path, window, cx),
            None => cx.notify(),
        }
    }

    /// Close the file's tab, wherever it is now.
    pub(crate) fn close_path(
        &mut self,
        (id, path): &(ThreadId, String),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut views = self.files.views.iter();
        let ix = views.position(|v| self.files.owner(v) == Some(id) && v.path == *path);
        if let Some(ix) = ix {
            self.close_file(ix, window, cx);
        }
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
        self.in_tool(PanelTab::Files, window, cx, move |app, window, cx| {
            // The user may be typing a comment on a file.
            if !app.review.writing() {
                window.focus(app.boards.focus(PanelTab::Files), cx);
            }
            app.show_file_at(path, line, column, window, cx)
        });
    }

    /// The same for an answer, which takes no keyboard.
    pub(crate) fn bring_file(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.bring_file_at(path, 0, window, cx);
    }

    pub(crate) fn bring_file_at(
        &mut self,
        path: String,
        line: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_tab(PanelTab::Files, window, cx);
        self.in_tool(PanelTab::Files, window, cx, move |app, window, cx| {
            app.show_file_at(path, line, 0, window, cx)
        });
    }

    /// The same for a file of thread `id`, which may be a sub-thread.
    pub(crate) fn bring_file_of(
        &mut self,
        id: ThreadId,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.files.thread != self.selected {
            self.files_sync(window, cx);
        }
        let of = Some(id).filter(|id| self.files.thread.as_ref() != Some(id));
        self.open_file_in(of, path, window, cx);
    }

    fn show_file_at(
        &mut self,
        path: String,
        line: u32,
        column: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Its window has not been drawn since another thread was opened.
        if self.files.thread != self.selected {
            self.files_sync(window, cx);
        }
        let folders = self.thread_folders();
        let (mut dir, rest) = match in_folder(&folders, &path) {
            Some((folder, rest)) => (folder.to_owned(), rest),
            None => (String::new(), path.as_str()),
        };
        let mut open = Vec::new();
        if !dir.is_empty() {
            open.push(dir.clone());
        }
        for part in rest
            .split('/')
            .collect::<Vec<_>>()
            .iter()
            .rev()
            .skip(1)
            .rev()
        {
            dir = join(&dir, part);
            open.push(dir.clone());
        }
        for dir in open {
            self.files.open.insert(dir.clone());
            if !self.files.dirs.contains_key(&dir) {
                self.files_fetch(dir, cx);
            }
        }
        // Read again even if it is open: it is a line of the file as it is now.
        self.open_file(path, window, cx);
        if let Some(v) = self.files.view_mut() {
            v.goto = Some((line, column));
            v.source |= line > 0;
        }
    }

    /// Put the viewed file's cursor at `line`, `column` (scrolling to it).
    pub(crate) fn files_goto(
        &mut self,
        line: u32,
        column: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(v) = self.files.view_mut() else {
            return;
        };
        // A page has no line numbers: to show a line, show the source.
        v.source |= line > 0;
        if let Some(e) = &v.editor {
            put_cursor(e, (line, column), true, window, cx);
        }
        cx.notify();
    }

    /// The file in the viewer, at its cursor.
    pub(crate) fn file_place(&self, cx: &App) -> Place {
        let Some(v) = self.files.view() else {
            return Place::default();
        };
        let at = v.editor.as_ref().map(|e| e.read(cx).cursor_position());
        Place {
            path: Some(v.path.clone()),
            at: Some(at.map_or((1, 1), |p| (p.line + 1, p.character + 1))),
        }
    }

    /// Scroll the shown page to the heading a `#name` link leads to.
    pub(crate) fn files_heading(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(v) = self.files.view() else { return };
        if let Some(page) = &v.page {
            scroll_to_heading(page, &v.text, name, cx);
        }
    }

    /// Show the viewed markup file drawn or as source, and open its kind that way from now on.
    fn comment_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, e)) = self
            .files
            .view()
            .and_then(|v| Some((v.path.clone(), v.editor.clone()?)))
        else {
            return;
        };
        let e = e.read(cx);
        let picked = e.selected_range();
        let [from, to] = [picked.start, picked.end].map(|at| e.text().offset_to_position(at));
        // A selection that ends at the start of a line leaves that line out.
        let part = u32::from(to.line > from.line && to.character == 0);
        let (first, last) = (from.line, to.line - part);
        let (skip, count) = (first as usize, (last - first + 1) as usize);
        let text = e.value();
        let code = text.lines().skip(skip).take(count);
        let c = Comment::new(
            &path,
            first + 1..=last + 1,
            false,
            code.map(str::to_owned).collect(),
        );
        self.start_comment(PanelTab::Files, c, window, cx);
    }

    fn files_toggle_source(&mut self, cx: &mut Context<Self>) {
        let Some(v) = self.files.view_mut() else {
            return;
        };
        let Some(markup) = Markup::of(&v.path) else {
            return;
        };
        v.source = !v.source;
        let kinds = &mut self.settings.markup_source;
        kinds.retain(|k| k != markup.key());
        if v.source {
            kinds.push(markup.key().into());
        }
        self.save_settings();
        cx.notify();
    }

    /// Wrap long lines in the Files and Diff tabs, or not.
    pub(crate) fn toggle_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_wrap(!self.settings.wrap_code, window, cx);
    }

    pub(crate) fn set_wrap(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.wrap_code = on;
        for e in self.files.views.iter().filter_map(|v| v.editor.as_ref()) {
            e.update(cx, |s, cx| s.set_soft_wrap(on, window, cx));
        }
        self.diff.list.remeasure();
        self.save_settings();
        cx.notify();
    }

    pub(crate) fn render_wrap_toggle(&self, cx: &mut Context<Self>) -> Button {
        Button::new("wrap-code")
            .icon(icon("text-wrap"))
            .ghost()
            .small()
            .selected(self.settings.wrap_code)
            .tooltip("Wrap long lines")
            .on_click(cx.listener(|app, _, window, cx| app.toggle_wrap(window, cx)))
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

    /// The Files tab, `width` px wide.
    pub(crate) fn render_files(&self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let names = self.settings.files_by_name;
        // Names have all the room until one is picked.
        let tree = match names && self.files.view().is_none() {
            true => width,
            false => tree_width(width, names),
        };
        self.file_room.set(width - tree);
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(self.render_tree_actions(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_tree_and_file(tree, width, cx)),
            )
            .children(self.render_comment_dock(PanelTab::Files, &pal, cx))
            .into_any_element()
    }

    /// The list, `tree_w` of `width` px wide, and the open file beside it.
    fn render_tree_and_file(&self, tree_w: f32, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        if self.settings.files_by_name {
            let names = self.render_names(tree_w, cx);
            return self.beside_file(names, tree_w, tree_w < width, cx);
        }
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
        let outline = self.files.view().filter(|_| self.files.outline);
        let find = outline.is_none();
        let mut rows = Vec::new();
        match (outline, self.render_found(cx)) {
            (Some(v), _) => self.outline_rows(&pal, v, &mut rows, cx),
            (None, Some(found)) => rows = found,
            (None, None) => self.file_rows(&pal, "", root, 0, &mut rows, cx),
        }
        let tree = div()
            .id("files-tree")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pb_2()
            .when(!find, |d| d.pt_2())
            .px_1()
            .text_size(px(crate::theme::text::MD))
            .children(rows);
        let list = div()
            .flex()
            .flex_col()
            .size_full()
            .children(find.then(|| crate::find_file::find_box(&self.file_find.query, cx)))
            .child(tree);
        self.beside_file(list.into_any_element(), tree_w, true, cx)
    }

    fn beside_file(
        &self,
        list: AnyElement,
        list_w: f32,
        file: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        if !file {
            return list;
        }
        let right = self.settings.files_tree_right;
        let list = div()
            .flex_none()
            .w(px(list_w))
            .h_full()
            .map(|d| match right {
                true => d.border_l_1(),
                false => d.border_r_1(),
            })
            .border_color(pal.border)
            .child(list);
        let viewer = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(self.render_file_tabs(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_file_view(&pal, cx)),
            );
        let row = div().flex().size_full();
        if right {
            row.child(viewer).child(list)
        } else {
            row.child(list).child(viewer)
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
        let own = entries.iter();
        let own = own.map(|e| (join(dir, &e.name), e.name.clone(), e.is_dir));
        // The project's other folders stand below its own files.
        let folders = if dir.is_empty() {
            self.thread_folders()
        } else {
            Vec::new()
        };
        let first = entries.len();
        let more = folders.into_iter();
        let more = more.map(|f| (f.clone(), crate::picker::leaf(&f).to_owned(), true));
        for (i, (path, name, is_dir)) in own.chain(more).enumerate() {
            let row = Row {
                path: path.clone(),
                name,
                is_dir,
                apart: i >= first,
                depth,
                beside: None,
            };
            out.push(self.file_row(pal, row, cx));
            let open = is_dir && self.files.open.contains(&path);
            if open && let Some(kids) = self.files.dirs.get(&path) {
                self.file_rows(pal, &path, kids, depth + 1, out, cx);
            }
        }
    }

    pub(crate) fn file_row(&self, pal: &Palette, row: Row, cx: &mut Context<Self>) -> AnyElement {
        let Row {
            path,
            name,
            is_dir,
            apart,
            depth,
            beside,
        } = row;
        let open = is_dir && self.files.open.contains(&path);
        let viewing = (self.files.view()).is_some_and(|v| v.of.is_none() && v.path == path);
        let dirty = self.dirty(&path, is_dir);
        let tone = dirty.map(|s| match s {
            DirtyStatus::Added | DirtyStatus::Untracked => pal.success,
            DirtyStatus::Deleted | DirtyStatus::Conflicted => pal.error,
            _ => pal.warning_fg,
        });
        let glyph = match (is_dir, open) {
            _ if apart => "folder-git-2",
            (true, true) => "folder-open",
            (true, false) => "folder",
            _ => "file",
        };
        let (p, pointed) = (path.clone(), path.clone());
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
            .when(apart || beside.is_some(), |d| {
                d.tooltip(crate::panel::tip(path.clone()))
            })
            .when(viewing, |d| d.bg(pal.accent))
            .when(!viewing, |d| d.hover(|s| s.bg(pal.accent.opacity(0.5))))
            .children(beside.is_none().then(|| {
                div().w(px(12.)).flex_none().when(is_dir, |d| {
                    d.child(
                        icon(if open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        })
                        .with_size(Size::Size(px(crate::theme::glyph::SM)))
                        .text_color(pal.muted_fg),
                    )
                })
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
                    .flex()
                    .items_baseline()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_none()
                            .max_w_full()
                            .truncate()
                            .text_color(tone.unwrap_or(pal.foreground))
                            .child(name),
                    )
                    .children(beside.map(|folder| {
                        let folder = div().min_w_0().truncate().child(folder);
                        folder
                            .text_size(px(crate::theme::text::SM))
                            .text_color(pal.muted_fg)
                    })),
            )
            .when_some(tone, |d, t| {
                d.child(div().flex_none().size(px(6.)).rounded_full().bg(t))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |app, ev: &MouseDownEvent, window, cx| {
                    let place = Place {
                        path: Some(pointed.clone()),
                        at: (!is_dir).then_some((1, 1)),
                    };
                    app.open_in_menu(place, None, ev.position, window, cx)
                }),
            )
            .on_click(cx.listener(move |app, _, window, cx| {
                if is_dir {
                    app.files_toggle(p.clone(), cx);
                } else {
                    app.open_file(p.clone(), window, cx);
                }
            }))
            .into_any_element()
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

    /// The viewer's toolbar: a tab for each open file, and how the shown one is drawn.
    fn render_file_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let view = self.files.view();
        let drawn = view.is_some_and(|v| v.drawn().is_some());
        let views = &self.files.views;
        let tabs = views.iter().enumerate().map(|(ix, v)| {
            let name = file_name(&v.path);
            // Two files of the same name also say where they are.
            let twin = views.iter().filter(|o| file_name(&o.path) == name).count() > 1;
            let place = Some(folder(&v.path)).filter(|f| twin && !f.is_empty());
            let unsaved = self.files.owner(v);
            let unsaved = unsaved.is_some_and(|id| self.unsaved(id, &v.path));
            let label = div()
                .flex()
                .items_baseline()
                .gap(px(6.))
                .min_w_0()
                .child(name.to_owned())
                .children(self.conflict_dot(&v.path, &pal))
                .when_some(place, |d, place| {
                    d.child(
                        div()
                            .text_size(px(crate::theme::text::XS))
                            .text_color(pal.muted_fg)
                            .child(crate::shell::ellipsize_middle(place, 20)),
                    )
                })
                .when(unsaved, |d| {
                    let dot = div().flex_none().size(px(7.)).rounded_full();
                    d.items_center().child(dot.bg(pal.warning_fg))
                });
            let tip = match v.size {
                0 => v.path.clone(),
                n => format!("{}  ({})", v.path, size_label(n)),
            };
            let (of, path) = (v.of.clone(), v.path.clone());
            let owner = of.as_ref().map_or("", |id| &*id.0);
            crate::panel::page_tab(
                format!("file-tab-{owner}-{path}").into(),
                label,
                ix == self.files.shown,
                &pal,
                Some(
                    move |app: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                        app.close_file(ix, window, cx)
                    },
                ),
                cx,
            )
            .tooltip(crate::panel::tip(tip))
            .on_click(cx.listener(move |app, _, window, cx| {
                app.open_file_in(of.clone(), path.clone(), window, cx)
            }))
        });
        let tabs = crate::panel::page_tabs("file-tabs", &self.files.tabs).children(tabs);
        crate::panel::toolbar(&pal)
            .flex_nowrap()
            .child(tabs)
            .when_some(view.filter(|_| !drawn), |d, v| {
                d.child(language_note(&pal, v, cx))
                    .child(self.render_wrap_toggle(cx))
            })
            .when(!drawn && view.is_some_and(|v| v.editor.is_some()), |d| {
                d.child(
                    Button::new("files-comment")
                        .icon(icon("message-square-plus"))
                        .ghost()
                        .small()
                        .tooltip("Comment on the selected lines")
                        .on_click(cx.listener(|app, _, window, cx| app.comment_file(window, cx))),
                )
            })
            .when(view.is_some(), |d| {
                d.child(
                    self.open_in_button(
                        Button::new("files-open-in")
                            .icon(icon("square-arrow-out-up-right"))
                            .ghost()
                            .small()
                            .tooltip("Open in"),
                        |app, cx| app.file_place(cx),
                        cx,
                    ),
                )
            })
            .when(view.is_some_and(|v| Markup::of(&v.path).is_some()), |d| {
                d.child(
                    Button::new("files-drawn")
                        .icon(icon("eye"))
                        .ghost()
                        .small()
                        .selected(drawn)
                        .tooltip(if drawn {
                            "Show source"
                        } else {
                            "Show rendered"
                        })
                        .on_click(cx.listener(|app, _, _, cx| app.files_toggle_source(cx))),
                )
            })
            .into_any_element()
    }

    /// The top of the tab: files or names, and over from that the outline, reload, and the side
    /// the list is on.
    fn render_tree_actions(&self, cx: &mut Context<Self>) -> AnyElement {
        let names = self.settings.files_by_name;
        let app = cx.entity();
        let which = ButtonGroup::new("files-list")
            .small()
            .child(Button::new("list-files").label("Files").selected(!names))
            .child(Button::new("list-names").label("Names").selected(names))
            .on_click(move |ix, _, cx| {
                let names = ix.contains(&1);
                app.update(cx, |app, cx| app.list_by_name(names, cx))
            });
        let row = crate::panel::toolbar(&palette(cx)).flex_nowrap().px_2();
        // Over the list, whichever side that is on.
        let row = match self.settings.files_tree_right {
            true => row.flex_row_reverse(),
            false => row,
        };
        let outline = (!names).then(|| {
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
                }))
        });
        row.child(which)
            .child(div().flex_1())
            .children(outline)
            .child(
                Button::new("files-reload")
                    .icon(icon("refresh-cw"))
                    .ghost()
                    .small()
                    .loading(names && self.code.loading)
                    .tooltip("Reload")
                    .on_click(
                        cx.listener(|app, _, window, cx| match app.settings.files_by_name {
                            true => app.code_refresh(cx),
                            false => app.files_refresh(window, cx),
                        }),
                    ),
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
                        "Move the list to the left"
                    } else {
                        "Move the list to the right"
                    })
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.settings.files_tree_right = !app.settings.files_tree_right;
                        app.save_settings();
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    /// The viewed file in its editor, or a hint.
    fn render_file_view(&self, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let note = |text: String| {
            div()
                .p_4()
                .text_size(px(crate::theme::text::MD))
                .text_color(pal.muted_fg)
                .child(text)
                .into_any_element()
        };
        let (Some(v), Some(key)) = (self.files.view(), self.shown_file()) else {
            return note("No file open".into());
        };
        if let Some(solving) = self.render_solving(cx) {
            return solving;
        }
        let body: AnyElement = match (&v.editor, &v.error) {
            (_, Some(e)) => note(e.clone()),
            _ if v.binary => note("Binary file, not shown.".into()),
            _ if v.drawn().is_some() => self.render_drawn(v, pal, cx),
            // A page still being made: not its source in the meantime.
            _ if v.page_from.is_some() && v.page.is_none() && !v.source => note("Loading…".into()),
            (Some(ed), None) => div()
                .relative()
                .overflow_hidden()
                .flex_1()
                .min_h_0()
                .font_family(crate::theme::mono())
                .text_size(px(crate::theme::text::SM))
                .child(
                    Editor::new(ed)
                        .readonly(self.read_only(&key))
                        .bordered(false)
                        .h_full(),
                )
                .children(self.render_clash(&key, ed, pal, cx))
                .into_any_element(),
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
                        .child(format!(
                            "{}, read only. Only the start is shown",
                            size_label(v.size)
                        )),
                )
            })
            .child(body)
            .children(self.render_edit_note(&key, pal, cx))
            .children((self.being_written(&key)).then(|| crate::plans::written_foot(pal)))
            .when(!v.diags.is_empty(), |d| {
                d.child(problems_list(pal, &v.diags, cx))
            })
            .into_any_element()
    }

    /// The viewed markup file as a page or a picture.
    fn render_drawn(&self, v: &Viewing, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        if let Some(Markup::Picture(kind)) = v.drawn() {
            let kind = kind.for_source(&v.text);
            let (lang, width) = (language(&v.path), self.file_room.get() - 2. * PAGE_PAD);
            return div()
                .id("file-picture")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(px(PAGE_PAD))
                .child(self.render_diagram("file".into(), kind, &lang, &v.text, width, pal, cx))
                .into_any_element();
        }
        let page = v.page.as_ref().map(|page| {
            let page = TextView::new(page)
                .markdown_extensions(self.page_ext.clone())
                .scrollable(true)
                .px(px(PAGE_PAD))
                .py(px(12.));
            self.linked(page, Some((PanelTab::Files, folder(&v.path))), pal, cx)
        });
        // A page looks like a reply in the chat.
        self.chat_row()
            .debug_selector(|| "file-page".into())
            .flex_1()
            .min_h_0()
            .px_0()
            .children(page)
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

/// That the file is still being checked, or that nothing can check it. The problems themselves
/// are listed under the file. Always as wide, so the tabs beside it stay where they are.
fn language_note(pal: &Palette, v: &Viewing, cx: &mut Context<BunshnApp>) -> impl IntoElement {
    let size = crate::theme::glyph::MD;
    let slot = div().id("lsp-note").flex_none().size(px(size));
    match &v.lsp_note {
        _ if v.checking => slot
            .child(crate::sidebar::spinner(pal, size))
            .tooltip(crate::panel::tip("Checking for problems".into())),
        Some(why) if why.starts_with(LANGUAGE_SERVERS_OFF) => slot
            .cursor_pointer()
            .child(
                icon("unplug")
                    .with_size(Size::Size(px(size)))
                    .text_color(pal.muted_fg),
            )
            .tooltip(crate::panel::tip(
                "Errors and hints are off: a language server can run this project's code. Click \
                 to turn them on for this project."
                    .into(),
            ))
            .on_click(cx.listener(|app, _, window, cx| app.allow_language_servers(window, cx))),
        Some(why) => slot
            .child(
                icon("unplug")
                    .with_size(Size::Size(px(size)))
                    .text_color(pal.muted_fg),
            )
            .tooltip(crate::panel::tip(format!("No language server: {why}"))),
        None => slot,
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
    use bunshn_protocol::{FileText, Request, Response, ShownPlace};
    use gpui_kit::Focusable as _;

    use super::{Kind, Markup, heading};
    use crate::settings::PanelTab;

    #[test]
    fn a_diagnostic_message_shows_as_written() {
        use markdown::mdast::Node;
        // What gpui-kit's popover parses with.
        let mut options = markdown::ParseOptions::gfm();
        options.constructs.math_text = true;
        options.constructs.math_flow = true;
        fn shown(node: &Node, out: &mut String) {
            match node {
                Node::Text(t) => out.push_str(&t.value),
                Node::Break(_) => out.push('\n'),
                Node::Root(_) | Node::Paragraph(_) => {
                    for child in node.children().into_iter().flatten() {
                        shown(child, out);
                    }
                }
                other => panic!("not plain text: {other:?}"),
            }
        }
        for message in [
            "expected `Array<string>`, found **_none_**",
            "![a](https://example.com/a.png) <img src=a.png> <b>b</b> <!-- c -->",
            "[a](https://example.com) [a][b]\n[b]: https://example.com",
            "<https://example.com> <a@example.com>",
            "see https://example.com/a_b, www.example.com or a@example.com",
            "mailto:a@example.com xmpp:a@example.com",
            "&lt; &amp; &#35; a\\b \\",
            "```\n~~~\ncode\n```",
            "# a\n- b\n+ c\n* d\n1. e\n2) f\n> g\n- [ ] h\n---\n===",
            "a | b\n--|--\n1 | 2",
            "$a$ and $$b$$ ~~c~~ [^1]",
            "a\n    indented\n\ttab\n\nafter an empty line  \nlast",
            "    starts indented",
        ] {
            let md = super::as_markdown(message);
            let root = markdown::to_mdast(&md, &options).expect("markdown");
            let mut out = String::new();
            for (i, block) in root.children().into_iter().flatten().enumerate() {
                assert_eq!(i, 0, "one paragraph: {message:?}");
                shown(block, &mut out);
            }
            assert_eq!(out, message, "{md:?}");
        }
        assert_eq!(super::as_markdown("a\r\nb\n"), "a\\\nb");
    }

    #[gpui_kit::test]
    fn markup_opens_drawn_until_its_kind_is_turned_off(cx: &mut gpui_kit::TestAppContext) {
        let (app, cx) = crate::drawn::app(cx);
        let (cmds, asked) = async_channel::unbounded();
        app.update(cx, |app, _| {
            app.envs[0].cmds = cmds;
            app.threads = vec![crate::drawn::working(1)].into();
            app.selected = Some(app.threads[0].id.clone());
        });
        // Open a file, answer for the server, and see how it is drawn.
        let mut open = |path: &str, line: u32| {
            let content = if path == "app.html" {
                "<script src=app.js></script>"
            } else {
                "# Hi"
            };
            app.update_in(cx, |app, window, cx| {
                app.open_file_at(path.into(), line, 0, window, cx)
            });
            while let Ok(cmd) = asked.try_recv() {
                if let Request::ReadFile { path, .. } = cmd.req {
                    let (size, text, truncated) = (4, Some(content.into()), false);
                    let file = FileText {
                        path,
                        size,
                        text,
                        truncated,
                        version: None,
                    };
                    let _ = cmd.reply.try_send(Ok(Response::File(file)));
                }
            }
            cx.run_until_parked();
            app.read_with(cx, |app, _| app.files.view()?.drawn())
        };
        let svg = Some(Markup::Picture(Kind::Svg));
        assert_eq!(open("src/main.rs", 0), None);
        assert_eq!(open("docs/README.md", 0), Some(Markup::Page));
        assert_eq!(open("logo.svg", 0), svg);
        assert_eq!(
            open("page.html", 0),
            Some(Markup::Picture(Kind::Html)),
            "a page that needs no scripts"
        );
        assert_eq!(open("app.html", 0), None);
        // A line needs the source, and says nothing about the next file.
        assert_eq!(open("a.md", 4), None);
        assert_eq!(open("b.md", 0), Some(Markup::Page));
        let next = app.update_in(cx, |app, window, cx| {
            app.files_toggle_source(cx);
            app.open_file("c.md".into(), window, cx);
            app.files.view().map(|v| v.source)
        });
        assert_eq!(next, Some(true), "the next Markdown file opens as source");
    }

    /// A sub-thread's document is read in its own folder. When that is gone after a merge, the same
    /// file is in the folder of the open thread, or nowhere.
    #[gpui_kit::test]
    fn a_sub_threads_document_is_found_after_a_merge(cx: &mut gpui_kit::TestAppContext) {
        use bunshn_protocol::{ThreadId, Workspace};
        // Whose folder has it, whose file is shown then, and whether the card says it is gone.
        let cases = [
            (Some("t2"), Some("t2"), false),
            (Some("t1"), Some("t1"), false),
            (None, Some("t2"), true),
        ];
        for (has, shows, lost) in cases {
            let (app, cx) = crate::drawn::app(cx);
            let (cmds, asked) = async_channel::unbounded();
            let kid = ThreadId("t2".into());
            app.update_in(cx, |app, window, cx| {
                let env = app.envs[0].cfg.id.clone();
                app.envs[0].cmds = cmds;
                app.put_project(env, crate::drawn::project("p", "t1"));
                app.threads = vec![crate::drawn::working(1), crate::drawn::working(2)].into();
                app.threads[1].workspace = Workspace::Worktree {
                    path: "/work/t2".into(),
                    branch: "t2".into(),
                };
                app.selected = Some(app.threads[0].id.clone());
                let place = ShownPlace::File {
                    path: "/work/t2/docs/plan.md".into(),
                    line: None,
                };
                app.open_document(&kid, place, window, cx);
            });
            let mut read = Vec::new();
            for _ in 0..4 {
                cx.run_until_parked();
                while let Ok(cmd) = asked.try_recv() {
                    let Request::ReadFile { path, thread_id } = cmd.req else {
                        std::mem::forget(cmd.reply);
                        continue;
                    };
                    let answer = match has == Some(&*thread_id.0) {
                        true => Ok(Response::File(FileText {
                            path: path.clone(),
                            size: 4,
                            text: Some("# Hi".into()),
                            truncated: false,
                            version: None,
                        })),
                        false => Err(format!("no such path: {path}")),
                    };
                    read.push(path);
                    let _ = cmd.reply.try_send(answer);
                }
            }
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert!(read.iter().all(|p| p == "docs/plan.md"), "{read:?}");
            app.read_with(cx, |app, _| {
                let shown = app.shown_file().map(|(id, _)| id.0);
                assert_eq!(shown.as_deref(), shows, "{has:?}");
                assert_eq!(app.files.views.len(), 1);
                let v = app.files.view().unwrap();
                let error = v.error.as_deref();
                assert_eq!(error, lost.then_some("No longer there"));
                assert_eq!(!app.files.gone.is_empty(), lost);
                let at = (
                    kid.clone(),
                    app.document_path(&kid, "/work/t2/docs/plan.md"),
                );
                assert_eq!(app.files.gone.contains(&at), lost, "as its card asks");
            });
            // Another click looks for it again.
            app.update_in(cx, |app, window, cx| {
                let place = ShownPlace::File {
                    path: "docs/plan.md".into(),
                    line: None,
                };
                app.open_document(&kid, place, window, cx);
                assert!(app.files.gone.is_empty());
            });
        }
    }

    #[gpui_kit::test]
    fn each_open_file_has_a_tab_until_it_is_closed(cx: &mut gpui_kit::TestAppContext) {
        let (app, cx) = crate::drawn::app(cx);
        let (cmds, asked) = async_channel::unbounded();
        app.update_in(cx, |app, window, cx| {
            app.envs[0].cmds = cmds;
            app.threads = vec![crate::drawn::working(1), crate::drawn::working(2)].into();
            app.selected = Some(app.threads[0].id.clone());
            for path in ["src/a.rs", "b.md", "src/c.rs", "b.md"] {
                app.open_file_at(path.into(), 0, 0, window, cx);
            }
        });
        // The files that were asked for, answered, and the tabs with the shown one in brackets.
        let tabs = |cx: &mut gpui_kit::VisualTestContext| {
            let mut read = Vec::new();
            while let Ok(cmd) = asked.try_recv() {
                if let Request::ReadFile { path, .. } = cmd.req {
                    read.push(path.clone());
                    let _ = cmd.reply.try_send(Ok(Response::File(FileText {
                        path,
                        size: 4,
                        text: Some("# Hi".into()),
                        truncated: false,
                        version: None,
                    })));
                }
            }
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let shown = app.read_with(cx, |app, _| {
                let views = app.files.views.iter().enumerate();
                let names = views.map(|(ix, v)| match ix == app.files.shown {
                    true => format!("[{}]", v.path),
                    false => v.path.clone(),
                });
                names.collect::<Vec<_>>().join(" ")
            });
            (read, shown)
        };
        let (_, shown) = tabs(cx);
        assert_eq!(shown, "src/a.rs [b.md] src/c.rs");
        // A file keeps its page while it is read again.
        let page = app.update_in(cx, |app, window, cx| {
            app.open_file("src/a.rs".into(), window, cx);
            app.open_file("b.md".into(), window, cx);
            app.files.view().and_then(|v| v.drawn())
        });
        assert_eq!(page, Some(Markup::Page));
        tabs(cx);

        // Another thread has its own files; back here, only the shown one is read.
        let select = |n: usize, cx: &mut gpui_kit::VisualTestContext| {
            app.update_in(cx, |app, window, cx| {
                app.selected = Some(app.threads[n].id.clone());
                app.files_sync(window, cx);
            });
        };
        select(1, cx);
        assert_eq!(tabs(cx), (vec![], String::new()));
        select(0, cx);
        let (read, shown) = tabs(cx);
        assert_eq!(read, ["b.md"]);
        assert_eq!(shown, "src/a.rs [b.md] src/c.rs");

        // Closing the shown one reads and shows the one before it.
        let close = |ix, cx: &mut gpui_kit::VisualTestContext| {
            app.update_in(cx, |app, window, cx| app.close_file(ix, window, cx));
        };
        close(1, cx);
        assert_eq!(
            tabs(cx),
            (vec!["src/a.rs".into()], "[src/a.rs] src/c.rs".into())
        );
        close(1, cx);
        assert_eq!(tabs(cx), (vec![], "[src/a.rs]".into()));
        close(0, cx);
        assert_eq!(tabs(cx), (vec![], String::new()));
    }

    #[gpui_kit::test]
    fn a_line_that_an_agent_shows_waits_behind_a_dot(cx: &mut gpui_kit::TestAppContext) {
        let (app, cx) = crate::drawn::app(cx);
        let (cmds, asked) = async_channel::unbounded();
        app.update_in(cx, |app, window, cx| {
            app.envs[0].cmds = cmds;
            app.threads = vec![crate::drawn::working(1), crate::drawn::working(2)].into();
            app.selected = Some(app.threads[0].id.clone());
            app.input.update(cx, |i, cx| i.focus(window, cx));
            // The panel was closed while it covered the chat.
            app.settings.panel_max = true;
            app.settings.places.show_dock(false);
        });
        // Every file has this many lines.
        let serve = |lines: usize, cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            while let Ok(cmd) = asked.try_recv() {
                let answer = match cmd.req {
                    Request::ListDir { .. } => Response::Dir(vec![]),
                    Request::ReadFile { path, .. } => Response::File(FileText {
                        path,
                        size: 4,
                        text: Some("one\n".repeat(lines)),
                        truncated: false,
                        version: None,
                    }),
                    _ => continue,
                };
                let _ = cmd.reply.try_send(Ok(answer));
            }
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };
        let show = |thread: usize, path: &str, line, cx: &mut gpui_kit::VisualTestContext| {
            app.update(cx, |app, cx| {
                let id = app.threads[thread].id.clone();
                let place = ShownPlace::File {
                    path: path.into(),
                    line: Some(line),
                };
                app.agent_shows(&id, place, cx);
            });
        };
        // The line on show, whether the message box still has the keyboard, and the dots.
        let seen = |cx: &mut gpui_kit::VisualTestContext| {
            app.update_in(cx, |app, window, cx| {
                let s = &app.settings;
                let file = app
                    .files
                    .view()
                    .filter(|_| s.places.dock_open() && !s.panel_max);
                let file = file.map(|v| {
                    let e = v.editor.as_ref().unwrap().read(cx);
                    let line = e.cursor_position().line as usize;
                    let rows = e.visible_row_range().unwrap();
                    let off = line.abs_diff((rows.start + rows.end) / 2);
                    let place = if off < 3 { "" } else { ", not in the middle" };
                    format!("{}:{}{place}", v.path, line + 1)
                });
                let typing = app.input.read(cx).focus_handle(cx).is_focused(window);
                (file.unwrap_or_default(), typing, app.offers.dots.len())
            })
        };
        // Another thread's agent has to wait until the user is there.
        show(1, "src/a.rs", 150, cx);
        serve(200, cx);
        assert_eq!(seen(cx), (String::new(), true, 0));
        // Nothing opens, and the user types on.
        show(0, "src/a.rs", 150, cx);
        serve(200, cx);
        assert_eq!(seen(cx), (String::new(), true, 1));
        let pick = |cx: &mut gpui_kit::VisualTestContext| {
            app.update_in(cx, |app, window, cx| {
                app.pick_tab(PanelTab::Files, window, cx)
            });
            serve(300, cx);
        };
        app.update(cx, |app, _| app.settings.panel_max = false);
        pick(cx);
        assert_eq!(seen(cx), ("src/a.rs:150".into(), false, 0));
        // The turn ends, and the file is read again: the line stays where it is.
        app.update_in(cx, |app, window, cx| app.files_refresh(window, cx));
        serve(200, cx);
        assert_eq!(seen(cx), ("src/a.rs:150".into(), false, 0));
        // A line that the file did not have before, and one that is asked for twice.
        show(0, "src/a.rs", 250, cx);
        pick(cx);
        assert_eq!(seen(cx), ("src/a.rs:250".into(), false, 0));
        app.update_in(cx, |app, window, cx| {
            for _ in 0..2 {
                app.open_file_at("src/a.rs".into(), 99, 0, window, cx);
            }
        });
        serve(300, cx);
        assert_eq!(seen(cx), ("src/a.rs:100".into(), false, 0));
        // A line that is not there leads to the end.
        show(0, "src/b.rs", 5000, cx);
        pick(cx);
        assert_eq!(seen(cx).0, "src/b.rs:301, not in the middle");
    }

    #[core::prelude::v1::test]
    fn a_link_finds_its_heading() {
        let md =
            "# One\n[Set up & run](#set-up--run)\n```sh\n# Set up & run\n```\n## Set up & run\n";
        let at = heading(md, "set-up--run").unwrap();
        assert_eq!(&md[at..], "## Set up & run\n");
        assert_eq!(heading(md, "One"), Some(0));
        assert_eq!(heading(md, "two"), None);
        assert_eq!(heading("#tag\n", "tag"), None);
    }

    #[core::prelude::v1::test]
    fn hover_text_has_no_pictures() {
        let md = "é ![a](data:image/svg+xml,x) <IMG src=x> <image href=x> <i>b</i> [c](d)";
        assert_eq!(
            super::no_pictures(md),
            "é [a](data:image/svg+xml,x) < IMG src=x> < image href=x> <i>b</i> [c](d)"
        );
    }
}
