//! `ClientMsg::Update`: this server updates itself on a client's ask.

use std::time::Duration;

use anyhow::Result;
use bunshn_protocol::{
    PROTOCOL_VERSION, ServerMsg, UpdateAsk, UpdateState, UpdateStep, write_frame,
};

/// Nothing here can update; `why` says so to the user.
pub(crate) fn by_hand(why: &str) -> UpdateState {
    UpdateState {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol: PROTOCOL_VERSION,
        next: None,
        next_protocol: None,
        step: UpdateStep::ByHand,
        words: why.to_owned(),
    }
}

/// Answer a client that has proved itself, and see the answer out.
pub(crate) async fn answer(
    _core: &crate::Core,
    conn: &quinn::Connection,
    mut send: quinn::SendStream,
    _ask: UpdateAsk,
) -> Result<()> {
    let state = by_hand("This server does not update itself yet");
    reply(conn, &mut send, state).await
}

async fn reply(
    conn: &quinn::Connection,
    send: &mut quinn::SendStream,
    state: UpdateState,
) -> Result<()> {
    write_frame(send, &ServerMsg::Update(state)).await?;
    send.finish()?;
    // The client closes once it has read this.
    let _ = tokio::time::timeout(Duration::from_secs(10), conn.closed()).await;
    Ok(())
}
