//! "Add project": a folder browser in a dialog, listing folders on the environment's machine
//! through `Request::BrowseFolders` (so it works the same for remote servers). Places on the
//! left, folders on the right (git repositories marked), an editable path for those who know it.

use bunshn_protocol::{FolderList, Request, Response};
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::git::ask;
use crate::sidebar::icon;
use crate::theme::palette;

pub struct FolderPicker {
    app: WeakEntity<BunshnApp>,
    list: Option<FolderList>,
    /// Index into `list.folders`.
    selected: Option<usize>,
    path: Entity<InputState>,
    loading: bool,
    busy: bool,
    error: Option<String>,
    /// The environment the project is added to.
    env_name: String,
}

/// `name` inside `dir`, with the separator the server's paths already use.
pub fn join(dir: &str, name: &str) -> String {
    let sep = if dir.contains('\\') { '\\' } else { '/' };
    if dir.ends_with(['/', '\\']) {
        format!("{dir}{name}")
    } else {
        format!("{dir}{sep}{name}")
    }
}

/// The last part of a path ("C:\" stays itself).
fn leaf(path: &str) -> &str {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty() && !s.ends_with(':'))
        .unwrap_or(path)
}

fn place_glyph(name: &str) -> &'static str {
    match name {
        "Home" => "house",
        "Desktop" => "monitor",
        "Documents" => "file-text",
        "Downloads" => "download",
        _ => "hard-drive",
    }
}

impl FolderPicker {
    fn new(
        app: WeakEntity<BunshnApp>,
        env_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let path = cx.new(|cx| InputState::new(window, cx).placeholder("Folder path"));
        cx.subscribe_in(&path, window, |v, s, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                let p = s.read(cx).value().trim().to_owned();
                v.go(Some(p), window, cx);
            }
        })
        .detach();
        Self {
            app,
            list: None,
            selected: None,
            path,
            loading: false,
            busy: false,
            error: None,
            env_name,
        }
    }

    fn go(&mut self, path: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.loading = true;
        self.error = None;
        cx.notify();
        ask(
            &self.app.clone(),
            Request::BrowseFolders { path },
            window,
            cx,
            |v, reply, window, cx| {
                v.loading = false;
                match reply {
                    Some(Ok(Response::Folders(l))) => {
                        let p = l.path.clone();
                        v.path.update(cx, |i, cx| i.set_value(p, window, cx));
                        v.list = Some(l);
                        v.selected = None;
                    }
                    Some(Err(e)) => v.error = Some(e),
                    _ => v.error = Some("The server did not answer".into()),
                }
                cx.notify();
            },
        );
    }

    /// The folder "Add" would add: the selected one, else the one shown.
    fn target(&self) -> Option<String> {
        let l = self.list.as_ref()?;
        Some(match self.selected.and_then(|i| l.folders.get(i)) {
            Some(f) => join(&l.path, &f.name),
            None => l.path.clone(),
        })
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.target() else { return };
        self.busy = true;
        self.error = None;
        cx.notify();
        let app = self.app.clone();
        ask(
            &self.app.clone(),
            Request::AddProject { path },
            window,
            cx,
            move |v, reply, window, cx| match reply {
                Some(Ok(Response::Project(p))) => {
                    window.close_dialog(cx);
                    app.update(cx, |a, cx| a.project_added(p, window, cx)).ok();
                }
                Some(Err(e)) => {
                    v.busy = false;
                    v.error = Some(e);
                    cx.notify();
                }
                _ => {
                    v.busy = false;
                    cx.notify();
                }
            },
        );
    }
}

