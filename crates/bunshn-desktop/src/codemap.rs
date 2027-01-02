//! The list of names in the Files tab: the server's tree-sitter index of the thread's workspace.
//! With no query it is the code map (files ranked by how much of the project uses what they
//! define, each with its definitions); a query searches symbol names. Clicking a symbol opens it
//! beside the list.

use std::collections::HashSet;
use std::time::Duration;

use bunshn_protocol::{CodeFile, CodeSymbol, Request, Response, ThreadId};
use gpui_kit::component::{
    Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::settings::PanelTab;
use crate::sidebar::icon;
use crate::theme::{Palette, palette, text};

/// A list narrower than this has names only, px.
const WIDE: f32 = 340.;
/// Files shown per page of the map.
const PAGE: usize = 40;

pub(crate) struct CodeState {
    /// Files changed on disk while the list was hidden; the map is re-read when it is shown.
    pub stale: bool,
    pub(crate) thread: Option<ThreadId>,
    map: Option<Vec<CodeFile>>,
    pub(crate) loading: bool,
    error: Option<String>,
    pub(crate) query: Entity<InputState>,
    /// The query the results answer.
    results: Option<(String, Vec<CodeSymbol>)>,
    /// Bumped per keystroke; a search runs only if no newer one came within the debounce.
    typed: u64,
    expanded: HashSet<String>,
    shown: usize,
}

impl CodeState {
    fn query(
        typed: SharedString,
        window: &mut Window,
        cx: &mut Context<BunshnApp>,
    ) -> Entity<InputState> {
        let query = cx.new(|cx| {
            let input = InputState::new(window, cx).placeholder("Find a name");
            input.default_value(typed)
        });
        cx.subscribe(&query, |app, _, ev: &InputEvent, cx| {
            if let InputEvent::Change = ev {
                app.code_typed(cx);
            }
        })
        .detach();
        query
    }

    /// The box is drawn in `window` from now on.
    pub(crate) fn house(&mut self, window: &mut Window, cx: &mut Context<BunshnApp>) {
        let typed = self.query.read(cx).value();
        self.query = Self::query(typed, window, cx);
    }

    pub(crate) fn new(window: &mut Window, cx: &mut Context<BunshnApp>) -> Self {
        let query = Self::query(SharedString::default(), window, cx);
        Self {
            stale: false,
            thread: None,
            map: None,
            loading: false,
            error: None,
            query,
            results: None,
            typed: 0,
            expanded: HashSet::new(),
            shown: PAGE,
        }
    }
}

/// A short tag and its colour for a symbol kind.
pub(crate) fn kind_tag(pal: &Palette, kind: &str, signature: &str) -> (&'static str, Hsla) {
    // Grammars tag Rust structs, enums and traits as classes and interfaces; say which.
    let sig = format!(" {signature}");
    for (word, tag) in [
        (" struct ", "struct"),
        (" enum ", "enum"),
        (" trait ", "trait"),
    ] {
        if sig.contains(word) {
            return (tag, pal.warning_fg);
        }
    }
    match kind {
        "function" => ("fn", pal.info_fg),
        "method" => ("fn", pal.info_fg),
        "class" => ("cls", pal.warning_fg),
        "interface" => ("int", pal.warning_fg),
        "type" => ("type", pal.warning_fg),
        "module" => ("mod", pal.success_fg),
        "macro" => ("mac", pal.error_fg),
        "constant" => ("const", pal.error_fg),
        _ => ("sym", pal.muted_fg),
    }
}

fn split_path(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some((dir, name)) => (dir, name),
        None => ("", path),
    }
}

impl BunshnApp {
    /// Load the selected thread's code map when the list of names is showing and it is not loaded.
    pub(crate) fn code_sync(&mut self, cx: &mut Context<Self>) {
        if !self.settings.files_by_name || !self.settings.places.on_show(PanelTab::Files) {
            return;
        }
        if self.code.thread != self.selected {
            self.code.thread = self.selected.clone();
            self.code.map = None;
            self.code.results = None;
            self.code.error = None;
            self.code.expanded.clear();
            self.code.shown = PAGE;
            self.code.loading = false;
            self.code_search(cx);
        }
        let stale = !self.code.loading && std::mem::take(&mut self.code.stale);
        if (self.code.map.is_none() || stale) && !self.code.loading {
            self.code_fetch(cx);
        }
    }

    /// Files lists names, or files.
    pub(crate) fn list_by_name(&mut self, names: bool, cx: &mut Context<Self>) {
        self.settings.files_by_name = names;
        self.save_settings();
        self.code_sync(cx);
        cx.notify();
    }

