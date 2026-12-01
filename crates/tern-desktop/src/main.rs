mod cards;
mod composer;
mod net;
mod sidebar;
mod timeline;

use std::{collections::HashMap, path::PathBuf};

use async_channel::Sender;
use gpui_kit::component::{
    ActiveTheme as _, IndexPath,
    input::{InputEvent, InputState, TextareaState},
    label::Label,
    searchable_list::SearchableVec,
    select::{SelectEvent, SelectState},
    status_bar::StatusBar,
};
use gpui_kit::*;
use net::{Cmd, NetEvent, Reply, Status};
use tern_protocol::{
    ApprovalDecision, EphemeralEvent, Event, Project, Request, Response, Snapshot, Thread,
    ThreadId, ThreadStatus, Usage,
};
use timeline::TimelineState;

type Choice = SelectState<SearchableVec<SharedString>>;

struct TernApp {
    status: Status,
    projects: Vec<Project>,
    threads: Vec<Thread>,
    selected: Option<ThreadId>,
    tl: TimelineState,
    usage: HashMap<ThreadId, Usage>,
    /// History fetch in flight; live events for the thread are covered by its response.
    loading: bool,
    error: Option<String>,
    input: Entity<TextareaState>,
    model_sel: Entity<Choice>,
    mode_sel: Entity<Choice>,
    add_input: Entity<InputState>,
    adding: bool,
    cmds: Sender<Cmd>,
    timeline: ScrollHandle,
}

