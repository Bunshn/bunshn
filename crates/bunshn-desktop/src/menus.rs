//! The right-click menus of the sidebar's rows, and the rename dialog they open.

use bunshn_protocol::{ChildOf, ProjectId, Request, ThreadId};
use gpui_kit::component::{
    WindowExt as _,
    input::{Input, InputState},
    menu::{PopupMenu, PopupMenuItem},
};
use gpui_kit::*;

use crate::BunshnApp;
use crate::sidebar::icon;

/// What a thread's row offers. `Some` holds the present state, which the entry turns around.
#[derive(Clone, Copy)]
pub(crate) struct ThreadActs {
    pub pin: Option<bool>,
    pub settle: Option<bool>,
    pub archive: Option<bool>,
    pub delete: bool,
}

pub(crate) enum Renamed {
    Project(ProjectId),
    Thread(ThreadId),
    Environment(crate::env::EnvId),
}

/// A menu entry that acts on the app.
fn entry(
    app: &Entity<BunshnApp>,
    label: impl Into<SharedString>,
    glyph: &str,
    act: impl Fn(&mut BunshnApp, &mut Window, &mut Context<BunshnApp>) + 'static,
) -> PopupMenuItem {
    let app = app.clone();
    PopupMenuItem::new(label)
        .icon(icon(glyph))
        .on_click(move |_, window, cx| app.update(cx, |app, cx| act(app, window, cx)))
}

/// The menu of a project's row, on a right click and behind its "…".
pub(crate) fn project_menu(
    app: &Entity<BunshnApp>,
    id: &ProjectId,
    menu: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let a = app.read(cx);
    let Some(path) = a.project(id).map(|p| p.folder().map(str::to_owned)) else {
        return menu;
    };
    // In a joined entry, what is one computer's says which.
    let on = a
        .host_of(id)
        .map(|(name, _)| name.to_owned())
        .unwrap_or_default();
    let on_it = |label: &str, joint: &str| match on.is_empty() {
        true => label.to_owned(),
        false => format!("{} {joint} {on}…", label.trim_end_matches('…')),
    };
    let joined = a.joined.is_joined(id);
    // By hand, between computers only.
    let choices = if a.envs.len() > 1 {
        a.join_choices(id)
    } else {
        Vec::new()
    };
    let id = || id.clone();
    let (rename, folders, up, down, settings, remove) = (id(), id(), id(), id(), id(), id());
    let menu = menu
        .item(entry(app, "Rename…", "pencil", move |app, window, cx| {
            app.open_rename(Renamed::Project(rename.clone()), window, cx)
        }))
        .item(entry(
            app,
            on_it("Project folders…", "on"),
            "folder-git-2",
            move |app, window, cx| app.open_project_folders(folders.clone(), window, cx),
        ))
        .item(
            entry(app, "Move up", "arrow-up", move |app, _, cx| {
                app.move_project(&up, true, cx)
            })
            .disabled(a.project_beside(&id(), true).is_none()),
        )
        .item(
            entry(app, "Move down", "arrow-down", move |app, _, cx| {
                app.move_project(&down, false, cx)
            })
            .disabled(a.project_beside(&id(), false).is_none()),
        );
    let menu = match path {
        Some(path) => menu.item(entry(app, "Copy path", "copy", move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(path.clone()))
        })),
        None => menu,
    };
    let mut menu = menu.item(entry(app, "Settings…", "settings", move |app, _, cx| {
        app.open_project_settings(settings.clone(), cx)
    }));
    if joined {
        let apart = id();
        menu = menu.item(entry(app, "Show separately", "split", move |app, _, cx| {
            app.show_apart(&apart, cx)
        }));
    }
    if !choices.is_empty() {
        let (app, id) = (app.clone(), id());
        menu = menu.submenu("Same project as…", window, cx, move |menu, _, _| {
            choices.iter().fold(menu, |menu, (other, label)| {
                let (id, other) = (id.clone(), other.clone());
                menu.item(entry(&app, label.clone(), "folder", move |app, _, cx| {
                    app.join_by_hand(&id, &other, cx)
                }))
            })
        });
    }
    menu.separator().item(
        entry(
            app,
            on_it("Remove project…", "from"),
            "trash",
            move |app, window, cx| app.confirm_remove_project(remove.clone(), window, cx),
        )
        .danger(),
    )
}

