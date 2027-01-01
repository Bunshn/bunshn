//! Where the tools of the computer's app are, for an agent: `layout_read`, `layout_change` and
//! `layout_undo`. The app does a change itself. The server asks the one connection that the
//! user's last message to the thread, or to one above it, came from, and gives the agent its
//! answer. All of that is in memory; only the arrangement told last is kept in the store.
//! `bunshn_client::layout` reads the JSON.

use std::{collections::HashMap, sync::Mutex, time::Duration};

use bunshn_client::layout::{self, GroupBy, MAX_STEPS, SETTINGS, Tool};
use bunshn_protocol::{EphemeralEvent, LAYOUT_MAX, ProtoError, Request, Response, ThreadId};
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::{
    Core,
    limits::upward,
    store::{bad, lock},
};

/// The most bytes of an app's answer that an agent is given.
const ANSWER_MAX: usize = 8 * 1024;
/// How long an app has to answer.
const WAIT: Duration = Duration::from_secs(10);
/// The `config` key of the arrangement that an app told last.
const LAST: &str = "layout_last";

const GONE: &str = "the app that the user's message came from is not connected any more";

tokio::task_local! {
    /// The number of the connection whose request is being done, for the thread that it starts.
    pub(crate) static FROM: u64;
}

/// The connections that may be asked, by the number that `Listed` gives them.
#[derive(Default)]
pub(crate) struct Apps(Mutex<State>);

#[derive(Default)]
struct State {
    apps: HashMap<u64, App>,
    /// The connection that the user's last message to each thread came from.
    from: HashMap<ThreadId, u64>,
    /// Who was asked, and who waits for its answer.
    asks: HashMap<u64, (u64, oneshot::Sender<Result<String, String>>)>,
    last_ask: u64,
}

struct App {
    /// What `TellLayout` last said is where. A phone never says.
    shows: Option<String>,
    /// What goes to this connection alone.
    tx: mpsc::Sender<EphemeralEvent>,
}

/// The thread that a request carries a message of the user's to. A thread that a request starts
/// has no id yet: `Core::start_thread` says it (`Apps::sent_here`).
pub(crate) fn message_for(req: &Request) -> Option<&ThreadId> {
    match req {
        Request::SendPrompt { thread_id, .. }
        | Request::QueuePrompt { thread_id, .. }
        | Request::SendWithFiles { thread_id, .. }
        | Request::SteerPrompt { thread_id, .. } => Some(thread_id),
        _ => None,
    }
}

impl Apps {
    /// A new connection: what is for it alone comes out of the receiver.
    pub(crate) fn connected(&self, n: u64) -> mpsc::Receiver<EphemeralEvent> {
        let (tx, rx) = mpsc::channel(4);
        lock(&self.0).apps.insert(n, App { shows: None, tx });
        rx
    }

    /// The connection is over. Who waits for its answer hears so at once.
    pub(crate) fn gone(&self, n: u64) {
        let mut state = lock(&self.0);
        state.apps.remove(&n);
        state.asks.retain(|_, (of, _)| *of != n);
    }

    pub(crate) fn sent(&self, thread: &ThreadId, n: u64) {
        lock(&self.0).from.insert(thread.clone(), n);
    }

    /// The request in hand started `thread` with a message. Call it before the agent runs.
    pub(crate) fn sent_here(&self, thread: &ThreadId) {
        if let Ok(n) = FROM.try_with(|n| *n) {
            self.sent(thread, n);
        }
    }

    /// The app of the first of `line` that has one: its number, what it shows and the way to it.
    fn of(&self, line: &[ThreadId]) -> Result<(u64, String, mpsc::Sender<EphemeralEvent>), String> {
        let state = lock(&self.0);
        let n = *line
            .iter()
            .find_map(|t| state.from.get(t))
            .ok_or("no message from a device is known for this thread")?;
        let app = state.apps.get(&n).ok_or(GONE)?;
        let shows = app.shows.clone().ok_or(
            "the device that sent the message has no layout that an agent can change, such as a \
             phone",
        )?;
        Ok((n, shows, app.tx.clone()))
    }
}

/// `TellLayout`, `LastLayout` and `LayoutDone` of the connection `n`.
pub(crate) fn request(core: &Core, n: u64, req: Request) -> Result<Response, ProtoError> {
    match req {
        Request::TellLayout { shows, keep } => {
            let json = |text: &str| {
                text.len() <= LAYOUT_MAX
                    && serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok()
            };
            if !json(&shows) || !json(&keep) {
                return Err(bad(format!(
                    "a layout is JSON of at most {LAYOUT_MAX} bytes"
                )));
            }
            if let Some(app) = lock(&core.apps.0).apps.get_mut(&n) {
                app.shows = Some(shows);
            }
            let mut store = lock(&core.store);
            if store.config(LAST).as_deref() != Some(&keep) {
                store.set_config(LAST, Some(&keep))?;
            }
            Ok(Response::Ok)
        }
        Request::LastLayout => Ok(Response::LastLayout(lock(&core.store).config(LAST))),
        Request::LayoutDone { ask, result } => {
            let mut state = lock(&core.apps.0);
            if state.asks.get(&ask).is_none_or(|(of, _)| *of != n) {
                return Err(bad("this connection was not asked that"));
            }
            if let Some((_, waits)) = state.asks.remove(&ask) {
                let _ = waits.send(result);
            }
            Ok(Response::Ok)
        }
        _ => Err(bad("not about the layout")),
    }
}

