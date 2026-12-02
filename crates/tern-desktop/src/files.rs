//! Files tab: the thread's workspace as a lazy tree (one `ListDir` per opened folder), with
//! uncommitted files marked from git status, and a read-only viewer (gpui-kit `Editor`) that
//! takes the wide dock while a file is open.

use std::collections::{HashMap, HashSet};

use gpui_kit::component::{
    Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    input::{Editor, EditorState},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::{DirEntry, DirtyStatus, Request, Response, ThreadId};

use crate::TernApp;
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
}

pub(crate) struct Viewing {
    path: String,
    size: u64,
    truncated: bool,
    /// `None` while loading or for a binary file.
    editor: Option<Entity<EditorState>>,
    binary: bool,
    error: Option<String>,
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    }
}

/// Editor language from the extension (plain text when unknown).
fn language(path: &str) -> &'static str {
    match path
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "rs" => "rust",
        "py" => "python",
        "js" | "mjs" | "cjs" => "javascript",
        "ts" => "typescript",
        "tsx" => "tsx",
        "json" => "json",
        "toml" => "toml",
        "md" => "markdown",
        "go" => "go",
        "c" | "h" => "c",
        "cpp" | "cc" | "hpp" => "cpp",
        "sh" | "bash" => "bash",
        "html" => "html",
        "css" => "css",
        "yml" | "yaml" => "yaml",
        _ => "plaintext",
    }
}

fn size_label(n: u64) -> String {
    match n {
        0..=1023 => format!("{n} B"),
        1024..=1_048_575 => format!("{:.1} KB", n as f64 / 1024.),
        _ => format!("{:.1} MB", n as f64 / 1_048_576.),
    }
}

impl TernApp {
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
                let Some(v) = app.files.view.as_mut().filter(|v| v.path == path) else {
                    return;
                };
                match reply {
                    Some(Ok(Response::File(f))) => {
                        v.size = f.size;
                        v.truncated = f.truncated;
                        v.binary = f.text.is_none();
                        if let Some(text) = f.text {
                            match &v.editor {
                                Some(e) => e.update(cx, |s, cx| s.set_value(text, window, cx)),
                                None => {
                                    let lang = language(&path);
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
                        }
                    }
                    Some(Err(e)) => v.error = Some(e),
                    _ => {}
                }
                cx.notify();
            },
        );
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
        self.file_rows(&pal, "", root, 0, &mut rows, cx);
        let tree = div()
            .id("files-tree")
            .flex_none()
            .w(relative(0.32))
            .min_w(px(150.))
            .max_w(px(280.))
            .h_full()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(pal.border)
            .py_2()
            .px_1()
            .text_size(px(crate::theme::text::MD))
            .children(rows);
        div()
            .flex()
            .size_full()
            .child(tree)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(self.render_files_actions(cx))
                    .child(div().flex_1().min_h_0().child(self.render_file_view(&pal))),
            )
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
            })
            .child(div().flex_1())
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
    fn render_file_view(&self, pal: &Palette) -> AnyElement {
        let note = |text: String| {
            div()
                .p_4()
                .text_size(px(crate::theme::text::MD))
                .text_color(pal.muted_fg)
                .child(text)
                .into_any_element()
        };
        let Some(v) = &self.files.view else {
            return note("Pick a file to view it.".into());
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
            .into_any_element()
    }
}
