//! "Add project": a folder browser in a dialog, listing folders on the environment's machine
//! through `Request::BrowseFolders` (so it works the same for remote servers). Places on the
//! left, folders on the right (git repositories marked), an editable path for those who know it.
//! The same browser adds a folder to a project, from the dialog with the project's folders.

use bunshn_protocol::{FolderList, Project, ProjectId, Request, Response};
use gpui_kit::component::{
    Disableable as _, FocusableExt as _, Sizable as _, Size, WindowExt as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::env::{self, EnvId};
use crate::git::wait_for_reply;
use crate::net::Reply;
use crate::sidebar::icon;
use crate::theme::palette;

/// Said where the folder of a project would be.
pub(crate) const NO_FOLDER: &str = "No folder";

pub struct FolderPicker {
    app: WeakEntity<BunshnApp>,
    list: Option<FolderList>,
    /// Index into `list.folders`.
    selected: Option<usize>,
    path: Entity<InputState>,
    browse: Option<Task<()>>,
    busy: bool,
    error: Option<String>,
    env_id: EnvId,
    /// The project that gets the folder; `None` makes a new project of it.
    to: Option<ProjectId>,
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
pub(crate) fn leaf(path: &str) -> &str {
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
        env_id: EnvId,
        to: Option<ProjectId>,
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
            browse: None,
            busy: false,
            error: None,
            env_id,
            to,
        }
    }

    fn request(&self, req: Request, cx: &App) -> Option<async_channel::Receiver<Reply>> {
        self.app
            .read_with(cx, |app, _| app.env(&self.env_id)?.dispatch(req))
            .ok()
            .flatten()
    }

    fn browse_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let start = self
            .app
            .read_with(cx, |app, _| app.project_picker_start(&self.env_id))
            .ok()
            .flatten();
        self.go(start, window, cx);
    }

    fn switch_machine(&mut self, env_id: EnvId, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.env_id == env_id {
            return;
        }
        self.env_id = env_id;
        self.list = None;
        self.selected = None;
        self.path.update(cx, |i, cx| i.set_value("", window, cx));
        self.browse_start(window, cx);
    }

    fn go(&mut self, path: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.browse = None;
        let Some(reply) = self.request(Request::BrowseFolders { path }, cx) else {
            self.error = Some("Could not reach the selected machine".into());
            cx.notify();
            return;
        };
        self.error = None;
        self.browse = Some(wait_for_reply(reply, window, cx, |v, reply, window, cx| {
            v.browse = None;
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
        }));
        cx.notify();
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
        if self.busy || self.browse.is_some() {
            return;
        }
        let Some(path) = self.target() else { return };
        let req = match &self.to {
            None => Request::AddProject { path },
            Some(id) => {
                let project = self.app.read_with(cx, |a, _| a.project(id).cloned());
                let Some(p) = project.ok().flatten() else {
                    self.error = Some("The project is gone".into());
                    cx.notify();
                    return;
                };
                Request::SetProjectFolders {
                    project_id: p.id,
                    folders: p.folders.into_iter().chain([path]).collect(),
                }
            }
        };
        let Some(reply) = self.request(req, cx) else {
            self.error = Some("Could not reach the selected machine".into());
            cx.notify();
            return;
        };
        self.busy = true;
        self.error = None;
        cx.notify();
        let app = self.app.clone();
        let env_id = self.env_id.clone();
        wait_for_reply(reply, window, cx, move |v, reply, window, cx| match reply {
            Some(Ok(Response::Project(p))) => {
                window.close_dialog(cx);
                app.update(cx, |a, cx| a.project_added(env_id, p, window, cx))
                    .ok();
            }
            Some(Ok(Response::Ok)) => window.close_dialog(cx),
            Some(Err(e)) => {
                v.busy = false;
                v.error = Some(e);
                cx.notify();
            }
            _ => {
                v.busy = false;
                v.error = Some("The server did not answer".into());
                cx.notify();
            }
        })
        .detach();
    }

    fn machine_picker(&self, picker: WeakEntity<Self>, cx: &App) -> impl IntoElement {
        let label = self
            .app
            .read_with(cx, |app, _| {
                app.env(&self.env_id).map(|env| machine_name(&env.cfg))
            })
            .ok()
            .flatten()
            .unwrap_or_else(|| "Unavailable".into());
        machine_button(
            self.app.clone(),
            self.env_id.clone(),
            label,
            self.busy,
            palette(cx).muted_fg,
            move |env_id, window, cx| {
                picker
                    .update(cx, |v, cx| v.switch_machine(env_id, window, cx))
                    .ok();
            },
        )
    }
}

