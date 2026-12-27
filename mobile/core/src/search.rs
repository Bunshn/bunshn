//! The search over the messages of every thread on every paired computer (`Request::Search`). Each
//! computer answers when it can, and what it found is put with what the others did.

use std::cmp::Reverse;
use std::future::poll_fn;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Poll;
use std::time::Duration;

use bunshn_client::find::{self, Term};
use bunshn_protocol::{
    Project, ProtoError, Request, Response, Role, SearchResults, Snippet, Thread, ThreadHits,
    ThreadId, ThreadPart,
};

use crate::list::age;
use crate::watch::Asked;
use crate::{Core, Inner, Link, Pending, draw_new_diagrams, id_of, kept, lock, now_ms};

/// How long a computer has to connect, and one that is there to answer.
const CONNECT: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 5000 });
const ANSWER: Duration = Duration::from_secs(8);
/// Characters before the first match of a line, on a narrow screen.
const LEAD: usize = 16;
const DAY: i64 = 24 * 60 * 60 * 1000;

#[derive(Default)]
pub struct Search {
    query: String,
    /// Grows with every change of the query.
    no: u64,
    of: Vec<Of>,
    /// What the query before found, until there is something for this one.
    old: Vec<Hit>,
}

/// What came of one computer.
struct Of {
    computer: String,
    name: String,
    done: bool,
    /// Which of them only their project has: they come last.
    hits: Vec<(bool, Hit)>,
    /// Why it was not searched, "" if it was.
    away: String,
    more: bool,
    indexing: bool,
}

/// What was found so far.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Results {
    pub hits: Vec<Hit>,
    /// Which computers were not searched, and why.
    pub away: Vec<String>,
    /// What there is to say about results that are not complete, "" if they are.
    pub note: String,
    /// Some computers have not answered yet.
    pub waiting: bool,
}

/// A thread with what matches.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Hit {
    pub computer: String,
    pub thread_id: String,
    pub title: String,
    pub marks: Vec<Mark>,
    /// Its project, and its computer when there are several.
    pub place: String,
    /// When its newest match was written, else when it last changed; Unix milliseconds.
    pub at: i64,
    /// That as "2h" or "3d", "" when it is more than a week ago.
    pub age: String,
    pub archived: bool,
    pub lines: Vec<HitLine>,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct HitLine {
    /// The message to go to; none for the thread itself.
    pub message: Option<i64>,
    pub text: String,
    pub marks: Vec<Mark>,
}

/// A part of a text that matches, in UTF-16 units.
#[derive(uniffi::Record, Debug, Clone, Copy, PartialEq)]
pub struct Mark {
    pub from: u32,
    pub to: u32,
}

/// The marks of a text; those that do not fit it are left out.
fn marks(text: &str, all: impl IntoIterator<Item = (usize, usize)>) -> Vec<Mark> {
    let unit = |at: usize| Some(text.get(..at)?.encode_utf16().count() as u32);
    let mark = |(a, b): (usize, usize)| {
        let (from, to) = (unit(a)?, unit(b)?);
        (from < to).then_some(Mark { from, to })
    };
    all.into_iter().filter_map(mark).collect()
}

fn line(message: Option<i64>, before: &str, s: &Snippet) -> HitLine {
    let s = find::near(s, LEAD);
    let text = format!("{before}{}", s.text);
    let by = |at: u32| before.len() + at as usize;
    HitLine {
        message,
        marks: marks(&text, s.marks.iter().map(|&(a, b)| (by(a), by(b)))),
        text,
    }
}

/// Where a thread is: the computer it is on has these projects.
struct From<'a> {
    computer: &'a str,
    /// Its name, "" if there is only one.
    name: &'a str,
    projects: &'a [Project],
    terms: &'a [Term],
    now: i64,
}