/// The menu of a thread's row, on a right click.
pub(crate) fn thread_menu(
    app: &Entity<BunshnApp>,
    id: &ThreadId,
    acts: ThreadActs,
    mut menu: PopupMenu,
    cx: &App,
) -> PopupMenu {
    let a = app.read(cx);
    let Some(t) = a.threads.iter().find(|t| &t.id == id) else {
        return menu;
    };
    let tid = id.clone();
    menu = menu.item(entry(app, "Rename…", "pencil", move |app, window, cx| {
        app.open_rename(Renamed::Thread(tid.clone()), window, cx)
    }));
    if let Some(on) = acts.pin {
        let tid = id.clone();
        let label = if on { "Unpin" } else { "Pin to top" };
        menu = menu.item(entry(app, label, "pin", move |app, _, cx| {
            app.pin(tid.clone(), !on, cx)
        }));
    }
    if !t.archived {
        let (spawn, fork) = (id.clone(), id.clone());
        menu = menu
            .item(
                entry(
                    app,
                    "New sub-thread",
                    "list-tree",
                    move |app, window, cx| {
                        app.child_draft(ChildOf::Spawn(spawn.clone()), None, window, cx)
                    },
                )
                .disabled(a.dictating_main()),
            )
            .item(
                entry(app, "Fork thread", "git-fork", move |app, window, cx| {
                    app.child_draft(ChildOf::Fork(fork.clone(), None), None, window, cx)
                })
                .disabled(a.dictating_main()),
            );
    }
    // In a flat list no row stands for the project.
    if let Some(p) = a.project(&t.project_id) {
        let pid = p.id.clone();
        menu = menu.item(entry(
            app,
            "Project settings…",
            "settings",
            move |app, _, cx| app.open_project_settings(pid.clone(), cx),
        ));
    }
    if a.can_merge(t) {
        let tid = id.clone();
        menu = menu.item(entry(
            app,
            "Merge into parent",
            "git-merge",
            move |app, window, cx| app.merge_into_parent(tid.clone(), window, cx),
        ));
    }
    menu = menu.separator();
    if let Some(on) = acts.settle {
        let tid = id.clone();
        let (label, glyph) = if on {
            ("Reopen", "circle-check")
        } else {
            ("Settle", "check")
        };
        menu = menu.item(entry(app, label, glyph, move |app, _, cx| {
            app.settle(tid.clone(), !on, cx)
        }));
    }
    if let Some(on) = acts.archive {
        let tid = id.clone();
        let (label, glyph) = if on {
            ("Restore", "archive-restore")
        } else {
            ("Archive", "archive")
        };
        menu = menu.item(entry(app, label, glyph, move |app, _, cx| {
            app.archive(tid.clone(), !on, cx)
        }));
    }
    if acts.delete {
        let tid = id.clone();
        let delete = entry(app, "Delete thread…", "trash", move |app, window, cx| {
            app.confirm_delete_thread(tid.clone(), window, cx)
        });
        menu = menu.item(delete.danger());
    }
    menu
}

impl BunshnApp {
    pub(crate) fn open_rename(
        &mut self,
        what: Renamed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (title, name) = match &what {
            Renamed::Project(id) => ("Rename project", self.project(id).map(|p| p.name.clone())),
            Renamed::Thread(id) => {
                let thread = self.threads.iter().find(|t| &t.id == id);
                ("Rename thread", thread.map(|t| t.title.clone()))
            }
            Renamed::Environment(id) => (
                "Rename environment",
                self.env(id).map(|e| e.cfg.name.clone()),
            ),
        };
        let Some(name) = name else { return };
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_value(name.clone(), window, cx);
            input
        });
        let field = input.clone();
        let app = cx.entity();
        let what = std::rc::Rc::new(what);
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, input) = (app.clone(), input.clone());
            let (what, old) = (what.clone(), name.clone());
            alert
                .title(title)
                .child(Input::new(&input))
                .confirm()
                .ok_text("Rename")
                .cancel_text("Cancel")
                .on_ok(move |_, window, cx| {
                    let name = input.read(cx).value().trim().to_owned();
                    if name.is_empty() {
                        return false;
                    }
                    if name != old {
                        let req = match &*what {
                            Renamed::Environment(id) => {
                                app.update(cx, |app, cx| {
                                    app.rename_environment(id, &name, window, cx)
                                });
                                return true;
                            }
                            // A joined entry is renamed on every computer that is there.
                            Renamed::Project(id) => {
                                app.update(cx, |app, cx| app.rename_project(id, &name, cx));
                                return true;
                            }
                            Renamed::Thread(id) => Request::RenameThread {
                                thread_id: id.clone(),
                                title: name,
                            },
                        };
                        app.update(cx, |app, cx| app.fire(req, cx));
                    }
                    true
                })
        });
        field.update(cx, |i, cx| i.focus(window, cx));
    }
}
