//! Background network loop: connect, resume from `last_seq`, forward updates to the UI.

use std::{path::PathBuf, time::Duration};

use anyhow::Result;
use async_channel::Sender;
use tern_client::{connect, load_pairing};
use tern_protocol::{Event, ServerMsg, Snapshot};

pub enum Status {
    Connecting,
    Connected,
    Disconnected(String),
}

pub enum NetEvent {
    Status(Status),
    Snapshot(Snapshot),
    Event(Event),
}

const MIN_BACKOFF: Duration = Duration::from_millis(500);
const MAX_BACKOFF: Duration = Duration::from_secs(10);

/// Runs forever (until the UI drops its receiver).
pub async fn run(data_dir: PathBuf, ui: Sender<NetEvent>) {
    let mut last_seq = None;
    let mut backoff = MIN_BACKOFF;
    loop {
        if ui.send(NetEvent::Status(Status::Connecting)).await.is_err() {
            return;
        }
        let reason = match session(&data_dir, &mut last_seq, &mut backoff, &ui).await {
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
) -> Result<()> {
    // Re-read each time: the server may have been (re)started and paired since.
    let pairing = load_pairing(data_dir)?;
    let (_tx, mut rx, welcome) = connect(&pairing, *last_seq).await?;
    *backoff = MIN_BACKOFF;
    if let Some(snapshot) = welcome.snapshot {
        *last_seq = Some(welcome.seq);
        ui.send(NetEvent::Snapshot(snapshot)).await?;
    }
    ui.send(NetEvent::Status(Status::Connected)).await?;
    loop {
        // M0 sends no requests, so `_tx` only keeps the connection open.
        if let ServerMsg::Event { seq, event } = rx.recv().await? {
            *last_seq = Some(seq);
            ui.send(NetEvent::Event(event)).await?;
        }
    }
}
