//! The connection to the server: one thread running smol. It connects, forwards requests from
//! the UI, posts everything the server says back to the UI as `NetMsg` actions, and
//! reconnects when the link drops (replaying missed events through `last_seq`).

use std::time::Duration;

use bunshn_client::{OtherServer, Refused, Unauthorized, connect};
use bunshn_protocol::{
    ClientMsg, EphemeralEvent, Event, PAIR_CODE_PREFIX, Pairing, ProtoError, Request, Response,
    ServerMsg, Snapshot, Unsent,
};
use smol::channel::{Receiver, Sender, unbounded};

use crate::Link;

/// What the network thread tells the app, through the sink given to `Net::start`.
#[derive(Debug)]
pub enum NetMsg {
    /// Connected. A snapshot replaces what the app holds; `None` means the missed events
    /// follow. With every message box's unsent text.
    Online(Option<Snapshot>, Vec<Unsent>),
    Offline(Link),
    Event(Event),
    Ephemeral(EphemeralEvent),
    Response(u64, Result<Response, ProtoError>),
    /// The server gave a new token (the first swaps the pairing code): keep this pairing.
    Paired(Pairing),
    /// The pairing code did not get a token; the thread has stopped.
    PairFailed(Link),
}

/// The id of the request that swaps a pairing code for the token. The UI's ids start at 1.
const PAIR_ID: u64 = 0;

/// Handle to the network thread. Dropping it ends the thread.
pub struct Net {
    tx: Sender<(u64, Request)>,
    next_id: u64,
}

impl Net {
    pub fn start(pairing: Pairing, sink: impl Fn(NetMsg) + Send + 'static) -> Self {
        let (net, rx) = Self::queue();
        std::thread::spawn(move || smol::block_on(run(pairing, rx, &sink)));
        net
    }

    /// The handle, and where its requests come out.
    pub fn queue() -> (Self, Receiver<(u64, Request)>) {
        let (tx, rx) = unbounded();
        (Net { tx, next_id: 1 }, rx)
    }

    /// Queue a request; the answer arrives as `NetMsg::Response` with the returned id.
    pub fn send(&mut self, req: Request) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let _ = self.tx.try_send((id, req));
        id
    }
}

async fn run(mut pairing: Pairing, requests: Receiver<(u64, Request)>, sink: &dyn Fn(NetMsg)) {
    let mut last_seq = None;
    loop {
        let link = match session(&mut pairing, &requests, &mut last_seq, sink).await {
            // The UI dropped its handle.
            Ok(()) => return,
            Err(e) => lost(&e),
        };
        // A code works once: trying it again cannot succeed.
        if pairing.token.starts_with(PAIR_CODE_PREFIX) {
            return sink(NetMsg::PairFailed(link));
        }
        // A refusal stays until the user has done something about it.
        let refused = !matches!(link, Link::Offline { .. });
        sink(NetMsg::Offline(link));
        // Requests made while offline would be answered out of context later; drop them.
        while requests.try_recv().is_ok() {}
        smol::Timer::after(Duration::from_secs(if refused { 30 } else { 2 })).await;
        if requests.is_closed() {
            return;
        }
    }
}

/// What the end of a connection means for the user.
fn lost(e: &anyhow::Error) -> Link {
    match e.downcast_ref::<Refused>() {
        Some(refused) if refused.app_is_old() => Link::OldApp,
        Some(_) => Link::OldComputer,
        None if e.is::<Unauthorized>() || e.is::<OtherServer>() => Link::Unknown,
        None => Link::Offline {
            why: format!("{e:#}"),
        },
    }
}

/// One connection, until it fails (`Err`) or the UI goes away (`Ok`).
async fn session(
    pairing: &mut Pairing,
    requests: &Receiver<(u64, Request)>,
    last_seq: &mut Option<u64>,
    sink: &dyn Fn(NetMsg),
) -> anyhow::Result<()> {
    let (mut tx, mut rx, welcome) = connect(pairing, *last_seq).await?;
    *last_seq = Some(welcome.seq);
    sink(NetMsg::Online(welcome.snapshot, welcome.unsent));
    // Tokens expire and the server swaps them while they are in use: ask at every connect,
    // before anything else. The first time this turns the pairing code into our token.
    let req = Request::PairToken;
    tx.send(&ClientMsg::Request { id: PAIR_ID, req }).await?;
    let writer = async {
        while let Ok((id, req)) = requests.recv().await {
            tx.send(&ClientMsg::Request { id, req }).await?;
        }
        tx.close();
        anyhow::Ok(())
    };
    let reader = async {
        loop {
            match rx.recv().await? {
                ServerMsg::Event { seq, event } => {
                    *last_seq = Some(seq);
                    sink(NetMsg::Event(event));
                }
                ServerMsg::Ephemeral(e) => sink(NetMsg::Ephemeral(e)),
                ServerMsg::Response {
                    id: PAIR_ID,
                    result,
                } => match result {
                    Ok(Response::Text(token)) if token == pairing.token => {}
                    Ok(Response::Text(token)) => {
                        pairing.token = token;
                        sink(NetMsg::Paired(pairing.clone()));
                    }
                    other => anyhow::bail!("the server did not give its token: {other:?}"),
                },
                ServerMsg::Response { id, result } => sink(NetMsg::Response(id, result)),
                ServerMsg::Welcome { .. } => {}
            }
        }
    };
    smol::future::or(writer, reader).await
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::version_mismatch;

    use super::*;

    #[test]
    fn a_refusal_says_what_to_do() {
        let refused = |server, app| lost(&Refused(version_mismatch(server, app)).into());
        assert_eq!(refused(7, 6), Link::OldApp);
        assert_eq!(refused(5, 6), Link::OldComputer);
        assert_eq!(lost(&Unauthorized.into()), Link::Unknown);
        assert_eq!(lost(&OtherServer.into()), Link::Unknown);
        let why = "timed out".to_owned();
        assert_eq!(lost(&anyhow::anyhow!("timed out")), Link::Offline { why });
    }
}
