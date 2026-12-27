//! One question to every paired computer, whichever is in use.

use std::future::{Future, poll_fn};
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Poll;
use std::time::Duration;

use bunshn_protocol::{ProtoError, Request, Response};

use crate::watch::Asked;
use crate::{Core, Inner, Link, Pending, lock};

/// How long a computer has to connect, and one that is there to answer.
const CONNECT: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 5000 });
const ANSWER: Duration = Duration::from_secs(8);

type Sender<T> = smol::channel::Sender<T>;

/// Why a computer cannot be asked, if that will not change in a moment. `what` and `done` are what it
/// is asked for: "search", "searched".
pub fn cannot(name: &str, link: &Link, what: &str, done: &str) -> Option<String> {
    Some(match link {
        Link::OldComputer => format!("{name} needs an update: not {done}"),
        Link::OldApp => format!("{name} has a newer Bunshn: update this app to {what} it"),
        Link::Unknown => format!("{name} no longer knows this phone: not {done}"),
        Link::Other => format!("Another Bunshn answers for {name}: not {done}"),
        _ => return None,
    })
}

impl Inner {
    /// Ask a computer, if it is there; else `wake` goes when it is. True if it was asked.
    fn ask_at(
        &mut self,
        computer: &str,
        req: Request,
        tx: Sender<Result<Response, ProtoError>>,
        wake: Sender<()>,
    ) -> bool {
        if self.computer == computer {
            let on = self.online();
            match on {
                true => self.request(req, Pending::Reply(tx)),
                false => {
                    self.asks_wait.retain(|w| !w.is_closed());
                    self.asks_wait.push(wake);
                    if let Some(net) = &self.net {
                        net.wake();
                    }
                }
            }
            return on;
        }
        let Some(w) = self.watches.get_mut(computer) else {
            return false;
        };
        let on = w.state.conn == Link::Online;
        match on {
            true => w.request(req, Asked::Reply(tx)),
            false => {
                w.until_online.retain(|w| !w.is_closed());
                w.until_online.push(wake);
                w.wake();
            }
        }
        on
    }
}

impl Core {
    /// What one computer answers. Else why it does not: that it is away or silent, or (`Err`) what it
    /// has against it.
    pub(crate) async fn ask_one(
        &self,
        computer: &str,
        req: &Request,
    ) -> Result<Response, Result<String, String>> {
        let sent = AtomicBool::new(false);
        let answered = async {
            loop {
                let (tx, reply) = smol::channel::bounded(1);
                let (wake, online) = smol::channel::bounded::<()>(1);
                {
                    let mut me = lock(&self.inner);
                    let state = me.state_of(computer);
                    if state.is_none_or(|s| cannot("", &s.conn, "", "").is_some()) {
                        return Err(Ok("is away".to_owned()));
                    }
                    sent.store(
                        me.ask_at(computer, req.clone(), tx, wake),
                        Ordering::Relaxed,
                    );
                }
                if !sent.load(Ordering::Relaxed) {
                    let _ = online.recv().await;
                    continue;
                }
                // The sender is dropped when the connection goes: then it is asked once more.
                match reply.recv().await {
                    Ok(Ok(answer)) => return Ok(answer),
                    Ok(Err(e)) => return Err(Err(e.message)),
                    Err(_) => sent.store(false, Ordering::Relaxed),
                }
            }
        };
        let late = async {
            smol::Timer::after(CONNECT).await;
            if sent.load(Ordering::Relaxed) {
                smol::Timer::after(ANSWER).await;
                return Err(Ok("did not answer".to_owned()));
            }
            Err(Ok("is away".to_owned()))
        };
        smol::future::or(answered, late).await
    }
}

/// Runs them side by side until all have ended.
pub async fn all_of<F: Future<Output = ()>>(asks: impl Iterator<Item = F>) {
    let mut asks: Vec<_> = asks.map(Box::pin).collect();
    poll_fn(|cx| {
        asks.retain_mut(|ask| ask.as_mut().poll(cx).is_pending());
        match asks.is_empty() {
            true => Poll::Ready(()),
            false => Poll::Pending,
        }
    })
    .await;
}
