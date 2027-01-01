//! The connection to the server: one thread running smol. It connects, forwards requests from
//! the UI, posts everything the server says back to the UI as `NetMsg` actions, and
//! reconnects when the link drops (replaying missed events through `last_seq`), more and more
//! rarely while that fails.

use std::{
    cell::Cell,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use bunshn_client::{
    ClientRx, ClientTx, OtherServer, Patience, Refused, TooOld, Unauthorized, Welcome,
    connect_with, open_quic, server_update::Known,
};
use bunshn_protocol::{
    ClientMsg, EphemeralEvent, Event, PAIR_CODE_PREFIX, Pairing, ProtoError, Request, Response,
    ServerMsg, Snapshot, Unsent, UpdateAsk, encode,
};
use smol::channel::{Receiver, RecvError, Sender, bounded, unbounded};

use crate::Link;

/// What the network thread tells the app, through the sink given to `Net::start`.
#[derive(Debug)]
pub enum NetMsg {
    /// Connected. A snapshot replaces what the app holds; `None` means the missed events
    /// follow. With every message box's unsent text.
    Online(Option<Snapshot>, Vec<Unsent>),
    Offline(Link),
    /// The version of the computer's Bunshn, at every connect.
    Version(String),
    Event(Event),
    Ephemeral(EphemeralEvent),
    Response(u64, Result<Response, ProtoError>),
    /// So many bytes of a large request have gone out.
    Progress(u64, u64),
    /// The server gave a new token (the first swaps the pairing code): keep this pairing.
    Paired(Pairing),
    /// The pairing code did not get a token; the thread has stopped.
    PairFailed(Link),
}

/// The id of the request that swaps a pairing code for the token. The UI's ids start at 1.
const PAIR_ID: u64 = 0;
/// The id of the request that only finds out if the other end is still there.
const PING_ID: u64 = u64::MAX;
/// How long an attempt to connect may take, and an answer once the user is back.
const CONNECT: Duration = Duration::from_secs(8);
/// How much of a file goes out before the screen hears of it.
const PART: usize = 128 << 10;
const PING: Duration = Duration::from_millis(if cfg!(test) { 500 } else { 2000 });

/// The longest wait between attempts to connect to the computer in use, in seconds.
pub const MOST: u64 = 300;

/// The other end did not answer: connect again at once.
#[derive(Debug)]
struct Silent;

impl std::fmt::Display for Silent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the computer does not answer")
    }
}

impl std::error::Error for Silent {}

/// How far this phone has followed the server's log. What the sink is told holds as of `heard`.
#[derive(Default)]
pub struct Position {
    /// The last event that is here, or the one that the snapshot was made after; 0 without any.
    pub heard: AtomicU64,
    /// The last event that there was when the connection began: up to it, they were missed.
    pub head: AtomicU64,
}

/// Handle to the network thread. Dropping it ends the thread.
pub struct Net {
    pub at: Arc<Position>,
    tx: Sender<(u64, Request)>,
    wake: Sender<()>,
    next_id: u64,
}

impl Net {
    /// While `down`, the phone has no network and nothing is tried until a `wake`. `most`: the
    /// longest wait, in seconds, between attempts to connect. `token`: the one that is saved, as
    /// an earlier connection may get a new one when this one has begun. `heard`: the last event of
    /// what the phone has saved of this computer, 0 without anything.
    pub fn start(
        pairing: Pairing,
        token: impl Fn() -> Option<String> + Send + 'static,
        down: Arc<AtomicBool>,
        most: u64,
        heard: u64,
        sink: impl Fn(NetMsg) + Send + 'static,
    ) -> Self {
        let (net, rx, woken) = Self::queue();
        net.at.heard.store(heard, Ordering::Relaxed);
        let at = net.at.clone();
        std::thread::spawn(move || {
            smol::block_on(run(pairing, &token, rx, woken, &down, most, &at, &sink));
        });
        net
    }

