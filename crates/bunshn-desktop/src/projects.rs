//! Settings > Projects, and the order of the projects.

use bunshn_protocol::{Project, ProjectId, Request, UpdateMethod};
use gpui_kit::component::{
    Disableable as _, Selectable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    input::{InputEvent, Textarea, TextareaState},
    menu::DropdownMenu as _,
    radio::{Radio, RadioGroup},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::join::{LINK_ON_EACH, Link, link_choices};
use crate::keymap::{Cmd, hint};
use crate::menus::Renamed;
use crate::modelpick::PickTarget;
use crate::prefs::{Page, card, heading, row};
use crate::settings::{Group, NewOpens};
use crate::sidebar::{icon, project_tile};
use crate::theme::{self, Palette};
use crate::windows::KeepWindow as _;

/// The steering field of the unfolded project.
pub(crate) struct Steering {
    input: Entity<TextareaState>,
    of: Option<ProjectId>,
    /// What the server last said; the field differs from it once the user typed.
    shown: String,
    /// The field was on screen at the last draw.
    open: bool,
}

impl Steering {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<BunshnApp>) -> Self {
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(3, 12));
        cx.subscribe_at(&input, window, |app, _, ev: &InputEvent, _, cx| match ev {
            InputEvent::Blur => app.save_steering(cx),
            // The Save button comes and goes with what is typed.
            InputEvent::Change => cx.notify(),
            _ => {}
        })
        .detach();
        Self {
            input,
            of: None,
            shown: String::new(),
            open: false,
        }
    }
}

impl BunshnApp {
    /// Fill the field for the unfolded project. What the user typed stays, whatever arrives.
    fn sync_steering(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.open_project.as_ref();
        let Some(p) = self.projects.iter().find(|p| Some(&p.id) == open) else {
            return;
        };
        let (id, text) = (p.id.clone(), p.steering.clone());
        let other = self.prefs.steering.of.as_ref() != Some(&id);
        if other {
            self.save_steering(cx);
        } else if self.prefs.steering.shown == text {
            return;
        }
        let st = &mut self.prefs.steering;
        if other || st.input.read(cx).value().trim() == st.shown {
            st.input
                .update(cx, |s, cx| s.set_value(text.clone(), window, cx));
        }
        st.of = Some(id);
        st.shown = text;
    }

    /// Save when the field goes off screen (Settings closed, another page, the project folded):
    /// it may not lose focus then. `page`: the page with the field is shown.
    pub(crate) fn steering_left(&mut self, page: bool, cx: &mut Context<Self>) {
        let open = page && self.open_project == self.prefs.steering.of;
        if std::mem::replace(&mut self.prefs.steering.open, open) && !open {
            self.save_steering(cx);
            // The files may have changed when it is looked at again.
            self.prefs.offered = Default::default();
        }
    }

    /// The text to save, if the user changed it, and its project.
    fn steering_edit(&self, cx: &App) -> Option<(ProjectId, String)> {
        let st = &self.prefs.steering;
        let p = self
            .projects
            .iter()
            .find(|p| Some(&p.id) == st.of.as_ref())?;
        let text = st.input.read(cx).value().trim().to_owned();
        (text != st.shown && text != p.steering).then(|| (p.id.clone(), text))
    }

    /// The steering that was typed and is not saved, and its computer.
    pub(crate) fn unsaved_steering(&self, cx: &App) -> Option<(crate::env::EnvId, Request)> {
        let (project_id, text) = self.steering_edit(cx)?;
        let env = self.project_env.get(&project_id)?.clone();
        Some((env, Request::SetProjectSteering { project_id, text }))
    }

    fn save_steering(&mut self, cx: &mut Context<Self>) {
        if let Some((project_id, text)) = self.steering_edit(cx) {
            self.fire(Request::SetProjectSteering { project_id, text }, cx);
        }
    }

