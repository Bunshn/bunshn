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
    ApprovalDecision, EphemeralEvent, Event, PermissionMode, Project, ProjectId, Provider, Request,
    Response, Snapshot, Thread, ThreadId, ThreadStatus, Usage,
};
use timeline::TimelineState;

type Choice = SelectState<SearchableVec<composer::Opt>>;

/// A new thread that exists only in the composer until its first message is sent.
struct Draft {
    project_id: ProjectId,
    provider: Provider,
    model: Option<String>,
    mode: PermissionMode,
}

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
    host_sel: Entity<Choice>,
    project_sel: Entity<Choice>,
    harness_sel: Entity<Choice>,
    model_sel: Entity<Choice>,
    mode_sel: Entity<Choice>,
    draft: Option<Draft>,
    last_provider: Provider,
    last_model: Option<String>,
    add_input: Entity<InputState>,
    adding: bool,
    cmds: Sender<Cmd>,
    timeline: ScrollHandle,
}

fn choice(
    items: Vec<composer::Opt>,
    window: &mut Window,
    cx: &mut Context<TernApp>,
) -> Entity<Choice> {
    cx.new(|cx| {
        SelectState::new(
            SearchableVec::new(items),
            Some(IndexPath::default()),
            window,
            cx,
        )
    })
}

fn opts<'a>(labels: impl IntoIterator<Item = &'a str>) -> Vec<composer::Opt> {
    labels.into_iter().map(composer::Opt::new).collect()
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
        let host_sel = choice(
            vec![
                composer::Opt {
                    dot: true,
                    ..composer::Opt::new(composer::HOST)
                },
                composer::Opt {
                    disabled: true,
                    ..composer::Opt::new(composer::ADD_HOST)
                },
            ],
            window,
            cx,
        );
        let project_sel = choice(opts([]), window, cx);
        let harness_sel = choice(opts(composer::PROVIDERS.map(|(l, _)| l)), window, cx);
        let model_sel = choice(
            opts(composer::models_for(Provider::ClaudeCode).iter().copied()),
            window,
            cx,
        );
        let mode_sel = choice(opts(composer::MODES.map(|(l, _)| l)), window, cx);
        cx.subscribe_in(
            &project_sel,
            window,
            |this, _, ev: &SelectEvent<_>, _, cx| {
                if let SelectEvent::Confirm(Some(v)) = ev {
                    this.set_project(v.as_ref(), cx);
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &harness_sel,
            window,
            |this, _, ev: &SelectEvent<_>, window, cx| {
                if let SelectEvent::Confirm(Some(v)) = ev
                    && let Some((_, p)) = composer::PROVIDERS.iter().find(|(l, _)| *l == v.as_ref())
                {
                    this.set_harness(*p, window, cx);
                }
            },
        )
        .detach();
        cx.subscribe_in(&model_sel, window, |this, _, ev: &SelectEvent<_>, _, cx| {
            if let SelectEvent::Confirm(Some(v)) = ev {
                let model = (v.as_ref() != composer::DEFAULT_MODEL).then(|| v.to_string());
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
            host_sel,
            project_sel,
            harness_sel,
            model_sel,
            mode_sel,
            draft: None,
            last_provider: Provider::ClaudeCode,
            last_model: None,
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
        self.draft = None;
        self.tl = TimelineState::default();
        self.sync_selects(window, cx);
        self.load(cx);
        cx.notify();
    }

    /// Show the composer's host, project, harness, model and permission mode in its selects.
    fn sync_selects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.cview() else {
            return;
        };
        let project = self
            .projects
            .iter()
            .find(|p| p.id == v.project_id)
            .map(|p| SharedString::from(p.name.clone()));
        let names = opts(self.projects.iter().map(|p| p.name.as_str()));
        self.project_sel.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(names), window, cx);
            if let Some(p) = &project {
                s.set_selected_value(p, window, cx);
            }
        });
        let models = opts(composer::models_for(v.provider).iter().copied());
        let model = SharedString::from(composer::model_label(&v.model).to_owned());
        self.model_sel.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(models), window, cx);
            s.set_selected_value(&model, window, cx);
        });
        let harness = SharedString::from(composer::provider_label(v.provider));
        self.harness_sel
            .update(cx, |s, cx| s.set_selected_value(&harness, window, cx));
        let mode = SharedString::from(composer::mode_label(v.mode));
        self.mode_sel
            .update(cx, |s, cx| s.set_selected_value(&mode, window, cx));
        let host = SharedString::from(composer::HOST);
        self.host_sel
            .update(cx, |s, cx| s.set_selected_value(&host, window, cx));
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
        if text.is_empty() || !self.connected() {
            return;
        }
        let on_reply = |app: &mut Self, reply: Option<Reply>, cx: &mut Context<Self>| {
            if let Some(Err(e)) = reply {
                app.error = Some(e);
                cx.notify();
            }
        };
        if let Some(d) = &self.draft {
            // Create the thread now, then send the first message into it.
            let title: String = text
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(40)
                .collect();
            let req = Request::CreateThread {
                project_id: d.project_id.clone(),
                title,
                provider: d.provider,
                model: d.model.clone(),
                permission_mode: d.mode,
            };
            self.input.update(cx, |i, cx| i.set_value("", window, cx));
            self.request_in(req, window, cx, move |app, reply, window, cx| match reply {
                Some(Ok(Response::Thread(t))) => {
                    let id = t.id.clone();
                    upsert(&mut app.threads, t, |t| &t.id);
                    app.select(id.clone(), window, cx);
                    app.request(
                        Request::SendPrompt {
                            thread_id: id,
                            text,
                        },
                        cx,
                        on_reply,
                    );
                }
                other => on_reply(app, other, cx),
            });
            return;
        }
        let Some(thread) = self.selected_thread() else {
            return;
        };
        let thread_id = thread.id.clone();
        if thread.status != ThreadStatus::Idle {
            return;
        }
        self.input.update(cx, |i, cx| i.set_value("", window, cx));
        self.request(Request::SendPrompt { thread_id, text }, cx, on_reply);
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
                    && self.draft.is_none()
                    && let Some(p) = self.projects.first()
                {
                    self.selected = Some(p.default_thread_id.clone());
                    self.sync_selects(window, cx);
                }
            }
            NetEvent::Ephemeral(ev) => return self.apply_ephemeral(ev, cx),
            NetEvent::Event(Event::ProjectAdded(p)) => {
                upsert(&mut self.projects, p, |p| &p.id);
                self.sync_selects(window, cx);
            }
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
        let title = match (&selected, &self.draft) {
            (Some(t), _) => Some(t.title.clone()),
            (None, Some(_)) => Some("New thread".to_owned()),
            (None, None) => None,
        };
        let view = self.cview();
        let main: AnyElement = match (title, view) {
            (Some(title), Some(view)) => div()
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
                        .child(Label::new(title)),
                )
                .child(self.render_timeline(view.status == ThreadStatus::Working, cx))
                .child(self.render_composer(&view, cx))
                .into_any_element(),
            _ => div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(Label::new("Select a thread"))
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
            .on_key_down(cx.listener(|app, ev: &KeyDownEvent, window, cx| {
                let m = &ev.keystroke.modifiers;
                if ev.keystroke.key == "n" && (m.control || m.platform) {
                    app.new_draft_here(window, cx);
                }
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