    /// The handle, and where its requests and its wake-ups come out.
    pub fn queue() -> (Self, Receiver<(u64, Request)>, Receiver<()>) {
        let (tx, rx) = unbounded();
        let (wake, woken) = bounded(1);
        let next_id = 1;
        let at = Default::default();
        (
            Net {
                at,
                tx,
                wake,
                next_id,
            },
            rx,
            woken,
        )
    }

    /// Do not wait any longer with the next attempt to connect; if connected, find out if that
    /// still holds.
    pub fn wake(&self) {
        let _ = self.wake.try_send(());
    }

    /// Queue a request; the answer arrives as `NetMsg::Response` with the returned id.
    pub fn send(&mut self, req: Request) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let _ = self.tx.try_send((id, req));
        id
    }
}

#[allow(clippy::too_many_arguments)]
async fn run(
    mut pairing: Pairing,
    token: &dyn Fn() -> Option<String>,
    requests: Receiver<(u64, Request)>,
    woken: Receiver<()>,
    down: &AtomicBool,
    most: u64,
    at: &Position,
    sink: &dyn Fn(NetMsg),
) {
    // In a row, without a connection, and how many of the last ones it did not know this phone.
    let (mut tries, mut refused) = (0, 0);
    loop {
        renew(&mut pairing, token);
        let talk = async {
            // The phone's idle time is too long to wait for a computer that is not there.
            let late = async {
                smol::Timer::after(CONNECT).await;
                Err(anyhow::anyhow!("it did not answer"))
            };
            let last_seq = Some(at.heard.load(Ordering::Relaxed)).filter(|heard| *heard > 0);
            let attempt = connect_with(&pairing, last_seq, Patience::PHONE);
            let conn = smol::future::or(attempt, late).await?;
            (tries, refused) = (0, 0);
            session(conn, &mut pairing, &requests, &woken, at, sink).await
        };
        let (link, silent) = match talk.await {
            // The UI dropped its handle, maybe for that of another computer: say no more.
            _ if requests.is_closed() => return,
            Ok(()) => return,
            Err(e) => (lost(&e), e.is::<Silent>()),
        };
        // A code works once: trying it again cannot succeed.
        if pairing.token.0.starts_with(PAIR_CODE_PREFIX) {
            return sink(NetMsg::PairFailed(link));
        }
        refused = if link == Link::Unknown {
            refused + 1
        } else {
            0
        };
        let wait = wait(&link, tries, refused, most);
        sink(NetMsg::Offline(link));
        // Requests made while offline would be answered out of context later; drop them.
        while requests.try_recv().is_ok() {}
        let waited = if silent {
            Ok(true)
        } else {
            rest(wait, &woken, down).await
        };
        match waited {
            Ok(true) => tries = 0,
            Ok(false) => tries += 1,
            // The UI dropped its handle.
            Err(_) => return,
        }
    }
}

/// Take the token that is saved. A pairing code is swapped for one first.
fn renew(pairing: &mut Pairing, token: &dyn Fn() -> Option<String>) {
    if !pairing.token.0.starts_with(PAIR_CODE_PREFIX)
        && let Some(token) = token()
    {
        pairing.token = token.into();
    }
}

/// The seconds until the next attempt after so many `tries`, the last ones `refused` as the computer
/// did not know this phone; `None`: until the user is back.
fn wait(link: &Link, tries: u32, refused: u32, most: u64) -> Option<u64> {
    let wait = back_off(tries, most);
    match link {
        // It may have swapped the token at this moment. After a second time it will not know this
        // phone until the user pairs again.
        Link::Unknown if refused < 2 => Some(5),
        Link::Unknown => None,
        // The right one may be back at any time, or the phone on the right network.
        Link::Offline { .. } | Link::Other => Some(wait),
        // A refusal stays until one of the two is updated.
        _ => Some(wait.max(30)),
    }
}

/// Wait before the next attempt, without a network until there is one. True if the user came
/// back to the app, or the network did, meanwhile.
async fn rest(
    secs: Option<u64>,
    woken: &Receiver<()>,
    down: &AtomicBool,
) -> Result<bool, RecvError> {
    let over = async {
        match secs.filter(|_| !down.load(Ordering::Relaxed)) {
            Some(secs) => smol::Timer::after(Duration::from_secs(secs)).await,
            None => smol::future::pending().await,
        };
        Ok(false)
    };
    smol::future::or(async { woken.recv().await.map(|()| true) }, over).await
}