    /// Re-read the map (files changed on disk).
    pub(crate) fn code_refresh(&mut self, cx: &mut Context<Self>) {
        if self.code.thread.is_some() && !self.code.loading {
            self.code_fetch(cx);
        }
    }

    fn code_fetch(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.code.thread.clone() else {
            return;
        };
        self.code.loading = true;
        cx.notify();
        let req = Request::CodeMap {
            thread_id: id.clone(),
        };
        self.request(req, cx, move |app, reply, cx| {
            if app.code.thread.as_ref() != Some(&id) {
                return;
            }
            app.code.loading = false;
            match reply {
                Some(Ok(Response::CodeMap(files))) => {
                    app.code.map = Some(files);
                    app.code.error = None;
                }
                Some(Err(e)) => app.code.error = Some(e),
                _ => {}
            }
            cx.notify();
        });
    }

    /// The definitions of a file that came without them: a big map has only the best files'.
    fn code_outline(&self, path: String, cx: &mut Context<Self>) {
        let Some(id) = self.code.thread.clone() else {
            return;
        };
        let req = Request::CodeOutline {
            thread_id: id.clone(),
            path: path.clone(),
        };
        self.request(req, cx, move |app, reply, cx| {
            let Some(Ok(Response::Symbols(mut found))) = reply else {
                return;
            };
            found.retain(|s| s.depth <= 1);
            let mut files = app.code.map.iter_mut().flatten();
            if app.code.thread.as_ref() == Some(&id)
                && let Some(f) = files.find(|f| f.path == path)
            {
                f.symbols = found;
                cx.notify();
            }
        });
    }

