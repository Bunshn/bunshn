mod net;

use std::path::PathBuf;

use async_channel::Sender;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _,
    bubble::{Bubble, BubbleVariant},
    button::Button,
    input::{InputEvent, Textarea, TextareaState},
    label::Label,
    message::MessageAlignment,
    sidebar::{Sidebar, SidebarGroup, SidebarMenu, SidebarMenuItem},
    status_bar::StatusBar,
};
use gpui_kit::*;
use net::{Cmd, NetEvent, Reply, Status};
use tern_protocol::{Event, Project, Request, Response, Role, Snapshot, Thread, ThreadId};

struct ChatMsg {
    role: Role,
    text: String,
}

struct TernApp {
    status: Status,
    projects: Vec<Project>,
    threads: Vec<Thread>,
    selected: Option<ThreadId>,
    messages: Vec<ChatMsg>,
    /// History fetch in flight; live events for the thread are covered by its response.
    loading: bool,
    error: Option<String>,
    input: Entity<TextareaState>,
    cmds: Sender<Cmd>,
    timeline: ScrollHandle,
}

impl TernApp {
    fn new(cmds: Sender<Cmd>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .placeholder("Message")
                .submit_on_enter(true)
        });
        cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { shift: false, .. } = ev {
                this.send(window, cx);
            }
        })
        .detach();
        Self {
            status: Status::Connecting,
            projects: Vec::new(),
            threads: Vec::new(),
            selected: None,
            messages: Vec::new(),
            loading: false,
            error: None,
            input,
            cmds,
            timeline: ScrollHandle::new(),
        }
    }

    fn connected(&self) -> bool {
        matches!(self.status, Status::Connected)
    }

    /// Queue a request; `done` runs on the UI thread with the reply (`None` if the connection dropped).
    fn request(
        &self,
        req: Request,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Option<Reply>, &mut Context<Self>) + 'static,
    ) {
        let (reply, rx) = async_channel::bounded(1);
        if self.cmds.try_send(Cmd { req, reply }).is_err() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let reply = rx.recv().await.ok();
            this.update(cx, |app, cx| done(app, reply, cx)).ok();
        })
        .detach();
    }

    fn select(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        self.selected = Some(id);
        self.messages.clear();
        self.load(cx);
        cx.notify();
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        self.loading = true;
        self.request(
            Request::GetMessages {
                thread_id: id.clone(),
            },
            cx,
            move |app, reply, cx| {
                if app.selected.as_ref() != Some(&id) {
                    return;
                }
                match reply {
                    Some(Ok(Response::Messages(msgs))) => {
                        app.messages = msgs
                            .into_iter()
                            .map(|m| ChatMsg {
                                role: m.role,
                                text: m.text,
                            })
                            .collect();
                    }
                    Some(Ok(_)) => {}
                    Some(Err(e)) => app.error = Some(e),
                    // Connection dropped; the reconnect reloads.
                    None => return,
                }
                app.loading = false;
                app.timeline.scroll_to_bottom();
                cx.notify();
            },
        );
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_owned();
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        if text.is_empty() || !self.connected() {
            return;
        }
        self.input.update(cx, |i, cx| i.set_value("", window, cx));
        self.request(
            Request::SendPrompt { thread_id, text },
            cx,
            |app, reply, cx| {
                if let Some(Err(e)) = reply {
                    app.error = Some(e);
                    cx.notify();
                }
            },
        );
    }

    fn apply(&mut self, ev: NetEvent, cx: &mut Context<Self>) {
        match ev {
            NetEvent::Status(s) => {
                self.status = s;
                if self.connected() {
                    self.error = None;
                    self.load(cx);
                }
            }
            NetEvent::Snapshot(Snapshot { projects, threads }) => {
                self.projects = projects;
                self.threads = threads;
            }
            NetEvent::Event(Event::ProjectAdded(p)) => upsert(&mut self.projects, p, |p| &p.id),
            NetEvent::Event(Event::ThreadCreated(t) | Event::ThreadUpdated(t)) => {
                upsert(&mut self.threads, t, |t| &t.id);
            }
            NetEvent::Event(Event::MessageAppended {
                thread_id,
                role,
                text,
                ..
            }) => {
                if !self.loading && self.selected.as_ref() == Some(&thread_id) {
                    self.messages.push(ChatMsg { role, text });
                    self.timeline.scroll_to_bottom();
                }
            }
            // Tool calls, approvals and turn lifecycle are not rendered yet.
            NetEvent::Event(_) => {}
        }
        cx.notify();
    }
}

