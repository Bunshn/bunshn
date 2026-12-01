//! Background network loop: connect, resume from `last_seq`, forward updates to the UI.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Result;
use async_channel::{Receiver, Sender};
use tern_client::{connect, load_pairing};
use tern_protocol::{ClientMsg, EphemeralEvent, Event, Request, Response, ServerMsg, Snapshot};

pub enum Status {
    Connecting,
    Connected,
    Disconnected(String),
}

// Events dominate the traffic and are handled at once; boxing each would only add allocations.
#[allow(clippy::large_enum_variant)]
pub enum NetEvent {
    Status(Status),
    Snapshot(Snapshot),
    Event(Event),
    Ephemeral(EphemeralEvent),
}

/// Outcome of a request: the server's response, or an error message.
pub type Reply = Result<Response, String>;

/// A request from the UI plus where to deliver its reply. If the connection drops first,
/// `reply` is dropped and the receiver sees a closed channel.
pub struct Cmd {
    pub req: Request,
    pub reply: Sender<Reply>,
}

type Pending = Arc<Mutex<HashMap<u64, Sender<Reply>>>>;

const MIN_BACKOFF: Duration = Duration::from_millis(500);
const MAX_BACKOFF: Duration = Duration::from_secs(10);

/// Runs forever (until the UI drops its receiver).
pub async fn run(data_dir: PathBuf, ui: Sender<NetEvent>, cmds: Receiver<Cmd>) {
    let mut last_seq = None;
    let mut backoff = MIN_BACKOFF;
    loop {
        if ui.send(NetEvent::Status(Status::Connecting)).await.is_err() {
            return;
        }
        let reason = match session(&data_dir, &mut last_seq, &mut backoff, &ui, &cmds).await {
            Ok(()) => "connection closed".to_owned(),
            Err(e) => format!("{e:#}"),
        };
        if ui
            .send(NetEvent::Status(Status::Disconnected(reason)))
            .await
            .is_err()
        {
            return;
        }
        smol::Timer::after(backoff).await;
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

async fn session(
    data_dir: &std::path::Path,
    last_seq: &mut Option<u64>,
    backoff: &mut Duration,
    ui: &Sender<NetEvent>,
    cmds: &Receiver<Cmd>,
) -> Result<()> {
    // Re-read each time: the server may have been (re)started and paired since.
    let pairing = load_pairing(data_dir)?;
    let (mut tx, mut rx, welcome) = connect(&pairing, *last_seq).await?;
    *backoff = MIN_BACKOFF;
    if let Some(snapshot) = welcome.snapshot {
        *last_seq = Some(welcome.seq);
        ui.send(NetEvent::Snapshot(snapshot)).await?;
    }
    ui.send(NetEvent::Status(Status::Connected)).await?;
    // Requests issued while disconnected are stale; drop them (closing their reply channels).
    while cmds.try_recv().is_ok() {}
    let pending = Pending::default();
    let writer = async {
        let mut next_id = 0u64;
        loop {
            let Cmd { req, reply } = cmds.recv().await?;
            next_id += 1;
            lock(&pending).insert(next_id, reply);
            tx.send(&ClientMsg::Request { id: next_id, req }).await?;
        }
    };
    let reader = async {
        loop {
            match rx.recv().await? {
                ServerMsg::Event { seq, event } => {
                    *last_seq = Some(seq);
                    ui.send(NetEvent::Event(event)).await?;
                }
                ServerMsg::Response { id, result } => {
                    let reply = lock(&pending).remove(&id);
                    if let Some(reply) = reply {
                        let _ = reply.send(result.map_err(|e| e.message)).await;
                    }
                }
                ServerMsg::Ephemeral(ev) => ui.send(NetEvent::Ephemeral(ev)).await?,
                ServerMsg::Welcome { .. } => {}
            }
        }
    };
    smol::future::race(writer, reader).await
}

fn lock(p: &Pending) -> std::sync::MutexGuard<'_, HashMap<u64, Sender<Reply>>> {
    p.lock().unwrap_or_else(|e| e.into_inner())
}