pub(crate) fn machine_name(cfg: &env::EnvConfig) -> SharedString {
    if cfg.id == env::LOCAL {
        "This computer".into()
    } else {
        cfg.name.clone().into()
    }
}

/// Shows the `selected` machine and lists them all; `pick` gets the one chosen instead.
pub(crate) fn machine_button(
    app: WeakEntity<BunshnApp>,
    selected: EnvId,
    label: SharedString,
    busy: bool,
    color: Hsla,
    pick: impl Fn(EnvId, &mut Window, &mut App) + Clone + 'static,
) -> impl IntoElement {
    Button::new("pick-machine")
        .text()
        .small()
        .font_weight(FontWeight::NORMAL)
        .text_color(color)
        .label(label.clone())
        .child(
            icon("chevron-down")
                .with_size(Size::Size(px(crate::theme::glyph::SM)))
                .text_color(color),
        )
        .accessibility_label(format!("Machine, {label}"))
        .tooltip("Change machine")
        .focus_ring(false)
        .focus_visible(|style| style.underline())
        .disabled(busy)
        .dropdown_menu(move |menu, _, cx| {
            let machines = app
                .read_with(cx, |app, _| {
                    app.envs
                        .iter()
                        .map(|env| (env.cfg.id.clone(), machine_name(&env.cfg), env.connected()))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            machines
                .into_iter()
                .fold(menu, |menu, (env_id, name, online)| {
                    let pick = pick.clone();
                    menu.item(
                        PopupMenuItem::new(name)
                            .checked(env_id == selected)
                            .disabled(!online)
                            .on_click(move |_, window, cx| pick(env_id.clone(), window, cx)),
                    )
                })
        })
}

struct FolderPickerTitle {
    picker: Entity<FolderPicker>,
}

impl Render for FolderPickerTitle {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let picker = self.picker.read(cx);
        div()
            .flex()
            .items_baseline()
            .gap(px(16.))
            .pr(px(24.))
            .pb(px(8.))
            .child(
                div()
                    .id("add-project-title")
                    .role(Role::Heading)
                    .whitespace_nowrap()
                    .child(match picker.to {
                        None => "Add project",
                        Some(_) => "Add folder",
                    }),
            )
            .when(picker.to.is_none(), |d| {
                d.child(picker.machine_picker(self.picker.downgrade(), cx))
            })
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
        let loading = self.browse.is_some();
        if loading && self.list.is_none() {
            rows = rows.child(div().p(px(12.)).child("Loading folders…"));
        }
        if let Some(l) = &self.list {
            if l.folders.is_empty() && !loading {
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
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.path).small().disabled(busy)),
                    ),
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
                    .child(match self.to {
                        None => {
                            "Double-click a folder to open it. For code in several repositories, add \
                             the folder around them, or add one here and the others with “Project \
                             folders”."
                        }
                        Some(_) => "Double-click a folder to open it.",
                    }),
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
                    .gap(px(8.))
                    .when(self.to.is_none(), |d| {
                        d.child(
                            Button::new("pick-none")
                                .ghost()
                                .label("Without a folder…")
                                .disabled(busy)
                                .on_click(cx.listener(|v, _, window, cx| {
                                    let env_id = v.env_id.clone();
                                    window.close_dialog(cx);
                                    let open = |a: &mut BunshnApp, cx: &mut Context<BunshnApp>| {
                                        a.open_new_project(env_id, window, cx)
                                    };
                                    v.app.update(cx, open).ok();
                                })),
                        )
                    })
                    .child(div().flex_1())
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
                            .disabled(busy || loading || target.is_none())
                            .on_click(cx.listener(|v, _, window, cx| v.add(window, cx))),
                    ),
            )
    }
}

