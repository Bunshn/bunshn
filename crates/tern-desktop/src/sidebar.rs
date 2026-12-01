//! Project/thread sidebar.

use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::Input,
    label::Label,
    sidebar::{Sidebar, SidebarGroup, SidebarMenu, SidebarMenuItem},
    spinner::Spinner,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::{Provider, Request, Response, ThreadId, ThreadStatus};

use crate::TernApp;

impl TernApp {
    pub(crate) fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let warning = cx.theme().warning;
        let muted = cx.theme().muted_foreground;
        let groups = self.projects.iter().map(|project| {
            let mut threads: Vec<_> = self
                .threads
                .iter()
                .filter(|t| t.project_id == project.id)
                .collect();
            // Default thread first; the rest keep their order.
            threads.sort_by_key(|t| t.id != project.default_thread_id);
            let mut items: Vec<SidebarMenuItem> =
                threads
                    .into_iter()
                    .map(|t| {
                        let id = t.id.clone();
                        let is_default = t.id == project.default_thread_id;
                        let status = t.status;
                        SidebarMenuItem::new(t.title.clone())
                            .active(self.selected.as_ref() == Some(&t.id))
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.select(id.clone(), window, cx)
                            }))
                            .suffix(move |_, _| {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .when(is_default, |d| {
                                        d.child(div().text_xs().text_color(muted).child("default"))
                                    })
                                    .map(|d| match status {
                                        ThreadStatus::Working => d.child(Spinner::new().xsmall()),
                                        ThreadStatus::NeedsYou => {
                                            d.child(div().size_2().rounded_full().bg(warning))
                                        }
                                        ThreadStatus::Idle => d,
                                    })
                            })
                    })
                    .collect();
            let pid = project.id.clone();
            items.push(
                SidebarMenuItem::new("New thread")
                    .icon(IconName::Plus)
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.new_thread(pid.clone(), window, cx)
                    })),
            );
            SidebarGroup::<SidebarMenu>::new(project.name.clone())
                .child(SidebarMenu::new().children(items))
        });
        let mut header = div().flex().flex_col().gap_2().child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(Label::new("Tern"))
                .child(
                    Button::new("add-project")
                        .icon(IconName::Plus)
                        .ghost()
                        .small()
                        .tooltip("Add project")
                        .on_click(cx.listener(|app, _, window, cx| {
                            app.adding = !app.adding;
                            if app.adding {
                                app.add_input.update(cx, |i, cx| i.focus(window, cx));
                            }
                            cx.notify();
                        })),
                ),
        );
        if self.adding {
            header = header.child(
                div()
                    .flex()
                    .gap_1()
                    .child(div().flex_1().child(Input::new(&self.add_input)))
                    .child(
                        Button::new("add-project-ok")
                            .label("Add")
                            .primary()
                            .small()
                            .on_click(
                                cx.listener(|app, _, window, cx| app.add_project(window, cx)),
                            ),
                    ),
            );
        }
        Sidebar::new("sidebar")
            .header(header)
            .children(groups)
            .into_any_element()
    }

    pub(crate) fn new_thread(
        &mut self,
        project_id: tern_protocol::ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let req = Request::CreateThread {
            project_id,
            title: "New thread".into(),
            provider: Provider::ClaudeCode,
            model: None,
            permission_mode: Default::default(),
        };
        self.request_in(req, window, cx, |app, reply, window, cx| match reply {
            Some(Ok(Response::Thread(t))) => {
                let id: ThreadId = t.id.clone();
                crate::upsert(&mut app.threads, t, |t| &t.id);
                app.select(id, window, cx);
            }
            Some(Err(e)) => {
                app.error = Some(e);
                cx.notify();
            }
            _ => {}
        });
    }

    pub(crate) fn add_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.add_input.read(cx).value().trim().to_owned();
        if path.is_empty() {
            return;
        }
        let req = Request::AddProject { path };
        self.request_in(req, window, cx, |app, reply, window, cx| {
            match reply {
                Some(Ok(Response::Project(p))) => {
                    crate::upsert(&mut app.projects, p, |p| &p.id);
                    app.adding = false;
                    app.add_input
                        .update(cx, |i, cx| i.set_value("", window, cx));
                }
                Some(Err(e)) => app.error = Some(e),
                _ => {}
            }
            cx.notify();
        });
    }
}