impl Render for FolderPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = palette(cx);
        let glyph = |name: &'static str| {
            icon(name).with_size(gpui_kit::component::Size::Size(px(crate::theme::glyph::MD)))
        };
        let parent = self.list.as_ref().and_then(|l| l.parent.clone());
        let current = self.list.as_ref().map(|l| l.path.clone());
        let places = self
            .list
            .as_ref()
            .map(|l| l.places.clone())
            .unwrap_or_default();
        let mut side = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(170.))
            .gap(px(2.))
            .pr(px(8.))
            .border_r_1()
            .border_color(pal.border);
        for (i, p) in places.into_iter().enumerate() {
            let on = current.as_deref() == Some(p.path.as_str());
            let path = p.path.clone();
            side = side.child(
                div()
                    .id(("place", i))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(28.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(crate::theme::text::MD))
                    .when(on, |d| d.bg(pal.accent).font_weight(FontWeight::MEDIUM))
                    .when(!on, |d| d.hover(|s| s.bg(pal.accent.opacity(0.5))))
                    .child(glyph(place_glyph(&p.name)))
                    .child(div().truncate().child(p.name))
                    .on_click(
                        cx.listener(move |v, _, window, cx| v.go(Some(path.clone()), window, cx)),
                    ),
            );
        }
        let mut rows = div()
            .id("folders")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .pl(px(8.));
        if let Some(l) = &self.list {
            if l.folders.is_empty() && !self.loading {
                rows = rows.child(
                    div()
                        .p(px(12.))
                        .text_size(px(crate::theme::text::MD))
                        .text_color(pal.muted_fg)
                        .child("No folders here. Add this one, or go up."),
                );
            }
            for (i, f) in l.folders.iter().enumerate() {
                let on = self.selected == Some(i);
                let path = join(&l.path, &f.name);
                rows = rows.child(
                    div()
                        .id(("folder", i))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(8.))
                        .h(px(28.))
                        .px(px(8.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .text_size(px(crate::theme::text::MD))
                        .when(on, |d| d.bg(pal.accent))
                        .when(!on, |d| d.hover(|s| s.bg(pal.accent.opacity(0.5))))
                        .child(glyph(if f.git { "folder-git-2" } else { "folder" }))
                        .child(div().flex_1().min_w_0().truncate().child(f.name.clone()))
                        .when(f.git, |d| {
                            d.child(
                                div()
                                    .text_size(px(crate::theme::text::XS))
                                    .text_color(pal.muted_fg)
                                    .child("git"),
                            )
                        })
                        .on_click(cx.listener(move |v, ev: &ClickEvent, window, cx| {
                            if ev.click_count() >= 2 {
                                v.go(Some(path.clone()), window, cx);
                            } else {
                                v.selected = Some(i);
                                cx.notify();
                            }
                        })),
                );
            }
        }
        let target = self.target();
        let add_label = match target.as_deref() {
            Some(t) => format!("Add “{}”", leaf(t)),
            None => "Add".to_owned(),
        };
        let busy = self.busy;
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new("pick-up")
                            .icon(icon("arrow-up"))
                            .small()
                            .ghost()
                            .tooltip("Up one folder")
                            .disabled(parent.is_none() || busy)
                            .on_click(cx.listener(move |v, _, window, cx| {
                                v.go(parent.clone(), window, cx)
                            })),
                    )
                    .child(div().flex_1().child(Input::new(&self.path).small())),
            )
            .child(
                div()
                    .flex()
                    .h(px(360.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(pal.border)
                    .p(px(6.))
                    .child(side)
                    .child(rows),
            )
            .child(
                div()
                    .text_size(px(crate::theme::text::SM))
                    .text_color(pal.muted_fg)
                    .child(format!(
                        "Pick the folder that holds your code. Double-click a folder to open it. Folders on {}.",
                        self.env_name
                    )),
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
                        Button::new("pick-cancel")
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("pick-add")
                            .primary()
                            .icon(icon("folder-plus"))
                            .label(add_label)
                            .loading(busy)
                            .disabled(busy || target.is_none())
                            .on_click(cx.listener(|v, _, window, cx| v.add(window, cx))),
                    ),
            )
    }
}

impl BunshnApp {
    /// Open the folder browser for adding a project to `add_env`, starting next to the last
    /// project there (or the home folder).
    pub(crate) fn open_add_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.view = crate::View::Chat;
        let env = self.add_env.clone();
        let start = self
            .projects
            .iter()
            .rev()
            .find(|p| self.project_env.get(&p.id) == Some(&env))
            .and_then(|p| {
                let t = p.path.trim_end_matches(['/', '\\']);
                t.rfind(['/', '\\']).map(|i| t[..=i].to_owned())
            });
        let env_name = self
            .env(&env)
            .map_or_else(|| "this computer".to_owned(), |e| e.cfg.name.clone());
        let app = cx.entity().downgrade();
        let view = cx.new(|cx| FolderPicker::new(app, env_name, window, cx));
        // After this update: the first listing reads the app to send its request.
        let first = view.clone();
        window.defer(cx, move |window, cx| {
            first.update(cx, |v, cx| v.go(start, window, cx));
        });
        window.open_dialog(cx, move |d, _, _| {
            // Enter belongs to the path box (go there), not the dialog.
            d.title("Add project")
                .w(px(720.))
                .on_ok(|_, _, _| false)
                .child(view.clone())
        });
    }

    /// A project was added: list it and open its default thread for a first prompt.
    pub(crate) fn project_added(
        &mut self,
        p: bunshn_protocol::Project,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let thread = p.default_thread_id.clone();
        crate::upsert(&mut self.projects, p, |p| &p.id);
        self.select(thread, window, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{join, leaf};

    #[core::prelude::v1::test]
    fn paths() {
        assert_eq!(join(r"C:\Users\d", "code"), r"C:\Users\d\code");
        assert_eq!(join(r"C:\", "code"), r"C:\code");
        assert_eq!(join("/home/d", "code"), "/home/d/code");
        assert_eq!(join("/", "srv"), "/srv");
        assert_eq!(leaf(r"C:\Users\d\code"), "code");
        assert_eq!(leaf("/home/d/"), "d");
        assert_eq!(leaf(r"C:\"), r"C:\");
    }
}