    fn code_typed(&mut self, cx: &mut Context<Self>) {
        self.code.typed += 1;
        let typed = self.code.typed;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.code.typed == typed {
                    app.code_search(cx);
                }
            });
        })
        .detach();
    }

    fn code_search(&mut self, cx: &mut Context<Self>) {
        let query = self.code.query.read(cx).value().trim().to_string();
        let Some(id) = self.code.thread.clone() else {
            return;
        };
        if query.is_empty() {
            self.code.results = None;
            cx.notify();
            return;
        }
        let req = Request::CodeSearch {
            thread_id: id.clone(),
            query: query.clone(),
        };
        self.request(req, cx, move |app, reply, cx| {
            // A newer query may have been answered first, or another thread opened.
            if app.code.thread != Some(id) || app.code.query.read(cx).value().trim() != query {
                return;
            }
            match reply {
                Some(Ok(Response::Symbols(found))) => app.code.results = Some((query, found)),
                Some(Err(e)) => app.code.error = Some(e),
                _ => {}
            }
            cx.notify();
        });
    }

    /// The list of names, `width` px wide.
    pub(crate) fn render_names(&self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let find = div()
            .flex_none()
            .p_2()
            .child(Input::new(&self.code.query).small().cleanable(true));
        let note = |s: String| {
            div()
                .p_4()
                .text_size(px(text::MD))
                .text_color(pal.muted_fg)
                .child(s)
                .into_any_element()
        };
        let body: AnyElement = if let Some(e) = &self.code.error {
            note(e.clone())
        } else if let Some((q, found)) = &self.code.results {
            if found.is_empty() {
                note(format!("No symbol matches “{q}”."))
            } else {
                div()
                    .py_1()
                    .children(
                        found
                            .iter()
                            .enumerate()
                            .map(|(i, s)| self.symbol_row(&pal, ("hit", i), s, 0, true, cx)),
                    )
                    .into_any_element()
            }
        } else {
            match &self.code.map {
                None => note("Indexing…".into()),
                Some(files) if files.is_empty() => note("No symbols".into()),
                Some(files) => self.render_map(&pal, files, width >= WIDE, cx),
            }
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(find)
            .child(
                div()
                    .id("code-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
            .into_any_element()
    }

    fn render_map(
        &self,
        pal: &Palette,
        files: &[CodeFile],
        wide: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let viewed = self.files.shown_path();
        let defs: u32 = files.iter().map(|f| f.defs).sum();
        let mut rows = vec![
            div()
                .px_3()
                .pt_2()
                .pb_1()
                .text_size(px(text::SM))
                .text_color(pal.muted_fg)
                .child(format!(
                    "{} files · {defs} definitions · most used first",
                    files.len()
                ))
                .into_any_element(),
        ];
        for (i, f) in files.iter().take(self.code.shown).enumerate() {
            let open = self.code.expanded.contains(&f.path);
            let (dir, name) = split_path(&f.path);
            let p = f.path.clone();
            let left_out = f.symbols.is_empty() && f.defs > 0;
            rows.push(
                div()
                    .id(("code-file", i))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(28.))
                    .mx_1()
                    .px_2()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .map(|d| match viewed.as_ref() == Some(&f.path) {
                        true => d.bg(pal.accent),
                        false => d.hover(|s| s.bg(pal.accent.opacity(0.5))),
                    })
                    .tooltip(crate::panel::tip(f.path.clone()))
                    .text_size(px(text::MD))
                    .child(
                        icon(if open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        })
                        .with_size(Size::Size(px(crate::theme::glyph::SM)))
                        .text_color(pal.muted_fg),
                    )
                    .child(
                        icon("file-code")
                            .with_size(Size::Size(px(crate::theme::glyph::MD)))
                            .text_color(pal.muted_fg),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(6.))
                            .items_baseline()
                            .child(
                                div()
                                    .map(|d| match wide {
                                        true => d.flex_none(),
                                        false => d.min_w_0().truncate(),
                                    })
                                    .text_color(pal.foreground)
                                    .child(name.to_owned()),
                            )
                            .when(wide, |d| {
                                d.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(text::SM))
                                        .text_color(pal.muted_fg)
                                        .child(dir.to_owned()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(text::SM))
                            .text_color(pal.muted_fg)
                            .child(f.defs.to_string()),
                    )
                    // Importance against the top file.
                    .when(wide, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .w(px(48.))
                                .h(px(4.))
                                .rounded_full()
                                .bg(pal.muted)
                                .child(
                                    div()
                                        .h_full()
                                        .rounded_full()
                                        .bg(pal.primary)
                                        .w(px(48. * f.rank.clamp(0.04, 1.))),
                                ),
                        )
                    })
                    .on_click(cx.listener(move |app, _, _, cx| {
                        if !app.code.expanded.remove(&p) {
                            app.code.expanded.insert(p.clone());
                            if left_out {
                                app.code_outline(p.clone(), cx);
                            }
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
            );
            if open {
                for (j, s) in f.symbols.iter().enumerate() {
                    rows.push(self.symbol_row(pal, ("sym", i * 10_000 + j), s, 1, false, cx));
                }
            }
        }
        if files.len() > self.code.shown {
            rows.push(
                div()
                    .px_3()
                    .py_2()
                    .child(
                        Button::new("code-more")
                            .label(format!(
                                "Show more ({} left)",
                                files.len() - self.code.shown
                            ))
                            .ghost()
                            .small()
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.code.shown += PAGE;
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
        }
        div().pb_2().children(rows).into_any_element()
    }

    /// One definition: kind tag, name, signature and uses; `with_path` adds where it lives.
    fn symbol_row(
        &self,
        pal: &Palette,
        id: (&'static str, usize),
        s: &CodeSymbol,
        indent: u32,
        with_path: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (tag, color) = kind_tag(pal, &s.kind, &s.signature);
        let (path, line) = (s.path.clone(), s.line);
        let sig = s.signature.trim().to_string();
        div()
            .id(ElementId::NamedInteger(id.0.into(), id.1 as u64))
            .flex()
            .flex_col()
            .mx_1()
            .py(px(3.))
            .pl(px(10.
                + 16.
                    * (indent + if with_path { 0 } else { s.depth }) as f32))
            .pr_2()
            .rounded(px(5.))
            .cursor_pointer()
            .hover(|st| st.bg(pal.accent.opacity(0.5)))
            .tooltip(crate::panel::tip(format!("{path}:{}\n{sig}", line + 1)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(text::MD))
                    .child(
                        div()
                            .flex_none()
                            .w(px(42.))
                            .font_family(crate::theme::mono())
                            .text_size(px(text::XS))
                            .text_color(color)
                            .child(tag),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(crate::theme::mono())
                            .text_color(pal.foreground)
                            .child(s.name.clone()),
                    )
                    .child(div().flex_1())
                    .when(s.refs > 0, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_size(px(text::SM))
                                .text_color(pal.muted_fg)
                                .child(format!(
                                    "{} use{}",
                                    s.refs,
                                    if s.refs == 1 { "" } else { "s" }
                                )),
                        )
                    }),
            )
            .child(
                div()
                    .pl(px(48.))
                    .min_w_0()
                    .truncate()
                    .font_family(crate::theme::mono())
                    .text_size(px(text::SM))
                    .text_color(pal.muted_fg)
                    .when(with_path, |d| {
                        d.child(format!("{}:{}  ", s.path, s.line + 1))
                    })
                    .when(!with_path && sig != s.name, |d| d.child(sig)),
            )
            .on_click(cx.listener(move |app, _, window, cx| {
                app.open_file_at(path.clone(), line, 0, window, cx)
            }))
            .into_any_element()
    }
}