fn upsert<T, K: PartialEq>(items: &mut Vec<T>, item: T, key: impl Fn(&T) -> &K) {
    match items.iter().position(|i| key(i) == key(&item)) {
        Some(ix) => items[ix] = item,
        None => items.push(item),
    }
}

impl Render for TernApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let groups = self.projects.iter().map(|project| {
            let threads = self
                .threads
                .iter()
                .filter(|t| t.project_id == project.id)
                .map(|t| {
                    let id = t.id.clone();
                    SidebarMenuItem::new(t.title.clone())
                        .active(self.selected.as_ref() == Some(&t.id))
                        .on_click(cx.listener(move |app, _, _, cx| app.select(id.clone(), cx)))
                });
            SidebarGroup::<SidebarMenu>::new(project.name.clone())
                .child(SidebarMenu::new().children(threads))
        });
        let status = match (&self.status, &self.error) {
            (Status::Connecting, _) => "Connecting…".to_owned(),
            (Status::Connected, None) => "Connected".to_owned(),
            (Status::Connected, Some(e)) => format!("Connected: {e}"),
            (Status::Disconnected(reason), _) => format!("Disconnected: {reason}"),
        };
        let selected = self
            .selected
            .as_ref()
            .and_then(|id| self.threads.iter().find(|t| &t.id == id));
        let main: AnyElement = match selected {
            None => div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(Label::new("Select a thread"))
                .into_any_element(),
            Some(thread) => {
                let items = self.messages.iter().map(|m| match m.role {
                    Role::User => Bubble::new()
                        .alignment(MessageAlignment::End)
                        .with_variant(BubbleVariant::Tinted)
                        .child(m.text.clone())
                        .into_any_element(),
                    Role::Assistant => div().child(m.text.clone()).into_any_element(),
                });
                let border = cx.theme().border;
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .px_4()
                            .py_2()
                            .border_b_1()
                            .border_color(border)
                            .child(Label::new(thread.title.clone())),
                    )
                    .child(
                        div()
                            .id("timeline")
                            .flex()
                            .flex_col()
                            .gap_3()
                            .flex_1()
                            .min_h_0()
                            .p_4()
                            .overflow_y_scroll()
                            .track_scroll(&self.timeline)
                            .children(items),
                    )
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap_2()
                            .p_3()
                            .border_t_1()
                            .border_color(border)
                            .child(
                                div()
                                    .flex_1()
                                    .child(Textarea::new(&self.input).disabled(!self.connected())),
                            )
                            .child(
                                Button::new("send")
                                    .label("Send")
                                    .disabled(!self.connected())
                                    .on_click(cx.listener(|app, _, window, cx| {
                                        app.send(window, cx);
                                    })),
                            ),
                    )
                    .into_any_element()
            }
        };
        let _ = window;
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
                    .child(main),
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
        let (cmd_tx, cmd_rx) = async_channel::unbounded();
        cx.background_executor()
            .spawn(net::run(dir, tx, cmd_rx))
            .detach();
        open_window(WindowOptions::default(), cx, |window, cx| {
            let view = cx.new(|cx| TernApp::new(cmd_tx, window, cx));
            let weak = view.downgrade();
            cx.spawn(async move |cx| {
                while let Ok(ev) = rx.recv().await {
                    let applied = weak.update(cx, |app, cx| app.apply(ev, cx));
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