    /// The place in the list of the project above or below this one, on the same computer.
    pub(crate) fn project_beside(&self, id: &ProjectId, up: bool) -> Option<usize> {
        let ix = self.projects.iter().position(|p| &p.id == id)?;
        // One that is under another computer's entry has no row of its own to pass.
        let row = |i: &usize| {
            let p = &self.projects[*i];
            self.settings.group == Group::Environment
                || self.project_env.get(&p.id) != self.project_env.get(id)
                || self.joined.lead(&p.id) == &p.id
        };
        let beside = if up {
            (0..ix).rev().find(row)?
        } else {
            (ix + 1..self.projects.len()).find(row)?
        };
        let p = &self.projects[beside];
        let same = self.project_env.get(&p.id) == self.project_env.get(id);
        (same && p.main_thread().is_some()).then_some(beside)
    }

    pub(crate) fn move_project(&mut self, id: &ProjectId, up: bool, cx: &mut Context<Self>) {
        let ix = self.projects.iter().position(|p| &p.id == id);
        let (Some(ix), Some(beside)) = (ix, self.project_beside(id, up)) else {
            return;
        };
        self.projects.swap(ix, beside);
        let ids: Vec<_> = self.projects.iter().map(|p| p.id.clone()).collect();
        // The projects of a computer that is away keep their order.
        let order = &mut self.settings.project_order;
        order.retain(|p| !ids.contains(p));
        order.extend(ids);
        self.save_settings();
        cx.notify();
    }

    /// Settings > Projects with this project unfolded.
    pub(crate) fn open_project_settings(&mut self, id: ProjectId, cx: &mut Context<Self>) {
        self.card_opens(&id, cx);
        self.open_project = Some(id);
        self.open_settings(Page::Projects, cx);
    }

    pub(crate) fn page_projects(
        &mut self,
        pal: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.sync_steering(window, cx);
        self.sync_offered(cx);
        let mut page = div().child(
            div().flex().justify_end().mt(px(22.)).mb(px(8.)).child(
                Button::new("settings-add-project")
                    .icon(icon("plus"))
                    .label("Add project")
                    .small()
                    .on_click(cx.listener(|app, _, window, cx| app.open_add_project(window, cx))),
            ),
        );
        for env in &self.envs {
            let its = |p: &&Project| {
                p.main_thread().is_some()
                    && self.project_env.get(&p.id) == Some(&env.cfg.id)
                    // A joined entry is listed once, with its first computer.
                    && self.joined.lead(&p.id) == &p.id
            };
            let rows: Vec<_> = (self.projects.iter().enumerate())
                .filter(|(_, p)| its(p))
                .map(|(ix, p)| self.project_settings(pal, ix, p, cx))
                .collect();
            if rows.is_empty() {
                continue;
            }
            page = page
                .when(self.envs.len() > 1, |d| {
                    d.child(heading(&env.cfg.name, pal))
                })
                .child(card(pal, rows));
        }
        page.into_any_element()
    }