/// Ask the app `n` to make `change`, and give its answer.
async fn arrange(
    core: &Core,
    n: u64,
    tx: mpsc::Sender<EphemeralEvent>,
    thread_id: ThreadId,
    change: Value,
) -> Result<String, String> {
    let (waits, answer) = oneshot::channel();
    let ask = {
        let mut state = lock(&core.apps.0);
        state.last_ask += 1;
        let ask = state.last_ask;
        state.asks.insert(ask, (n, waits));
        ask
    };
    let event = EphemeralEvent::ArrangeLayout {
        ask,
        thread_id,
        change: change.to_string(),
    };
    let asked = async {
        tx.send(event).await.map_err(|_| GONE)?;
        answer.await.map_err(|_| GONE)
    };
    let done = tokio::time::timeout(WAIT, asked).await;
    lock(&core.apps.0).asks.remove(&ask);
    match done {
        Ok(Ok(result)) => result.map(capped).map_err(capped),
        Ok(Err(gone)) => Err(gone.into()),
        Err(_) => {
            Err("the app did not answer in time: the change may or may not have been made".into())
        }
    }
}

fn capped(mut text: String) -> String {
    text.truncate(text.floor_char_boundary(ANSWER_MAX));
    text
}

/// A `layout_` tool that the agent of `caller` calls.
pub(crate) async fn call(
    core: &Core,
    caller: &ThreadId,
    name: &str,
    args: &Value,
) -> Result<Value, String> {
    let change = match name {
        "layout_read" => None,
        "layout_undo" => Some(json!({"undo": true})),
        "layout_change" => {
            layout::steps(&args["steps"])?;
            Some(json!({"steps": args["steps"]}))
        }
        _ => return Err(format!("unknown tool {name}")),
    };
    let line: Vec<ThreadId> = {
        let threads = lock(&core.store).threads().map_err(|e| e.message)?;
        let me = threads.iter().find(|t| &t.id == caller);
        me.map(|t| upward(&threads, t).map(|t| t.id.clone()).collect())
            .unwrap_or_default()
    };
    let (n, shows, tx) = core.apps.of(&line)?;
    match change {
        Some(change) => {
            let done = arrange(core, n, tx, caller.clone(), change).await;
            done.map(Value::String)
        }
        None => {
            let shows: Value = serde_json::from_str(&shows).map_err(|e| e.to_string())?;
            let tools: Vec<&str> = Tool::ALL.iter().map(|t| t.name()).collect();
            let settings: Map<String, Value> = SETTINGS
                .iter()
                .map(|(name, values)| ((*name).to_owned(), (*values).into()))
                .collect();
            Ok(json!({"layout": shows, "tools": tools, "settings": settings}))
        }
    }
}

pub(crate) fn tools() -> Vec<Value> {
    let names: Vec<&str> = Tool::ALL.iter().map(|t| t.name()).collect();
    let settings: Vec<&str> = SETTINGS.iter().map(|(name, _)| *name).collect();
    let groups: Vec<&str> = GroupBy::ALL.iter().map(|g| g.name()).collect();
    let tool = json!({"type": "string", "enum": names});
    // Codex would ask about each change otherwise; the user sees it and can take it back.
    let own = json!({"readOnlyHint": false, "destructiveHint": false, "openWorldHint": false});
    vec![
        json!({
            "name": "layout_read",
            "description": "Where the tools are in the app on the computer that the user's last message came from, and the tools and settings that layout_change takes.",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": {"readOnlyHint": true},
        }),
        json!({
            "name": "layout_change",
            "description": "Change where the tools are, or a view setting, in that app. It is done at once, all steps or none, and the user sees one line with Undo. Do it only when the user asked for it or it clearly helps. It opens no windows, takes no keyboard, and cannot change permission mode, access, model, shell, what runs without asking, trust or a widget's rights.",
            "inputSchema": {"type": "object", "properties": {"steps": {
                "type": "array", "minItems": 1, "maxItems": MAX_STEPS,
                "items": {"type": "object", "properties": {
                    "do": {"type": "string", "enum": ["open", "move", "close", "set"], "description": "open: open a tool or bring it to the front. move: put it elsewhere, opening it if closed. close. set: a setting."},
                    "tool": tool,
                    "to": {"type": "string", "enum": ["beside", "below", "with", "left", "right", "above", "under"], "description": "With move: a tab beside the chat, a tab below the chat, a tab in the group of `of`, or a new group at that edge of `of`'s."},
                    "of": tool,
                    "setting": {"type": "string", "enum": settings},
                    "value": {"description": format!("With set: true or false; for threads.group one of {}.", groups.join(", "))},
                }, "required": ["do"], "additionalProperties": false},
            }}, "required": ["steps"]},
            "annotations": own,
        }),
        json!({
            "name": "layout_undo",
            "description": "Take back the last change of the layout that an agent made, except what somebody has changed since.",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": own,
        }),
    ]
}