/// The seconds to wait after so many failed `tries`: longer each time, up to `most`.
fn back_off(tries: u32, most: u64) -> u64 {
    (2 << tries.min(20)).min(most)
}

/// `ClientMsg::Update` on a connection of its own, whatever protocol the computer speaks.
pub async fn ask_update(pairing: &Pairing, ask: UpdateAsk) -> Known {
    let asked = async {
        let (mut tx, mut rx) = open_quic(pairing).await?;
        let answer = bunshn_client::ask_update(&mut tx, &mut rx, &pairing.token.0, ask).await;
        tx.close();
        answer
    };
    let late = async {
        // A look may have to ask GitHub first.
        smol::Timer::after(Duration::from_secs(60)).await;
        Err(anyhow::anyhow!("it did not answer"))
    };
    match smol::future::or(asked, late).await {
        Ok(state) => Known::Answer(state),
        Err(e) if e.is::<TooOld>() => Known::TooOld,
        Err(e) => Known::Failed(format!("{e:#}")),
    }
}

/// What the end of a connection means for the user.
fn lost(e: &anyhow::Error) -> Link {
    match e.downcast_ref::<Refused>() {
        Some(refused) if refused.app_is_old() => Link::OldApp,
        Some(_) => Link::OldComputer,
        None if e.is::<Unauthorized>() => Link::Unknown,
        None if e.is::<OtherServer>() => Link::Other,
        None => Link::Offline {
            why: format!("{e:#}"),
        },
    }
}