impl From<'_> {
    fn hit(&self, t: &Thread, found: Option<&ThreadHits>) -> (bool, Hit) {
        let project = self.projects.iter().find(|p| p.id == t.project_id);
        let project = project.filter(|p| p.main_thread().is_some());
        let project = project.map_or("No project", |p| &p.name);
        let place = [project, self.name].into_iter().filter(|s| !s.is_empty());
        let about = found.and_then(|f| f.about.as_ref());
        let messages = found.map_or(&[][..], |f| &f.messages);
        let newest = messages.iter().map(|m| m.created_at).max();
        let at = newest.unwrap_or(t.updated_at);
        let lines = about.into_iter().filter_map(|a| match a.part {
            // They head it.
            ThreadPart::Title | ThreadPart::Project => None,
            ThreadPart::PullRequest => Some(line(None, "", &a.snippet)),
            ThreadPart::Branch => Some(line(None, "Branch: ", &a.snippet)),
        });
        let said = messages.iter().map(|m| {
            let who = if m.role == Role::User { "You: " } else { "" };
            line(Some(m.id), who, &m.snippet)
        });
        let by_project = about.is_some_and(|a| a.part == ThreadPart::Project) && newest.is_none();
        let in_title = find::marks(&t.title, self.terms);
        let hit = Hit {
            computer: self.computer.to_owned(),
            thread_id: t.id.0.clone(),
            marks: marks(&t.title, in_title.into_iter().map(|r| (r.start, r.end))),
            title: t.title.clone(),
            place: place.collect::<Vec<_>>().join(" · "),
            at,
            age: if self.now - at < 7 * DAY {
                age(at, self.now)
            } else {
                String::new()
            },
            archived: t.archived,
            lines: lines.chain(said).collect(),
        };
        (by_project, hit)
    }

    /// The threads whose title has all of the terms, as far as this phone knows them.
    fn titles(&self, threads: &[Thread]) -> Vec<(bool, Hit)> {
        let has = |t: &&Thread| self.terms.iter().all(|term| term.is_in_name(&t.title));
        let its = threads.iter().filter(has);
        its.map(|t| self.hit(t, None)).collect()
    }
}

/// Why a computer cannot be searched, if that will not change in a moment.
fn cannot(name: &str, link: &Link) -> Option<String> {
    Some(match link {
        Link::OldComputer => format!("{name} needs an update: not searched"),
        Link::OldApp => format!("{name} has a newer Bunshn: update this app to search it"),
        Link::Unknown => format!("{name} no longer knows this phone: not searched"),
        Link::Other => format!("Another Bunshn answers for {name}: not searched"),
        _ => return None,
    })
}

type Sender<T> = smol::channel::Sender<T>;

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

    /// Put in what came of a computer, unless something else is looked for by now.
    fn searched(
        &mut self,
        no: u64,
        computer: &str,
        found: Result<SearchResults, String>,
        saved: Option<(Vec<Project>, Vec<Thread>)>,
    ) {
        if self.search.no != no {
            return;
        }
        let several = self.computers.list.len() > 1;
        let terms = find::terms(&self.search.query);
        let link = self.state_of(computer).map(|s| s.conn.clone());
        let Some(of) = self.search.of.iter().find(|o| o.computer == computer) else {
            return;
        };
        let name = of.name.clone();
        let nothing = (Vec::new(), Vec::new());
        let saved = saved.unwrap_or(nothing);
        let known = self.state_of(computer).filter(|s| !s.threads.is_empty());
        let (projects, threads) = known.map_or((&saved.0, &saved.1), |s| (&s.projects, &s.threads));
        let from = From {
            computer,
            name: if several { &name } else { "" },
            projects,
            terms: &terms,
            now: now_ms(),
        };
        let (hits, away, more, indexing) = match &found {
            Ok(f) => {
                let hit = |h: &ThreadHits| {
                    let t = threads.iter().find(|t| t.id == h.thread_id)?;
                    Some(from.hit(t, Some(h)))
                };
                let hits: Vec<_> = f.threads.iter().filter_map(hit).collect();
                // Of a computer with very many threads, the oldest are not known here.
                let more = f.more || hits.len() < f.threads.len();
                (hits, String::new(), more, f.indexing)
            }
            Err(why) => {
                let away = link.and_then(|l| cannot(&name, &l));
                let away = away.unwrap_or_else(|| format!("{name} {why}: not searched"));
                (from.titles(threads), away, false, false)
            }
        };
        if let Some(of) = self.search.of.iter_mut().find(|o| o.computer == computer) {
            *of = Of {
                computer: computer.to_owned(),
                name,
                done: true,
                hits,
                away,
                more,
                indexing,
            };
        }
    }
}

impl Core {
    /// What one computer finds, or why it cannot say.
    async fn search_at(&self, computer: &str, query: &str) -> Result<SearchResults, String> {
        let sent = AtomicBool::new(false);
        let answered = async {
            loop {
                let (tx, reply) = smol::channel::bounded(1);
                let (wake, online) = smol::channel::bounded::<()>(1);
                let req = Request::Search {
                    query: query.to_owned(),
                };
                {
                    let mut me = lock(&self.inner);
                    let state = me.state_of(computer);
                    if state.is_none_or(|s| cannot("", &s.conn).is_some()) {
                        return Err("is away".to_owned());
                    }
                    sent.store(me.ask_at(computer, req, tx, wake), Ordering::Relaxed);
                }
                if !sent.load(Ordering::Relaxed) {
                    let _ = online.recv().await;
                    continue;
                }
                // The sender is dropped when the connection goes: then it is asked once more.
                match reply.recv().await {
                    Ok(Ok(Response::Search(found))) => return Ok(found),
                    Ok(Ok(_)) => return Err("did not answer".to_owned()),
                    Ok(Err(e)) => return Err(format!("could not search ({})", e.message)),
                    Err(_) => sent.store(false, Ordering::Relaxed),
                }
            }
        };
        let late = async {
            smol::Timer::after(CONNECT).await;
            if sent.load(Ordering::Relaxed) {
                smol::Timer::after(ANSWER).await;
                return Err("did not answer".to_owned());
            }
            Err("is away".to_owned())
        };
        smol::future::or(answered, late).await
    }