    /// A project's line, and its settings while it is unfolded.
    fn project_settings(
        &self,
        pal: &Palette,
        ix: usize,
        p: &Project,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The one of a joined entry whose settings are open.
        let shown = self.open_project.as_ref();
        let shown = shown.filter(|o| self.joined.lead(o) == &p.id);
        let open = shown.is_some();
        let joined = self.joined.is_joined(&p.id);
        let shift = |up: bool, cx: &mut Context<Self>| {
            let id = p.id.clone();
            let (name, glyph, tip) = if up {
                ("project-up", "arrow-up", "Move up")
            } else {
                ("project-down", "arrow-down", "Move down")
            };
            Button::new((name, ix))
                .icon(icon(glyph))
                .ghost()
                .xsmall()
                .tooltip(tip)
                .disabled(self.project_beside(&p.id, up).is_none())
                .on_click(cx.listener(move |app, _, _, cx| {
                    cx.stop_propagation();
                    app.move_project(&id, up, cx);
                }))
        };
        let id = p.id.clone();
        let computers = || {
            let members = self.joined.members(&p.id).iter();
            let names = members.map(|m| self.env_of_project(m).cfg.name.clone());
            names.collect::<Vec<_>>().join(" · ")
        };
        let folder = |p: &Project| p.folder().unwrap_or(crate::picker::NO_FOLDER).to_owned();
        let line = div()
            .id(("project-line", ix))
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(16.))
            .py(px(8.))
            .cursor_pointer()
            .on_click(cx.listener(move |app, _, _, cx| {
                let was = app.open_project.as_ref();
                let was = was.is_some_and(|o| app.joined.lead(o) == &id);
                app.open_project = (!was).then(|| app.preferred(&id));
                if !was {
                    app.card_opens(&id, cx);
                }
                cx.notify();
            }))
            .child(
                icon(if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                })
                .with_size(Size::Size(px(theme::glyph::SM)))
                .text_color(pal.muted_fg),
            )
            .child(project_tile(pal, ix, &p.name))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(theme::text::MD))
                            .font_weight(FontWeight::MEDIUM)
                            .child(p.name.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .font_family(theme::mono())
                            .text_size(px(theme::text::SM))
                            .text_color(pal.muted_fg)
                            .child(match () {
                                _ if joined => computers(),
                                _ if self.kept_only(&p.id) => {
                                    format!("{} is off", self.env_of_project(&p.id).cfg.name)
                                }
                                _ => folder(p),
                            }),
                    ),
            )
            .child(shift(true, cx))
            .child(shift(false, cx));
        // What each computer keeps for itself: pick whose.
        let part = shown.and_then(|id| self.projects.iter().find(|q| &q.id == id));
        let pick = part.filter(|_| joined).map(|part| {
            let buttons = self.joined.members(&p.id).iter().enumerate().map(|(i, m)| {
                let env = self.env_of_project(m);
                let m = m.clone();
                Button::new(("project-computer", i))
                    .label(env.cfg.name.clone())
                    .icon(icon(env.cfg.icon()))
                    .small()
                    .ghost()
                    .selected(m == part.id)
                    .disabled(!env.connected())
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.open_project = Some(m.clone());
                        cx.notify();
                    }))
            });
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .pl(px(38.))
                .pr(px(16.))
                .pb(px(4.))
                .child(div().flex().flex_wrap().gap(px(4.)).children(buttons))
        });
        div()
            .child(line)
            .children(pick)
            .children(part.map(|part| self.project_options(pal, part, cx)))
            .into_any_element()
    }

    fn project_options(&self, pal: &Palette, p: &Project, cx: &mut Context<Self>) -> Div {
        // Where it lives, when there is more than one place it could.
        let lives = (self.envs.len() > 1).then(|| {
            div()
                .px(px(2.))
                .child(self.render_computers(&p.id, true, pal, cx))
        });
        // Of a project kept by name no setting is known: none is shown, and none written.
        if self.kept_only(&p.id) {
            return div().pl(px(22.)).pb(px(8.)).children(lives);
        }
        let id = p.id.clone();
        let single = self.switch("set-single", p.single_thread, cx, move |app, on, _, cx| {
            let project_id = id.clone();
            app.fire(Request::SetProjectSingleThread { project_id, on }, cx);
        });
        // One main thread's sub-threads follow that thread.
        let announced = self.env_of_project(&p.id).runs.get().is_some();
        let runs = (announced && !p.single_thread).then(|| {
            let forget = self.project_runs(&p.id).map(|_| {
                Button::new("project-runs-clear")
                    .icon(icon("x"))
                    .ghost()
                    .xsmall()
                    .tooltip("Clear")
                    .on_click(cx.listener(|app, _, _, cx| app.set_project_runs(None, cx)))
            });
            let control = div()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(self.render_settings_pick(PickTarget::Project, 300., cx))
                .children(forget);
            row(pal, "New threads run on", None, control)
        });
        let id = p.id.clone();
        let update = RadioGroup::horizontal("update-method")
            .child(Radio::new("update-merge").label("Merge"))
            .child(Radio::new("update-rebase").label("Rebase"))
            .selected_index(Some((p.update_method == UpdateMethod::Rebase) as usize))
            .on_click(cx.listener(move |app, ix: &usize, _, cx| {
                let (project_id, method) =
                    (id.clone(), [UpdateMethod::Merge, UpdateMethod::Rebase][*ix]);
                app.fire(Request::SetUpdateMethod { project_id, method }, cx);
            }));
        let id = p.id.clone();
        let new_key = hint(Cmd::NewThread, cx).map(|k| format!("{k} in this project"));
        let opens = RadioGroup::horizontal("new-opens")
            .child(Radio::new("opens-default").label("Default thread"))
            .child(Radio::new("opens-fresh").label("Fresh thread"))
            .selected_index(Some(
                (self.settings.new_opens(&p.id.0) == NewOpens::Fresh) as usize,
            ))
            .on_click(cx.listener(move |app, ix: &usize, _, cx| {
                let opens = [NewOpens::Default, NewOpens::Fresh][*ix];
                app.settings.new_opens.insert(id.0.clone(), opens);
                app.save_settings();
                cx.notify();
            }));
        let id = p.id.clone();
        let on = !self.settings.quiet_projects.contains(&id);
        let above = self.switch("asks-above", on, cx, move |app, on, _, cx| {
            let quiet = &mut app.settings.quiet_projects;
            match on {
                true => quiet.remove(&id),
                false => quiet.insert(id.clone()),
            };
            app.below_sync(cx);
        });
        let (rename, folders, remove) = (p.id.clone(), p.id.clone(), p.id.clone());
        let link = self.link_of(&p.id).map(|link| {
            let button = Button::new("project-link").small();
            match link {
                Link::Unlink => {
                    let id = p.id.clone();
                    (button.icon(icon("unlink")).label("Unlink"))
                        .on_click(cx.listener(move |app, _, _, cx| app.show_apart(&id, cx)))
                        .into_any_element()
                }
                Link::Cannot(why) => button
                    .icon(icon("link"))
                    .label(format!("Link to another computer… ({why})"))
                    .disabled(true)
                    .into_any_element(),
                Link::Pick(choices) => {
                    let (app, id) = (cx.entity(), p.id.clone());
                    (button.icon(icon("link")).label("Link to another computer…"))
                        .tooltip(LINK_ON_EACH)
                        .dropdown_menu(move |menu, _, _| link_choices(&app, &id, &choices, menu))
                        .into_any_element()
                }
            }
        });
        div()
            .pl(px(22.))
            .pb(px(8.))
            .children(lives)
            .child(row(
                pal,
                "One main thread",
                Some(
                    "Keeps its main thread pinned; the agent there starts a sub-thread for each piece of work",
                ),
                single,
            ))
            .children(runs)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .px(px(16.))
                    .py(px(8.))
                    .child(
                        div()
                            .text_size(px(theme::text::MD))
                            .font_weight(FontWeight::MEDIUM)
                            .child("Steering"),
                    )
                    .child(
                        div()
                            .text_size(px(theme::text::SM))
                            .text_color(pal.muted_fg)
                            .child("Every agent in this project gets this with each prompt"),
                    )
                    .child(Textarea::new(&self.prefs.steering.input))
                    .when(self.steering_edit(cx).is_some(), |d| {
                        d.child(
                            div().flex().justify_end().child(
                                Button::new("project-steering-save")
                                    .label("Save")
                                    .small()
                                    .on_click(cx.listener(|app, _, _, cx| app.save_steering(cx))),
                            ),
                        )
                    }),
            )
            .child(self.action_settings(pal, p, cx))
            .children(self.brought_settings(pal, p, cx))
            .children(self.trust_settings(pal, p, cx))
            .children(self.copy_settings(pal, p, cx))
            .child(row(pal, "New thread opens", new_key.as_deref(), opens))
            .child(row(
                pal,
                "Update from the base with",
                Some(
                    "Merge adds a merge commit. Rebase makes the branch's commits again on top, with new ids",
                ),
                update,
            ))
            .child(row(
                pal,
                "Show requests in the threads above",
                Some(
                    "What a sub-thread asks can be answered in every thread above it. Set it on each device",
                ),
                above,
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .px(px(16.))
                    .py(px(8.))
                    .child(
                        Button::new("project-rename")
                            .icon(icon("pencil"))
                            .label("Rename…")
                            .small()
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.open_rename(Renamed::Project(rename.clone()), window, cx)
                            })),
                    )
                    .children(link)
                    .child(
                        Button::new("project-folders")
                            .icon(icon("folder-git-2"))
                            .label("Project folders…")
                            .small()
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.open_project_folders(folders.clone(), window, cx)
                            })),
                    )
                    .child(
                        Button::new("project-remove")
                            .icon(icon("trash"))
                            .label("Remove project…")
                            .small()
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.confirm_remove_project(remove.clone(), window, cx)
                            })),
                    ),
            )
    }
}