fn choice(
    items: impl IntoIterator<Item = &'static str>,
    window: &mut Window,
    cx: &mut Context<TernApp>,
) -> Entity<Choice> {
    let items: Vec<SharedString> = items.into_iter().map(SharedString::from).collect();
    cx.new(|cx| {
        SelectState::new(
            SearchableVec::new(items),
            Some(IndexPath::default()),
            window,
            cx,
        )
    })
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
                // Enter allows the pending approval when there is nothing typed.
                let pending = this.tl.pending_approval().map(|a| a.id.clone());
                match pending {
                    Some(id) if this.input.read(cx).value().trim().is_empty() => {
                        this.answer(id, ApprovalDecision::AllowOnce, cx);
                    }
                    _ => this.send(window, cx),
                }
            }
        })
        .detach();
        let model_sel = choice(composer::MODELS, window, cx);
        let mode_sel = choice(composer::MODES.map(|(l, _)| l), window, cx);
        cx.subscribe_in(&model_sel, window, |this, _, ev: &SelectEvent<_>, _, cx| {
            if let SelectEvent::Confirm(Some(v)) = ev {
                let model = (v.as_ref() != composer::MODELS[0]).then(|| v.to_string());
                this.set_options(Some(model), None, cx);
            }
        })
        .detach();
        cx.subscribe_in(&mode_sel, window, |this, _, ev: &SelectEvent<_>, _, cx| {
            if let SelectEvent::Confirm(Some(v)) = ev
                && let Some((_, m)) = composer::MODES.iter().find(|(l, _)| *l == v.as_ref())
            {
                this.set_options(None, Some(*m), cx);
            }
        })
        .detach();
        let add_input = cx.new(|cx| InputState::new(window, cx).placeholder("Path on the server"));
        cx.subscribe_in(
            &add_input,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.add_project(window, cx);
                }
            },
        )
        .detach();
        Self {
            status: Status::Connecting,
            projects: Vec::new(),
            threads: Vec::new(),
            selected: None,
            tl: TimelineState::default(),
            usage: HashMap::new(),
            loading: false,
            error: None,
            input,
            model_sel,
            mode_sel,
            add_input,
            adding: false,
            cmds,
            timeline: ScrollHandle::new(),
        }
    }

    fn connected(&self) -> bool {
        matches!(self.status, Status::Connected)
    }

    fn selected_thread(&self) -> Option<&Thread> {
        let id = self.selected.as_ref()?;
        self.threads.iter().find(|t| &t.id == id)
    }

    /// Queue a request; returns the reply channel (`None` if the command queue is closed).
    fn dispatch(&self, req: Request) -> Option<async_channel::Receiver<Reply>> {
        let (reply, rx) = async_channel::bounded(1);
        self.cmds.try_send(Cmd { req, reply }).ok()?;
        Some(rx)
    }

    /// Queue a request; `done` runs on the UI thread with the reply (`None` if the connection dropped).
    fn request(
        &self,
        req: Request,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Option<Reply>, &mut Context<Self>) + 'static,
    ) {
        let Some(rx) = self.dispatch(req) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let reply = rx.recv().await.ok();
            this.update(cx, |app, cx| done(app, reply, cx)).ok();
        })
        .detach();
    }

    /// Like `request`, but `done` also gets the window.
    fn request_in(
        &self,
        req: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Option<Reply>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(rx) = self.dispatch(req) else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let reply = rx.recv().await.ok();
            this.update_in(cx, |app, window, cx| done(app, reply, window, cx))
                .ok();
        })
        .detach();
    }

    fn select(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(id);
        self.tl = TimelineState::default();
        self.sync_selects(window, cx);
        self.load(cx);
        cx.notify();
    }

    /// Show the selected thread's model and permission mode in the composer selects.
    fn sync_selects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.selected_thread() else {
            return;
        };
        let model = SharedString::from(composer::model_label(&t.model).to_owned());
        let mode = SharedString::from(composer::mode_label(t.permission_mode));
        self.model_sel
            .update(cx, |s, cx| s.set_selected_value(&model, window, cx));
        self.mode_sel
            .update(cx, |s, cx| s.set_selected_value(&mode, window, cx));
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        self.loading = true;
        self.request(
            Request::GetTimeline {
                thread_id: id.clone(),
            },
            cx,
            move |app, reply, cx| {
                if app.selected.as_ref() != Some(&id) {
                    return;
                }
                match reply {
                    Some(Ok(Response::Timeline(t))) => app.tl = TimelineState::from_timeline(t),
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
        let Some(thread) = self.selected_thread() else {
            return;
        };
        let thread_id = thread.id.clone();
        if text.is_empty() || !self.connected() || thread.status != ThreadStatus::Idle {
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

    fn apply_ephemeral(&mut self, ev: EphemeralEvent, cx: &mut Context<Self>) {
        let EphemeralEvent::TextDelta {
            thread_id,
            message_id,
            text,
        } = ev;
        if !self.loading && self.selected.as_ref() == Some(&thread_id) {
            self.tl.delta(&message_id, &text);
            self.timeline.scroll_to_bottom();
            cx.notify();
        }
    }

    fn apply(&mut self, ev: NetEvent, window: &mut Window, cx: &mut Context<Self>) {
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
                if self.selected.is_none()
                    && let Some(p) = self.projects.first()
                {
                    self.selected = Some(p.default_thread_id.clone());
                    self.sync_selects(window, cx);
                }
            }
            NetEvent::Ephemeral(ev) => return self.apply_ephemeral(ev, cx),
            NetEvent::Event(Event::ProjectAdded(p)) => upsert(&mut self.projects, p, |p| &p.id),
            NetEvent::Event(Event::ThreadCreated(t) | Event::ThreadUpdated(t)) => {
                let is_selected = self.selected.as_ref() == Some(&t.id);
                upsert(&mut self.threads, t, |t| &t.id);
                if is_selected {
                    self.sync_selects(window, cx);
                }
            }
            NetEvent::Event(ev) => {
                let thread_id = match &ev {
                    Event::MessageAppended { thread_id, .. }
                    | Event::TurnStarted { thread_id, .. }
                    | Event::ToolCallStarted { thread_id, .. }
                    | Event::ToolCallFinished { thread_id, .. }
                    | Event::ApprovalRequested { thread_id, .. }
                    | Event::ApprovalResolved { thread_id, .. }
                    | Event::TurnCompleted { thread_id, .. } => thread_id.clone(),
                    _ => return,
                };
                if let Event::TurnCompleted { usage: Some(u), .. } = &ev {
                    self.usage.insert(thread_id.clone(), u.clone());
                }
                if !self.loading && self.selected.as_ref() == Some(&thread_id) {
                    self.tl.apply(ev);
                    self.timeline.scroll_to_bottom();
                }
            }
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

fn tokens(n: u64) -> String {
    if n >= 1000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

impl Render for TernApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = match (&self.status, &self.error) {
            (Status::Connecting, _) => "Connecting…".to_owned(),
            (Status::Connected, None) => "Connected".to_owned(),
            (Status::Connected, Some(e)) => format!("Connected: {e}"),
            (Status::Disconnected(reason), _) => format!("Disconnected: {reason}"),
        };
        let selected = self.selected_thread().cloned();
        let usage = selected
            .as_ref()
            .and_then(|t| self.usage.get(&t.id))
            .map(|u| {
                format!(
                    "{} in · {} out · ${:.4}",
                    tokens(u.input_tokens),
                    tokens(u.output_tokens),
                    u.cost_usd
                )
            });
        let main: AnyElement = match selected {
            None => div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(Label::new("Select a thread"))
                .into_any_element(),
            Some(thread) => div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .px_4()
                        .py_2()
                        .border_b_1()
                        .border_color(cx.theme().border)
                        .child(Label::new(thread.title.clone())),
                )
                .child(self.render_timeline(thread.status == ThreadStatus::Working, cx))
                .child(self.render_composer(&thread, cx))
                .into_any_element(),
        };
        let mut bar = StatusBar::new().left(Label::new(status));
        if let Some(u) = usage {
            bar = bar.right(Label::new(u));
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .on_key_down(cx.listener(|app, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape"
                    && let Some(id) = app.tl.pending_approval().map(|a| a.id.clone())
                {
                    app.answer(id, ApprovalDecision::Deny, cx);
                }
            }))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_sidebar(cx))
                    .child(main),
            )
            .child(bar)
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
            window
                .spawn(cx, async move |cx| {
                    while let Ok(ev) = rx.recv().await {
                        let applied =
                            weak.update_in(cx, |app, window, cx| app.apply(ev, window, cx));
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
