mod net;

use std::path::PathBuf;

use gpui_kit::component::{
    label::Label,
    sidebar::{Sidebar, SidebarGroup, SidebarMenu, SidebarMenuItem},
    status_bar::StatusBar,
};
use gpui_kit::*;
use net::{NetEvent, Status};
use tern_protocol::{Event, Project, Snapshot, Thread};

struct TernApp {
    status: Status,
    projects: Vec<Project>,
    threads: Vec<Thread>,
}

impl TernApp {
    fn apply(&mut self, ev: NetEvent) {
        match ev {
            NetEvent::Status(s) => self.status = s,
            NetEvent::Snapshot(Snapshot { projects, threads }) => {
                self.projects = projects;
                self.threads = threads;
            }
            NetEvent::Event(Event::ProjectAdded(p)) => upsert(&mut self.projects, p, |p| &p.id),
            NetEvent::Event(Event::ThreadCreated(t) | Event::ThreadUpdated(t)) => {
                upsert(&mut self.threads, t, |t| &t.id);
            }
            NetEvent::Event(Event::MessageAppended { .. }) => {}
        }
    }
}

fn upsert<T, K: PartialEq>(items: &mut Vec<T>, item: T, key: impl Fn(&T) -> &K) {
    match items.iter().position(|i| key(i) == key(&item)) {
        Some(ix) => items[ix] = item,
        None => items.push(item),
    }
}

impl Render for TernApp {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let groups = self.projects.iter().map(|project| {
            let threads = self
                .threads
                .iter()
                .filter(|t| t.project_id == project.id)
                .map(|t| SidebarMenuItem::new(t.title.clone()));
            SidebarGroup::<SidebarMenu>::new(project.name.clone())
                .child(SidebarMenu::new().children(threads))
        });
        let status = match &self.status {
            Status::Connecting => "Connecting…".to_owned(),
            Status::Connected => "Connected".to_owned(),
            Status::Disconnected(reason) => format!("Disconnected: {reason}"),
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        Sidebar::new("sidebar")
                            .header(Label::new("Tern"))
                            .children(groups),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .items_center()
                            .justify_center()
                            .child(Label::new("Select a thread")),
                    ),
            )
            .child(StatusBar::new().left(Label::new(status)))
    }
}

fn data_dir() -> PathBuf {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--data-dir"
            && let Some(dir) = args.next()
        {
            return dir.into();
        }
    }
    tern_client::default_data_dir().expect("no platform data dir; pass --data-dir")
}

fn main() {
    let dir = data_dir();
    application().with_assets(assets::Assets).run(move |cx| {
        init(cx);
        let (tx, rx) = async_channel::unbounded();
        cx.background_executor().spawn(net::run(dir, tx)).detach();
        open_window(WindowOptions::default(), cx, |_, cx| {
            let view = cx.new(|_| TernApp {
                status: Status::Connecting,
                projects: Vec::new(),
                threads: Vec::new(),
            });
            let weak = view.downgrade();
            cx.spawn(async move |cx| {
                while let Ok(ev) = rx.recv().await {
                    let applied = weak.update(cx, |app, cx| {
                        app.apply(ev);
                        cx.notify();
                    });
                    if applied.is_err() {
                        break;
                    }
                }
            })
            .detach();
            view
        })
        .expect("failed to open window");
    });
}
