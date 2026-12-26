//! What the user does with the agent's session: compact or clear its conversation, and start its
//! MCP servers again. The Session tab has the buttons (`context.rs`), the palette the commands.

use bunshn_protocol::{
    COMPACT, Provider, Request, Response, Thread, ThreadId, ThreadStatus, ToolServer,
    ToolServerState,
};
use gpui_kit::component::{Disableable as _, Sizable as _, button::Button};
use gpui_kit::*;

use crate::BunshnApp;

/// The open thread's MCP servers, as its agent last reported them.
#[derive(Default)]
pub struct Tools {
    pub list: Vec<ToolServer>,
    /// The thread whose agent is starting to tell them.
    pub starting: Option<ThreadId>,
}

/// What stands beside a server's name.
pub fn tool_note(s: &ToolServer) -> Option<String> {
    match s.state {
        ToolServerState::Starting => None,
        ToolServerState::Ready => s.tools.map(|n| n.to_string()),
        ToolServerState::SignIn => Some("sign in needed".to_owned()),
        ToolServerState::Off => Some("off".to_owned()),
        ToolServerState::Failed => Some("did not start".to_owned()),
    }
}

/// The line for the folded card: what is wrong, else how many there are.
pub fn tools_summary(list: &[ToolServer]) -> String {
    let failed = list
        .iter()
        .filter(|s| s.state == ToolServerState::Failed)
        .count();
    match (failed, list.len()) {
        (0, 0) => String::new(),
        (0, n) => n.to_string(),
        (f, n) => format!("{f} of {n} did not start"),
    }
}

/// Grok compacts only in its own app.
pub fn can_compact(p: Provider) -> bool {
    p != Provider::Grok
}

impl BunshnApp {
    pub(crate) fn compact(&mut self, thread_id: ThreadId, cx: &mut Context<Self>) {
        let text = COMPACT.to_owned();
        self.fire(
            Request::SendPrompt {
                thread_id,
                text,
                attachments: Vec::new(),
            },
            cx,
        );
    }

    pub(crate) fn clear_context(&mut self, thread_id: ThreadId, cx: &mut Context<Self>) {
        self.request(Request::ClearContext { thread_id }, cx, |app, reply, cx| {
            app.on_reply(reply, cx);
            app.tools_sync(cx);
        });
    }

    /// Ask for the open thread's MCP servers. Starts no agent.
    pub(crate) fn tools_sync(&mut self, cx: &mut Context<Self>) {
        self.tools.list.clear();
        if let Some(id) = self.selected.clone() {
            self.fetch_tools(id, false, cx);
        }
    }

    /// Start the thread's agent and its MCP servers again.
    pub(crate) fn refresh_tools(&mut self, thread_id: ThreadId, cx: &mut Context<Self>) {
        self.tools.starting = Some(thread_id.clone());
        let restart = Request::RestartAgent {
            thread_id: thread_id.clone(),
        };
        self.request(restart, cx, move |app, reply, cx| {
            if matches!(reply, Some(Ok(_))) {
                return app.fetch_tools(thread_id, true, cx);
            }
            app.tools.starting = None;
            app.on_reply(reply, cx);
            cx.notify();
        });
        cx.notify();
    }

    pub(crate) fn fetch_tools(&mut self, thread_id: ThreadId, start: bool, cx: &mut Context<Self>) {
        let req = Request::ListToolServers {
            thread_id: thread_id.clone(),
            start,
        };
        self.request(req, cx, move |app, reply, cx| {
            if start && app.tools.starting.as_ref() == Some(&thread_id) {
                app.tools.starting = None;
            }
            match reply {
                Some(Ok(Response::ToolServers(list))) => {
                    if app.selected.as_ref() == Some(&thread_id) {
                        app.tools.list = list;
                    }
                }
                // Only what the user asked for may say that it failed.
                other if start => app.on_reply(other, cx),
                _ => {}
            }
            cx.notify();
        });
    }

    /// Compact and Clear, for the open thread.
    pub(crate) fn context_buttons(&self, t: &Thread, cx: &mut Context<Self>) -> Div {
        let off = t.status != ThreadStatus::Idle || self.tl.cleared();
        let (compact, clear) = (t.id.clone(), t.id.clone());
        div()
            .flex()
            .gap(px(8.))
            .children(can_compact(t.provider).then(|| {
                Button::new("compact")
                    .label("Compact")
                    .outline()
                    .small()
                    .disabled(off)
                    .tooltip("Sum up the conversation to make room")
                    .on_click(cx.listener(move |app, _, _, cx| app.compact(compact.clone(), cx)))
            }))
            .child(
                Button::new("clear")
                    .label("Clear")
                    .outline()
                    .small()
                    .disabled(off)
                    .tooltip("The agent forgets the conversation. The messages stay here.")
                    .on_click(
                        cx.listener(move |app, _, _, cx| app.clear_context(clear.clone(), cx)),
                    ),
            )
    }
}