/// One connection, until it fails (`Err`) or the UI goes away (`Ok`).
async fn session(
    (mut tx, mut rx, welcome): (ClientTx, ClientRx, Welcome),
    pairing: &mut Pairing,
    requests: &Receiver<(u64, Request)>,
    woken: &Receiver<()>,
    at: &Position,
    sink: &dyn Fn(NetMsg),
) -> anyhow::Result<()> {
    if requests.is_closed() {
        return Ok(());
    }
    // Without a snapshot the missed events follow, and each counts once it is here.
    if welcome.snapshot.is_some() {
        at.heard.store(welcome.seq, Ordering::Relaxed);
    }
    at.head.store(welcome.seq, Ordering::Relaxed);
    sink(NetMsg::Version(welcome.server_version));
    sink(NetMsg::Online(welcome.snapshot, welcome.unsent));
    // Tokens expire and the server swaps them while they are in use: ask at every connect,
    // before anything else. The first time this turns the pairing code into our token.
    let req = Request::PairToken;
    tx.send(&ClientMsg::Request { id: PAIR_ID, req }).await?;
    let (answer, answered) = bounded(1);
    // Frames read so far.
    let heard = Cell::new(0u64);
    let writer = async {
        enum Next {
            Send(Option<(u64, Request)>),
            Back,
            Late,
        }
        // While a ping is out: until when, and what had come in when it left.
        let mut ping: Option<(Instant, u64)> = None;
        loop {
            let send = async { Next::Send(requests.recv().await.ok()) };
            let back = async {
                match woken.recv().await {
                    Ok(()) => Next::Back,
                    // The handle is gone, which `send` says.
                    Err(_) => smol::future::pending().await,
                }
            };
            let late = async {
                match ping {
                    Some((until, _)) => smol::Timer::at(until).await,
                    None => smol::future::pending().await,
                };
                Next::Late
            };
            match smol::future::or(send, smol::future::or(back, late)).await {
                Next::Send(Some((id, req @ Request::Upload { .. }))) => {
                    let frame = encode(&ClientMsg::Request { id, req })?;
                    let mut sent = 0;
                    for part in frame.chunks(PART) {
                        tx.write_raw(part).await?;
                        sent += part.len() as u64;
                        sink(NetMsg::Progress(id, sent));
                    }
                }
                Next::Send(Some((id, req))) => {
                    tx.send(&ClientMsg::Request { id, req }).await?;
                }
                Next::Send(None) => break,
                Next::Back if ping.is_none() => {
                    ping = Some((Instant::now() + PING, heard.get() + tx.received()));
                    let req = Request::ListProjects;
                    tx.send(&ClientMsg::Request { id: PING_ID, req }).await?;
                }
                Next::Back => {}
                Next::Late => {
                    if ping
                        .take()
                        .is_some_and(|(_, then)| then == heard.get() + tx.received())
                    {
                        tx.close();
                        return Err(Silent.into());
                    }
                }
            }
        }
        // The server swaps the token when it is asked: leaving before the answer is here, as
        // for another computer, would lose the new one.
        let late = async {
            smol::Timer::after(Duration::from_secs(5)).await;
        };
        let here = async {
            let _ = answered.recv().await;
        };
        smol::future::or(here, late).await;
        tx.close();
        anyhow::Ok(())
    };
    let reader = async {
        loop {
            let msg = rx.recv().await?;
            heard.set(heard.get() + 1);
            match msg {
                ServerMsg::Event { seq, event } => {
                    at.heard.store(seq, Ordering::Relaxed);
                    sink(NetMsg::Event(event));
                }
                ServerMsg::Ephemeral(e) => sink(NetMsg::Ephemeral(e)),
                ServerMsg::Response {
                    id: PAIR_ID,
                    result,
                } => {
                    match result {
                        Ok(Response::Text(token)) if token == pairing.token.0 => {}
                        Ok(Response::Text(token)) => {
                            pairing.token = token.into();
                            sink(NetMsg::Paired(pairing.clone()));
                        }
                        other => anyhow::bail!("the server did not give its token: {other:?}"),
                    }
                    let _ = answer.try_send(());
                }
                ServerMsg::Response { id: PING_ID, .. } => {}
                ServerMsg::Response { id, result } => sink(NetMsg::Response(id, result)),
                ServerMsg::Welcome { .. } => {}
                // Only answers `ClientMsg::Update`, which this connection never sends.
                ServerMsg::Update(_) => {}
            }
        }
    };
    smol::future::or(writer, reader).await
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use bunshn_client::from_stream;
    use bunshn_protocol::{read_frame, version_mismatch, write_frame};

    use super::*;

    #[test]
    fn a_refusal_says_what_to_do() {
        let refused = |server, app| lost(&Refused(version_mismatch(server, app)).into());
        assert_eq!(refused(7, 6), Link::OldApp);
        assert_eq!(refused(5, 6), Link::OldComputer);
        assert_eq!(lost(&Unauthorized.into()), Link::Unknown);
        assert_eq!(lost(&OtherServer.into()), Link::Other);
        let why = "timed out".to_owned();
        assert_eq!(lost(&anyhow::anyhow!("timed out")), Link::Offline { why });
    }

    #[test]
    fn each_wait_is_longer_up_to_a_limit() {
        let off = Link::Offline { why: "".into() };
        let waits = |most| -> Vec<_> { (0..11).map(|n| wait(&off, n, 0, most).unwrap()).collect() };
        // The computer on screen, and one that is not.
        assert_eq!(waits(MOST), [2, 4, 8, 16, 32, 64, 128, 256, 300, 300, 300]);
        let others = waits(crate::watch::MOST);
        assert_eq!(others, [2, 4, 8, 16, 32, 64, 128, 256, 512, 600, 600]);
    }

    #[test]
    fn being_woken_starts_the_waits_afresh() {
        let (tx, rx) = std::sync::mpsc::channel();
        let net = Net::start(
            nowhere(),
            || None,
            Default::default(),
            MOST,
            0,
            move |msg| tx.send(msg).unwrap(),
        );
        let next = |secs| rx.recv_timeout(Duration::from_secs(secs));
        assert!(next(10).is_ok());
        // Two seconds on; the one after that would be four.
        assert!(next(3).is_ok());
        net.wake();
        assert!(next(1).is_ok());
        // Two again, not eight.
        assert!(next(3).is_ok());
    }

    #[test]
    fn a_computer_that_does_not_know_the_phone_is_left_alone() {
        // Once more, also if it could not be reached before.
        assert_eq!(wait(&Link::Unknown, 9, 1, MOST), Some(5));
        assert_eq!(wait(&Link::Unknown, 0, 2, MOST), None);
        // Another one at its address says nothing about the right one.
        assert_eq!(wait(&Link::Other, 0, 0, MOST), Some(2));
        assert_eq!(wait(&Link::Other, 9, 0, 600), Some(600));
        assert_eq!(wait(&Link::OldComputer, 0, 0, 600), Some(30));
        assert_eq!(wait(&Link::Offline { why: "".into() }, 0, 0, MOST), Some(2));
        let down = AtomicBool::new(false);
        let (net, _requests, woken) = Net::queue();
        let (rested, ()) = smol::block_on(smol::future::zip(rest(None, &woken, &down), async {
            net.wake();
        }));
        assert_eq!(rested, Ok(true));
    }

    fn nowhere() -> Pairing {
        Pairing {
            addr: "no address".into(),
            cert_sha256: "ab".repeat(32),
            token: "t".into(),
        }
    }

    #[test]
    fn events_are_missed_until_they_are_here() {
        // The connection ends before any of the events 6 to 9 arrives.
        let (tx, rx) = from_stream(smol::io::empty(), smol::io::sink(), ());
        let welcome = Welcome {
            server_version: "".into(),
            seq: 9,
            snapshot: None,
            unsent: vec![],
        };
        let (_net, requests, woken) = Net::queue();
        let (conn, mut pairing, had) = ((tx, rx, welcome), nowhere(), Position::default());
        had.heard.store(5, Ordering::Relaxed);
        let talk = session(conn, &mut pairing, &requests, &woken, &had, &|_| {});
        assert!(smol::block_on(talk).is_err());
        assert_eq!(had.heard.into_inner(), 5);
        assert_eq!(had.head.into_inner(), 9);
    }

    #[test]
    fn a_dropped_handle_still_gets_the_token() {
        smol::block_on(async {
            let listener = smol::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let ours = smol::net::TcpStream::connect(addr).await.unwrap();
            let (mut theirs, _) = listener.accept().await.unwrap();
            let (tx, rx) = from_stream(ours.clone(), ours, ());
            let welcome = Welcome {
                server_version: "".into(),
                seq: 0,
                snapshot: None,
                unsent: vec![],
            };
            let (mut net, requests, woken) = Net::queue();
            net.send(Request::ListClients);
            // The UI leaves as soon as it is connected.
            let net = Mutex::new(Some(net));
            let token = Mutex::new(None);
            let sink = |msg| match msg {
                NetMsg::Online(..) => drop(net.lock().unwrap().take()),
                NetMsg::Paired(p) => *token.lock().unwrap() = Some(p.token.0),
                _ => {}
            };
            let (mut pairing, had) = (nowhere(), Position::default());
            let conn = (tx, rx, welcome);
            let talk = session(conn, &mut pairing, &requests, &woken, &had, &sink);
            let server = async {
                for (id, req) in [(PAIR_ID, Request::PairToken), (1, Request::ListClients)] {
                    let asked: ClientMsg = read_frame(&mut theirs).await.unwrap();
                    assert_eq!(asked, ClientMsg::Request { id, req });
                }
                smol::Timer::after(Duration::from_millis(50)).await;
                let result = Ok(Response::Text("new".into()));
                let answer = ServerMsg::Response {
                    id: PAIR_ID,
                    result,
                };
                write_frame(&mut theirs, &answer).await.unwrap();
            };
            let (end, ()) = smol::future::zip(talk, server).await;
            end.unwrap();
            assert_eq!(token.lock().unwrap().as_deref(), Some("new"));
        });
    }

    #[test]
    fn a_link_that_does_not_answer_ends_when_the_user_is_back() {
        smol::block_on(async {
            let listener = smol::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let ours = smol::net::TcpStream::connect(addr).await.unwrap();
            let (mut theirs, _) = listener.accept().await.unwrap();
            let (tx, rx) = from_stream(ours.clone(), ours, ());
            let welcome = Welcome {
                server_version: "".into(),
                seq: 0,
                snapshot: None,
                unsent: vec![],
            };
            let (net, requests, woken) = Net::queue();
            let (mut pairing, had) = (nowhere(), Position::default());
            let conn = (tx, rx, welcome);
            let talk = session(conn, &mut pairing, &requests, &woken, &had, &|_| {});
            // It answers the first ping, and not the second.
            let server = async {
                let next = async |theirs: &mut smol::net::TcpStream| {
                    let msg: ClientMsg = read_frame(theirs).await.unwrap();
                    let ClientMsg::Request { id, .. } = msg else {
                        panic!("{msg:?}")
                    };
                    id
                };
                assert_eq!(next(&mut theirs).await, PAIR_ID);
                net.wake();
                assert_eq!(next(&mut theirs).await, PING_ID);
                let answer = ServerMsg::Response {
                    id: PING_ID,
                    result: Ok(Response::Ok),
                };
                write_frame(&mut theirs, &answer).await.unwrap();
                // Past the time it had.
                smol::Timer::after(PING * 2).await;
                net.wake();
                assert_eq!(next(&mut theirs).await, PING_ID);
                smol::future::pending::<anyhow::Result<()>>().await
            };
            let late = async {
                smol::Timer::after(PING * 8).await;
                Ok(())
            };
            let started = Instant::now();
            let end = smol::future::or(talk, smol::future::or(server, late)).await;
            assert!(end.unwrap_err().is::<Silent>());
            assert!(started.elapsed() >= PING * 3);
        });
    }

    #[test]
    fn each_attempt_has_the_token_that_is_saved() {
        let attempts = |token: &str| {
            let (tx, rx) = std::sync::mpsc::channel();
            let its = Pairing {
                token: token.into(),
                ..nowhere()
            };
            let (asked, read) = std::sync::mpsc::channel();
            let saved = move || {
                let _ = asked.send(());
                Some("newer".to_owned())
            };
            let net = Net::start(its, saved, Default::default(), MOST, 0, move |msg| {
                let _ = tx.send(msg);
            });
            rx.recv_timeout(Duration::from_secs(10)).unwrap();
            net.wake();
            let _ = rx.recv_timeout(Duration::from_secs(1));
            read.try_iter().count()
        };
        assert_eq!(attempts("t"), 2);
        // A code is swapped for a token first, whatever was saved for the computer.
        assert_eq!(attempts("pair-x"), 0);
        let mut its = nowhere();
        renew(&mut its, &|| Some("newer".into()));
        assert_eq!(its.token, "newer".into());
        renew(&mut its, &|| None);
        assert_eq!(its.token, "newer".into());
    }

    #[test]
    fn nothing_is_tried_without_a_network() {
        let (tx, rx) = std::sync::mpsc::channel();
        let down = Arc::new(AtomicBool::new(true));
        let net = Net::start(
            nowhere(),
            || None,
            down.clone(),
            MOST,
            0,
            move |msg| tx.send(msg).unwrap(),
        );
        let next = |secs| rx.recv_timeout(Duration::from_secs(secs));
        assert!(matches!(next(10), Ok(NetMsg::Offline(_))));
        // Past the two seconds to the second attempt.
        assert!(next(3).is_err());
        down.store(false, Ordering::Relaxed);
        net.wake();
        assert!(matches!(next(1), Ok(NetMsg::Offline(_))));
    }

    #[test]
    fn a_wait_ends_when_the_user_or_the_handle_says_so() {
        let (tx, rx) = std::sync::mpsc::channel();
        let net = Net::start(
            nowhere(),
            || None,
            Default::default(),
            MOST,
            0,
            move |msg| tx.send(msg).unwrap(),
        );
        let next = |secs| rx.recv_timeout(Duration::from_secs(secs));
        assert!(matches!(next(10), Ok(NetMsg::Offline(_))));
        // The next attempt is two seconds away.
        net.wake();
        assert!(matches!(next(1), Ok(NetMsg::Offline(_))));
        drop(net);
        let ended = next(1).unwrap_err();
        assert_eq!(ended, std::sync::mpsc::RecvTimeoutError::Disconnected);
    }
}