    async fn search_one(&self, no: u64, computer: String, query: &str) {
        let found = self.search_at(&computer, query).await;
        // Read with nothing locked. The state of one that is not in use may never have been here.
        let unknown = {
            let me = lock(&self.inner);
            me.state_of(&computer).is_none_or(|s| s.threads.is_empty())
        };
        let saved = match unknown && found.is_err() {
            true => kept::titles(Path::new(&self.dir), &computer),
            false => None,
        };
        lock(&self.inner).searched(no, &computer, found, saved);
        self.listener.changed();
    }
}

#[uniffi::export]
impl Core {
    /// Search every paired computer. `results` has what was found so far; this ends when all have
    /// answered or were given up. Dropped, it stops waiting.
    pub async fn search(&self, query: String) {
        let query = query.trim().to_owned();
        let (no, all) = {
            let mut me = lock(&self.inner);
            let list = me.computers.list.iter();
            let all: Vec<_> = list.map(|c| (id_of(&c.pairing), c.name.clone())).collect();
            let its = &mut me.search;
            let enough = find::enough(&query);
            let old = match enough {
                true if its.of.iter().any(|o| o.done) => its.hits(),
                true => std::mem::take(&mut its.old),
                false => Vec::new(),
            };
            let of = all.iter().filter(|_| enough).map(|(id, name)| Of {
                computer: id.clone(),
                name: name.clone(),
                done: false,
                hits: Vec::new(),
                away: String::new(),
                more: false,
                indexing: false,
            });
            let no = its.no + 1;
            *its = Search {
                query: query.clone(),
                no,
                of: of.collect(),
                old,
            };
            (no, if enough { all } else { Vec::new() })
        };
        self.listener.changed();
        let one = |(id, _)| Box::pin(self.search_one(no, id, &query));
        let mut asks: Vec<_> = all.into_iter().map(one).collect();
        poll_fn(|cx| {
            asks.retain_mut(|ask| ask.as_mut().poll(cx).is_pending());
            match asks.is_empty() {
                true => Poll::Ready(()),
                false => Poll::Pending,
            }
        })
        .await;
    }

    pub fn results(&self) -> Results {
        lock(&self.inner).search.results()
    }

    /// Open the thread of a [`Hit`] on the computer in use, at a message if it has one.
    pub fn open_hit(&self, thread_id: String, message: Option<i64>) {
        let mut me = lock(&self.inner);
        let query = me.search.query.clone();
        me.open_at(ThreadId(thread_id), message.unwrap_or(0), &query);
        draw_new_diagrams(&mut me, &self.inner, &self.listener);
        drop(me);
        self.listener.changed();
    }
}

impl Search {
    /// Nothing of a computer is shown any more, nor what it still answers.
    pub fn forget(&mut self, computer: &str) {
        self.of.retain(|o| o.computer != computer);
        self.old.retain(|h| h.computer != computer);
    }

    #[cfg(test)]
    pub fn look_for(&mut self, query: &str) {
        self.query = query.to_owned();
    }

    /// The newest first.
    fn hits(&self) -> Vec<Hit> {
        let mut all: Vec<_> = self.of.iter().flat_map(|o| &o.hits).collect();
        all.sort_by_key(|(by_project, h)| (*by_project, Reverse(h.at)));
        all.into_iter().map(|(_, h)| h.clone()).collect()
    }

    fn results(&self) -> Results {
        let waiting = self.of.iter().any(|o| !o.done);
        let any = |is: fn(&Of) -> bool| self.of.iter().any(is);
        let mut hits = self.hits();
        // The list does not go empty with each letter.
        if hits.is_empty() && waiting {
            hits = self.old.clone();
        }
        let away = self.of.iter().map(|o| &o.away);
        Results {
            hits,
            away: away.filter(|a| !a.is_empty()).cloned().collect(),
            note: if any(|o| o.indexing) {
                "Still indexing older messages"
            } else if any(|o| o.more) {
                "Only the newest matches"
            } else {
                ""
            }
            .to_owned(),
            waiting,
        }
    }
}