/// The folders of a project: its own with the repositories in it, and those added to it.
struct ProjectFolders {
    app: WeakEntity<BunshnApp>,
    id: ProjectId,
    /// The repositories right inside the project's own folder.
    inside: Vec<String>,
    _look: Option<Task<()>>,
}

impl ProjectFolders {
    fn remove(&self, folder: &str, cx: &mut Context<Self>) {
        self.app
            .update(cx, |app, cx| {
                let Some(p) = app.project(&self.id) else {
                    return;
                };
                let req = Request::SetProjectFolders {
                    project_id: p.id.clone(),
                    folders: p.folders.iter().filter(|f| *f != folder).cloned().collect(),
                };
                app.fire(req, cx);
            })
            .ok();
    }
}

impl Render for ProjectFolders {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = palette(cx);
        let project: Option<Project> = self
            .app
            .read_with(cx, |app, _| app.project(&self.id).cloned())
            .ok()
            .flatten();
        let row = |glyph: &'static str, name: &str| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(30.))
                .px(px(8.))
                .text_size(px(crate::theme::text::MD))
                .child(icon(glyph).with_size(Size::Size(px(crate::theme::glyph::MD))))
                .child(div().flex_none().child(name.to_owned()))
        };
        let note = |text: String| {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(crate::theme::text::SM))
                .text_color(pal.muted_fg)
                .child(text)
        };
        let mut rows = div()
            .id("project-folders")
            .flex()
            .flex_col()
            .max_h(px(360.))
            .overflow_y_scroll();
        if let Some(p) = &project {
            let own = match p.folder() {
                Some(path) => row("folder", leaf(path))
                    .child(note(path.to_owned()))
                    .child(crate::sidebar::tag(&pal, "agents start here")),
                None => row("folder", NO_FOLDER)
                    .child(note("Each thread works in an empty one of its own".into())),
            };
            rows = rows.child(own).children(
                self.inside
                    .iter()
                    .map(|name| row("folder-git-2", name).pl(px(30.))),
            );
            for (i, f) in p.folders.iter().enumerate() {
                let folder = f.clone();
                rows = rows.child(
                    row("folder", leaf(f)).child(note(f.clone())).child(
                        Button::new(("drop-folder", i))
                            // Last in the tab order: the dialog focuses the first one, and Enter presses it.
                            .tab_index(1)
                            .icon(icon("x"))
                            .ghost()
                            .xsmall()
                            .tooltip("Take out of the project. The folder itself stays.")
                            .on_click(cx.listener(move |v, _, _, cx| v.remove(&folder, cx))),
                    ),
                );
            }
        }
        let id = self.id.clone();
        let app = self.app.clone();
        div().flex().flex_col().gap(px(12.)).child(rows).child(
            div()
                .flex()
                .justify_between()
                .child(
                    Button::new("add-folder")
                        .icon(icon("folder-plus"))
                        .label("Add folder")
                        .disabled(project.is_none())
                        .on_click(move |_, window, cx| {
                            app.update(cx, |app, cx| {
                                let env_id = app.env_of_project(&id).cfg.id.clone();
                                app.open_picker(env_id, Some(id.clone()), window, cx);
                            })
                            .ok();
                        }),
                )
                .child(
                    Button::new("folders-done")
                        .primary()
                        .label("Done")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                ),
        )
    }
}

impl BunshnApp {
    fn project_picker_start(&self, env_id: &str) -> Option<String> {
        self.projects
            .iter()
            .rev()
            .filter(|p| p.folder().is_some())
            .find(|p| self.project_env.get(&p.id).is_some_and(|id| id == env_id))
            .and_then(|p| {
                let t = p.path.trim_end_matches(['/', '\\']);
                t.rfind(['/', '\\']).map(|i| t[..=i].to_owned())
            })
    }

