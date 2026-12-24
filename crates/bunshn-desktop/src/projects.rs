//! Settings > Projects, and the order of the projects.

use bunshn_protocol::{Project, ProjectId, Request};
use gpui_kit::component::{
    Disableable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    radio::{Radio, RadioGroup},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::menus::Renamed;
use crate::prefs::{Page, card, heading, row};
use crate::settings::NewOpens;
use crate::sidebar::{icon, project_tile};
use crate::theme::{self, Palette};

impl BunshnApp {
    /// The place in the list of the project above or below this one, on the same computer.
    pub(crate) fn project_beside(&self, id: &ProjectId, up: bool) -> Option<usize> {
        let ix = self.projects.iter().position(|p| &p.id == id)?;
        let beside = if up { ix.checked_sub(1)? } else { ix + 1 };
        let p = self.projects.get(beside)?;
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
        self.open_project = Some(id);
        self.open_settings(Page::Projects, cx);
    }

    pub(crate) fn page_projects(&mut self, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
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
                p.main_thread().is_some() && self.project_env.get(&p.id) == Some(&env.cfg.id)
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
        let open = self.open_project.as_ref() == Some(&p.id);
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
        let line = div()
            .id(("project-line", ix))
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(16.))
            .py(px(8.))
            .cursor_pointer()
            .on_click(cx.listener(move |app, _, _, cx| {
                app.open_project = (app.open_project.as_ref() != Some(&id)).then(|| id.clone());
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
                            .child(p.path.clone()),
                    ),
            )
            .child(shift(true, cx))
            .child(shift(false, cx));
        div()
            .child(line)
            .when(open, |d| d.child(self.project_options(pal, p, cx)))
            .into_any_element()
    }

    fn project_options(&self, pal: &Palette, p: &Project, cx: &mut Context<Self>) -> Div {
        let id = p.id.clone();
        let single = self.switch("set-single", p.single_thread, cx, move |app, on, _, cx| {
            let project_id = id.clone();
            app.fire(Request::SetProjectSingleThread { project_id, on }, cx);
        });
        let id = p.id.clone();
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
        let (rename, folders, remove) = (p.id.clone(), p.id.clone(), p.id.clone());
        div()
            .pl(px(22.))
            .pb(px(8.))
            .child(row(
                pal,
                "One main thread",
                Some(
                    "Keeps a single pinned thread; its agent starts a sub-thread for each piece of work, and New thread opens it",
                ),
                single,
            ))
            // One main thread decides it.
            .when(!p.single_thread, |d| {
                d.child(row(
                    pal,
                    "New thread opens",
                    Some("Ctrl+N in this project"),
                    opens,
                ))
            })
            .child(
                div()
                    .flex()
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