    pub(crate) fn open_add_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.view = crate::View::Chat;
        self.open_picker(self.add_env.clone(), None, window, cx);
    }

    fn open_picker(
        &mut self,
        env_id: EnvId,
        to: Option<ProjectId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let app = cx.entity().downgrade();
        let view = cx.new(|cx| FolderPicker::new(app, env_id, to, window, cx));
        let title = cx.new(|cx| {
            cx.observe(&view, |_, _, cx| cx.notify()).detach();
            FolderPickerTitle {
                picker: view.clone(),
            }
        });
        // After this update: the first listing reads the app to send its request.
        let first = view.clone();
        window.defer(cx, move |window, cx| {
            first.update(cx, |v, cx| v.browse_start(window, cx));
        });
        window.open_dialog(cx, move |d, _, _| {
            // Enter belongs to the path box (go there), not the dialog.
            d.title(title.clone())
                .w(px(720.))
                .on_ok(|_, _, _| false)
                .child(view.clone())
        });
    }

    /// The dialog with a project's folders.
    pub(crate) fn open_project_folders(
        &mut self,
        id: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.project(&id) else { return };
        let title = format!("{} folders", p.name);
        let path = p.folder().map(str::to_owned);
        let browse = path.and_then(|path| {
            let path = Some(path);
            let env = self.env_of_project(&id);
            env.dispatch(Request::BrowseFolders { path })
        });
        let app = cx.entity();
        let view = cx.new(|cx| {
            cx.observe(&app, |_, _, cx| cx.notify()).detach();
            let look = browse.map(|reply| {
                wait_for_reply(reply, window, cx, |v: &mut ProjectFolders, reply, _, cx| {
                    if let Some(Ok(Response::Folders(l))) = reply {
                        let repos = l.folders.into_iter().filter(|f| f.git);
                        v.inside = repos.map(|f| f.name).collect();
                        cx.notify();
                    }
                })
            });
            ProjectFolders {
                app: app.downgrade(),
                id,
                inside: Vec::new(),
                _look: look,
            }
        });
        window.open_dialog(cx, move |d, _, _| {
            d.title(title.clone()).w(px(520.)).child(view.clone())
        });
    }

    /// Ask for the name of a project without a folder, and make it.
    fn open_new_project(&mut self, env_id: EnvId, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
        let field = input.clone();
        let app = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, input, env_id) = (app.clone(), input.clone(), env_id.clone());
            alert
                .title("Project without a folder")
                .description(
                    "Each thread works in an empty folder of its own. You can add a folder later.",
                )
                .child(Input::new(&input))
                .confirm()
                .ok_text("Create")
                .cancel_text("Cancel")
                .on_ok(move |_, window, cx| {
                    let name = input.read(cx).value().trim().to_owned();
                    if name.is_empty() {
                        return false;
                    }
                    app.update(cx, |app, cx| {
                        app.new_project(env_id.clone(), name, window, cx)
                    });
                    true
                })
        });
        field.update(cx, |i, cx| i.focus(window, cx));
    }

    fn new_project(
        &mut self,
        env_id: EnvId,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reply = self
            .env(&env_id)
            .and_then(|env| env.dispatch(Request::NewProject { name }));
        let Some(reply) = reply else {
            self.error = Some("Could not reach the selected machine".into());
            cx.notify();
            return;
        };
        wait_for_reply(reply, window, cx, move |app, reply, window, cx| {
            match reply {
                Some(Ok(Response::Project(p))) => app.project_added(env_id, p, window, cx),
                Some(Err(e)) => app.error = Some(e),
                _ => app.error = Some("The server did not answer".into()),
            }
            cx.notify();
        })
        .detach();
    }

    /// A project was added: list it and open its default thread for a first prompt.
    fn project_added(
        &mut self,
        env_id: EnvId,
        p: bunshn_protocol::Project,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let thread = p.default_thread_id.clone();
        self.add_env = env_id.clone();
        self.put_project(env_id, p);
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
